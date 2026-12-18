//! relay 长连接同步：WS 对账 + 订阅推送 + 断线重连。
//!
//! 一轮对账 = `Hello→Root→(NodesReq→Nodes)*→WantReq→Frames→Batch→Ack`；
//! 对账完成后发 `Subscribe` 保持长连接：远端 `Batch` 直接入库，本地提交由
//! `MainWatcher` 唤醒，定时对账兜底。集合幂等，断线重连后整轮
//! 重对账补齐。
//!
//! 对账先拉后推：远端有、本地缺的帧先全部取回并通过入库时的自证
//! （解密→重算身份），才推本地帧。内容密钥不同的库（换了内容密钥，或另一个
//! 库指向了同一个 relay）会在这一步整批拒绝，不会把自己的帧写进别人的 relay。
//!
//! 卷访问全部经 [`EngineLibrary`] 的 Job 进库线程，不碰 Lua；async 侧用
//! `spawn_blocking` 包一层，避免堵住 tokio worker。取消由 [`run_sync`] 外层
//! 一个 `select!` 统一负责：`stop` 到就丢掉整轮会话（连接、读写、对账），
//! 不必等超时；`spawn_blocking` 里的库调用按设计不可中断。

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, Request, Uri};
use serde::Serialize;
use synap_core::{NodeHash, SyncId};
use synap_engine::{EngineLibrary, MainWatcher};
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

/// 连 relay 的全部参数。
#[derive(Clone)]
pub struct SyncConfig {
    /// relay 的 WS 地址，例如 `ws://127.0.0.1:8800/v1/sync/ws`。
    pub relay_url: String,
    /// relay 没设 API Key 时填 `None`。走 `x-api-key` 头，不进 URL。
    pub api_key: Option<String>,
    /// 本地新帧发现间隔（秒）。
    pub poll_secs: u64,
}

impl SyncConfig {
    /// 连之前就该检查：只接受 `ws`/`wss`，拒绝内嵌凭据、查询参数和片段，
    /// 也拒绝 0 秒的轮询间隔与放不进 HTTP 头的 API Key。
    /// 错误信息不回显 URL 或 Key，避免把凭据带进日志。
    pub fn validate(&self) -> Result<(), String> {
        // `http::Uri` 没有 fragment API，而且带 `#` 的地址本来就不该连。
        if self.relay_url.contains('#') {
            return Err("relay url must not carry a fragment".to_owned());
        }
        let uri: Uri = self
            .relay_url
            .parse()
            .map_err(|_| "relay url is not a valid URL".to_owned())?;
        match uri.scheme_str() {
            Some("ws") | Some("wss") => {}
            Some(other) => {
                return Err(format!("relay url scheme must be ws or wss, got `{other}`"))
            }
            None => return Err("relay url needs a ws:// or wss:// scheme".to_owned()),
        }
        let authority = uri
            .authority()
            .ok_or_else(|| "relay url needs a host".to_owned())?;
        if authority.host().is_empty() {
            return Err("relay url needs a host".to_owned());
        }
        if authority.as_str().contains('@') {
            return Err("relay url must not embed credentials; use the api key instead".to_owned());
        }
        if uri.query().is_some() {
            return Err(
                "relay url must not carry a query; the api key goes in the x-api-key header"
                    .to_owned(),
            );
        }
        if let Some(key) = &self.api_key {
            HeaderValue::from_str(key)
                .map_err(|_| "relay api key is not a valid header value".to_owned())?;
        }
        if self.poll_secs == 0 {
            return Err("sync poll interval must be at least 1 second".to_owned());
        }
        Ok(())
    }
}

/// 常驻任务的可见状态。序列化成 UI 用的扁平 JSON：`{"state":"live"}`、
/// `{"state":"retrying","message":"…","retry_secs":8}`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum SyncState {
    /// 正在连 relay（含 TLS 与 WS 握手）。
    Connecting,
    /// 已连上，正在对账。
    Syncing,
    /// 对账完成并订阅，长连接保持中。
    Live,
    /// 这一轮失败；退避后自动重连。`message` 不含地址与凭据。
    Retrying { message: String, retry_secs: u64 },
}

/// 一次入库/推送的分片。relay 侧同样建议 ≤200 帧一批。
const BATCH_LIMIT: usize = 200;
/// 应用层心跳间隔（秒）：NAT 保活 + 半开检测。
const PING_SECS: u64 = 30;
/// 重连退避上限（秒）。
const MAX_BACKOFF_SECS: u64 = 30;
/// 连接 + 握手超时（秒）。
const CONNECT_TIMEOUT_SECS: u64 = 15;
/// 静默连接的超时（秒）。要大于心跳间隔，半开连接才会被判死。
const READ_TIMEOUT_SECS: u64 = 75;
/// 单帧写入/发送超时（秒）。
const WRITE_TIMEOUT_SECS: u64 = 20;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type WriteHalf = futures_util::stream::SplitSink<WsStream, Message>;
type ReadHalf = futures_util::stream::SplitStream<WsStream>;

/// 常驻任务：连上 relay 就一直跑，`stop` 到就退出。断线/对端挂了自动退避重连。
///
/// `status` 每次状态变化都会推送；没有接收者时照常工作。`cfg` 先过
/// [`SyncConfig::validate`]，调用方最好提前校验并把错误交给用户。
pub async fn run_sync(
    library: Arc<EngineLibrary>,
    cfg: SyncConfig,
    mut stop: watch::Receiver<()>,
    status: watch::Sender<SyncState>,
) {
    if cfg.validate().is_err() {
        return;
    }
    let mut failures: u32 = 0;
    loop {
        if is_stopped(&stop) {
            return;
        }
        status.send_replace(SyncState::Connecting);
        let mut reached_live = false;
        // 一个外层 select 管住整轮：取消时直接丢掉会话 future，
        // 连接/读写/对账里所有 await 一起结束。
        let result = tokio::select! {
            _ = stop.changed() => return,
            result = sync_session(&library, &cfg, &status, &mut reached_live) => result,
        };
        let Err(message) = result else {
            return;
        };
        // 跑通过一轮后再断线，不算连续失败：从头开始退避。
        if reached_live {
            failures = 0;
        }
        let retry_secs = backoff_secs(failures);
        failures = failures.saturating_add(1);
        status.send_replace(SyncState::Retrying {
            message,
            retry_secs,
        });
        if sleep_or_stop(retry_secs, &stop).await {
            return;
        }
    }
}

/// 一次连接的生命期：对账 → 订阅 → 长连接，直到断线或出错。
///
/// relay 在握手时就把实时广播挂上，`Subscribe` 之前写入的批次先攒着，
/// 订阅确认后按序补发，所以对账与订阅之间没有丢帧窗口。
async fn sync_session(
    library: &Arc<EngineLibrary>,
    cfg: &SyncConfig,
    status: &watch::Sender<SyncState>,
    reached_live: &mut bool,
) -> Result<(), String> {
    let mut changes = library.subscribe_main();
    let ws = connect(cfg).await?;
    let (mut write, mut read) = ws.split();
    status.send_replace(SyncState::Syncing);
    let mut last = reconcile(library, &mut write, &mut read).await?;
    send(&mut write, serde_json::json!({"t": "subscribe"})).await?;
    let mut incoming = Vec::new();
    expect(&mut write, &mut read, &mut incoming, "subscribed").await?;
    ingest_frames(library, incoming).await?;
    *reached_live = true;
    status.send_replace(SyncState::Live);

    let mut poll = tokio::time::interval(Duration::from_secs(cfg.poll_secs.max(1)));
    let mut ping = tokio::time::interval(Duration::from_secs(PING_SECS));
    poll.tick().await;
    ping.tick().await;
    // 绝对截止时间：poll/心跳每几秒唤醒一次 select，不能让读超时跟着重置，
    // 否则一条从不说话的连接永远等不到超时。
    let mut read_deadline = Instant::now() + Duration::from_secs(READ_TIMEOUT_SECS);
    loop {
        tokio::select! {
            next = read.next() => {
                read_deadline = Instant::now() + Duration::from_secs(READ_TIMEOUT_SECS);
                let Some(msg) = next else {
                    return Err("relay closed connection".to_owned());
                };
                let msg = msg.map_err(|err| format!("relay read: {err}"))?;
                if msg.is_close() {
                    return Err("relay closed connection".to_owned());
                }
                if !msg.is_text() {
                    continue;
                }
                let text = msg.into_text().map_err(|err| err.to_string())?;
                let value: serde_json::Value =
                    serde_json::from_str(&text).map_err(|err| format!("bad frame: {err}"))?;
                match value["t"].as_str() {
                    Some("batch") => {
                        ingest_frames(library, parse_frames(&value)).await?;
                    }
                    Some("stale") => {
                        status.send_replace(SyncState::Syncing);
                        last = reconcile(library, &mut write, &mut read).await?;
                        status.send_replace(SyncState::Live);
                    }
                    Some("ping") => {
                        send(&mut write, serde_json::json!({"t": "pong"})).await?;
                    }
                    _ => {}
                }
                // 处理期间（尤其入库/对账）可能很久，静默计时从活干完再算。
                read_deadline = Instant::now() + Duration::from_secs(READ_TIMEOUT_SECS);
            }
            _ = tokio::time::sleep_until(read_deadline) => {
                return Err(format!("relay read timed out after {READ_TIMEOUT_SECS}s"));
            }
            // 唤醒只说明 main 变了。投影重建不改变 blockset，不能因此上行。
            _ = async { tokio::select! { _ = poll.tick() => (), _ = changes.changed() => () } } => {
                if root_of(library).await? != last {
                    status.send_replace(SyncState::Syncing);
                    last = reconcile(library, &mut write, &mut read).await?;
                    status.send_replace(SyncState::Live);
                    read_deadline = Instant::now() + Duration::from_secs(READ_TIMEOUT_SECS);
                }
            }
            _ = ping.tick() => {
                send(&mut write, serde_json::json!({"t": "ping"})).await?;
            }
        }
    }
}

/// 整轮对账：先拉齐远端，再推本地多的。返回轮次开始时看到的根；
/// 之后的本地写入需要再次对账，而不能当成已推出。
async fn reconcile(
    library: &Arc<EngineLibrary>,
    write: &mut WriteHalf,
    read: &mut ReadHalf,
) -> Result<Option<NodeHash>, String> {
    let local_root = root_of(library).await?;
    let mut incoming = Vec::new();
    send(
        write,
        serde_json::json!({
            "t": "hello",
            "root": local_root.map(|hash| hex_encode(hash.as_bytes())),
        }),
    )
    .await?;
    let root_msg = expect(write, read, &mut incoming, "root").await?;
    // 空库必须显式 `null`；缺字段或类型不对是坏帧，不能当成空库继续推。
    let remote = match root_msg.get("root") {
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => Some(NodeHash::from_bytes(hex_decode32(text)?)),
        _ => return Err("relay sent a root frame without a root field".to_owned()),
    };
    if remote == local_root {
        ingest_frames(library, incoming).await?;
        return Ok(local_root);
    }
    let mut resolved = HashMap::new();
    loop {
        let need = synap_sync::unresolved(remote, &resolved).map_err(|err| err.to_string())?;
        if need.is_empty() {
            break;
        }
        let owned = need.clone();
        let have = blocking(library, move |lib| lib.sync_nodes(&owned)).await?;
        for (hash, body) in have {
            resolved.insert(hash, body);
        }
        let missing: Vec<NodeHash> = need
            .into_iter()
            .filter(|hash| !resolved.contains_key(hash))
            .collect();
        if missing.is_empty() {
            continue;
        }
        send(
            write,
            serde_json::json!({
                "t": "nodes_req",
                "hashes": missing.iter().map(|hash| hex_encode(hash.as_bytes())).collect::<Vec<_>>(),
            }),
        )
        .await?;
        let nodes_msg = expect(write, read, &mut incoming, "nodes").await?;
        for item in nodes_msg["nodes"].as_array().cloned().unwrap_or_default() {
            let hash = hex_decode32(item["hash"].as_str().unwrap_or_default())?;
            let body = base64::Engine::decode(
                &base64::engine::general_purpose::STANDARD,
                item["body"].as_str().unwrap_or_default(),
            )
            .map_err(|err| format!("bad node: {err}"))?;
            resolved.insert(NodeHash::from_bytes(hash), body);
        }
        if missing.iter().any(|hash| !resolved.contains_key(hash)) {
            return Err("relay omitted a blockset node".to_owned());
        }
    }
    let remote_ids = synap_sync::remote_ids(remote, &resolved).map_err(|err| err.to_string())?;
    let local_ids = blocking(library, |lib| lib.sync_leaves()).await?;
    let (push, pull) = diff_sets(&local_ids, &remote_ids);

    // 先拉：远端帧全部取回，连同对账期间收到的实时批次一起过入库自证。
    // 内容密钥不同的 relay 会在这里整批拒绝，后面的推送一步都不会走。
    for chunk in pull.chunks(BATCH_LIMIT) {
        send(
            write,
            serde_json::json!({"t": "want_req", "ids": hex_all(chunk)}),
        )
        .await?;
        let response = expect(write, read, &mut incoming, "frames").await?;
        let frames = parse_frames(&response);
        let received: BTreeSet<_> = frames.iter().map(|(id, _)| *id).collect();
        if frames.len() != chunk.len() || !chunk.iter().all(|id| received.contains(id)) {
            return Err("relay did not return all requested frames".to_owned());
        }
        incoming.extend(frames);
    }
    // Frames on the wire are ordered by SyncId, not by ancestry. Validate and
    // commit the complete pull together so the store can order parents first.
    ingest_frames(library, std::mem::take(&mut incoming)).await?;

    for chunk in push.chunks(BATCH_LIMIT) {
        let want = chunk.to_vec();
        let frames = blocking(library, move |lib| lib.sync_frames(&want)).await?;
        if frames.is_empty() {
            continue;
        }
        send(write, batch_json(&frames)).await?;
        let ack = expect(write, read, &mut incoming, "ack").await?;
        if ack["accepted"].as_u64() != Some(frames.len() as u64) {
            return Err("relay did not accept all frames".to_owned());
        }
    }
    // 实时批次只可能在订阅后到达，推完再收一遍，下一轮 poll 前不丢。
    ingest_frames(library, incoming).await?;
    Ok(local_root)
}

/// 读到 `want` 之前的实时帧先合并进本轮，等父块一起到齐。
async fn expect(
    write: &mut WriteHalf,
    read: &mut ReadHalf,
    incoming: &mut Vec<(SyncId, Vec<u8>)>,
    want: &str,
) -> Result<serde_json::Value, String> {
    loop {
        let msg = next_msg(read).await?;
        if msg["t"] == want {
            return Ok(msg);
        }
        match msg["t"].as_str() {
            Some("batch") => incoming.extend(parse_frames(&msg)),
            Some("stale") => return Err("relay lost buffered frames during reconcile".to_owned()),
            Some("ping") => send(write, serde_json::json!({"t": "pong"})).await?,
            _ => {}
        }
    }
}

async fn next_msg(read: &mut ReadHalf) -> Result<serde_json::Value, String> {
    let received = tokio::time::timeout(Duration::from_secs(READ_TIMEOUT_SECS), read.next())
        .await
        .map_err(|_| format!("relay read timed out after {READ_TIMEOUT_SECS}s"))?;
    match received {
        None => Err("relay closed connection".to_owned()),
        Some(Err(err)) => Err(format!("relay read: {err}")),
        Some(Ok(msg)) => {
            if msg.is_close() {
                return Err("relay closed connection".to_owned());
            }
            if !msg.is_text() {
                return Ok(serde_json::Value::Null);
            }
            let text = msg.into_text().map_err(|err| err.to_string())?;
            serde_json::from_str(&text).map_err(|err| format!("bad frame: {err}"))
        }
    }
}

async fn send(write: &mut WriteHalf, value: serde_json::Value) -> Result<(), String> {
    let text = value.to_string();
    tokio::time::timeout(
        Duration::from_secs(WRITE_TIMEOUT_SECS),
        write.send(Message::Text(text.into())),
    )
    .await
    .map_err(|_| format!("relay write timed out after {WRITE_TIMEOUT_SECS}s"))?
    .map_err(|err| format!("relay write: {err}"))
}

async fn connect(cfg: &SyncConfig) -> Result<WsStream, String> {
    ensure_crypto_provider();
    cfg.validate()?;
    let uri: Uri = cfg
        .relay_url
        .parse()
        .map_err(|_| "relay url is not a valid URL".to_owned())?;
    let host = uri
        .authority()
        .map(|authority| authority.as_str().to_owned())
        .ok_or_else(|| "relay url needs a host".to_owned())?;
    let mut builder = Request::builder()
        .method("GET")
        .uri(uri)
        .header("Host", host)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            tokio_tungstenite::tungstenite::handshake::client::generate_key(),
        );
    if let Some(key) = &cfg.api_key {
        let key = HeaderValue::from_str(key)
            .map_err(|_| "relay api key is not a valid header value".to_owned())?;
        builder = builder.header("x-api-key", key);
    }
    let request = builder
        .body(())
        .map_err(|_| "relay url cannot form a valid request".to_owned())?;
    match tokio::time::timeout(
        Duration::from_secs(CONNECT_TIMEOUT_SECS),
        tokio_tungstenite::connect_async(request),
    )
    .await
    {
        Err(_) => Err(format!(
            "relay connect timed out after {CONNECT_TIMEOUT_SECS}s"
        )),
        Ok(Err(err)) => Err(format!("relay connect: {err}")),
        Ok(Ok((ws, _))) => Ok(ws),
    }
}

/// wss 的进程级 crypto provider：tokio-tungstenite 关掉了 rustls 的默认特性，
/// 不显式装一个，第一次 TLS 握手就会 panic。与 rig 一样用 aws-lc-rs；
/// 若别的库已经先装了 provider，就沿用它。
fn ensure_crypto_provider() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

async fn root_of(library: &Arc<EngineLibrary>) -> Result<Option<NodeHash>, String> {
    blocking(library, |lib| lib.sync_root()).await
}

async fn ingest_frames(
    library: &Arc<EngineLibrary>,
    frames: Vec<(SyncId, Vec<u8>)>,
) -> Result<usize, String> {
    if frames.is_empty() {
        return Ok(0);
    }
    blocking(library, move |lib| lib.ingest_frames(&frames))
        .await
        .map_err(|message| format!("relay frames rejected: {message}"))
}

/// 库线程是阻塞的（`std::mpsc`），包进 `spawn_blocking` 再用。
async fn blocking<F, T>(library: &Arc<EngineLibrary>, run: F) -> Result<T, String>
where
    F: FnOnce(&EngineLibrary) -> Result<T, synap_surface::LibraryError> + Send + 'static,
    T: Send + 'static,
{
    let library = library.clone();
    tokio::task::spawn_blocking(move || run(&library).map_err(|err| err.message))
        .await
        .map_err(|err| format!("sync task stopped: {err}"))?
}

async fn sleep_or_stop(secs: u64, stop: &watch::Receiver<()>) -> bool {
    let mut stop = stop.clone();
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(secs.max(1))) => false,
        _ = stop.changed() => true,
    }
}

fn is_stopped(stop: &watch::Receiver<()>) -> bool {
    stop.has_changed().unwrap_or(true)
}

fn backoff_secs(failures: u32) -> u64 {
    1u64.saturating_mul(2u64.saturating_pow(failures.min(5)))
        .min(MAX_BACKOFF_SECS)
}

/// `local − remote` 推出去，`remote − local` 拉回来。
fn diff_sets(local: &[SyncId], remote: &[SyncId]) -> (Vec<SyncId>, Vec<SyncId>) {
    let ours: BTreeSet<SyncId> = local.iter().copied().collect();
    let theirs: BTreeSet<SyncId> = remote.iter().copied().collect();
    (
        ours.difference(&theirs).copied().collect(),
        theirs.difference(&ours).copied().collect(),
    )
}

fn batch_json(frames: &[(SyncId, Vec<u8>)]) -> serde_json::Value {
    serde_json::json!({
        "t": "batch",
        "frames": frames
            .iter()
            .map(|(id, raw)| serde_json::json!({
                "id": hex_encode(id.as_bytes()),
                "frame": base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    raw,
                ),
            }))
            .collect::<Vec<_>>(),
    })
}

/// 解不出的帧跳过：入库时的自证（解密→重算身份）是最后一道门。
fn parse_frames(msg: &serde_json::Value) -> Vec<(SyncId, Vec<u8>)> {
    let mut frames = Vec::new();
    for item in msg["frames"].as_array().cloned().unwrap_or_default() {
        let id = item["id"].as_str().unwrap_or_default();
        let frame = item["frame"].as_str().unwrap_or_default();
        let (Ok(raw), Ok(decoded)) = (
            hex_decode32(id),
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, frame),
        ) else {
            // 坏帧跳过：自证入库是最后一道门，不整轮失败。
            continue;
        };
        frames.push((SyncId::from_bytes(raw), decoded));
    }
    frames
}

fn hex_all(ids: &[SyncId]) -> Vec<String> {
    ids.iter().map(|id| hex_encode(id.as_bytes())).collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(HEX[(byte >> 4) as usize] as char);
        text.push(HEX[(byte & 15) as usize] as char);
    }
    text
}

fn hex_decode32(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 {
        return Err(format!("bad id length: {}", text.len()));
    }
    let mut raw = [0u8; 32];
    for (index, pair) in text.as_bytes().chunks(2).enumerate() {
        raw[index] = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Ok(raw)
}

fn nibble(byte: u8) -> Result<u8, String> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(format!("bad hex: {byte}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 坏身份跳过不整轮失败：relay 是盲的，里面可能有任何人写的东西。
    fn parse_ids(msg: &serde_json::Value) -> Result<Vec<SyncId>, String> {
        parse_id_list(msg, "ids")
    }

    /// `Ids` 的列表在 `ids` 下，`Want` 的在 `want` 下。
    fn parse_id_list(msg: &serde_json::Value, key: &str) -> Result<Vec<SyncId>, String> {
        let mut ids = Vec::new();
        for item in msg[key].as_array().cloned().unwrap_or_default() {
            let text = item.as_str().unwrap_or_default();
            if let Ok(raw) = hex_decode32(text) {
                ids.push(SyncId::from_bytes(raw));
            }
            // 坏身份跳过：relay 是盲的，不整轮失败。
        }
        Ok(ids)
    }

    fn sync_id(first: u8) -> SyncId {
        let mut raw = [0u8; 32];
        raw[0] = first;
        SyncId::from_bytes(raw)
    }

    #[test]
    fn hex_round_trip_and_rejects() {
        let raw = [0xABu8; 32];
        assert_eq!(hex_decode32(&hex_encode(&raw)).unwrap(), raw);
        assert!(hex_decode32("zz").is_err());
        assert!(hex_decode32(&"ab".repeat(31)).is_err());
        assert!(hex_decode32(&format!("{}g", "a".repeat(63))).is_err());
    }

    #[test]
    fn diff_sets_splits_push_and_pull() {
        let (push, pull) = diff_sets(&[sync_id(1), sync_id(2)], &[sync_id(2), sync_id(3)]);
        assert_eq!(push, vec![sync_id(1)]);
        assert_eq!(pull, vec![sync_id(3)]);
    }

    #[test]
    fn backoff_caps_at_thirty() {
        assert_eq!(backoff_secs(0), 1);
        assert_eq!(backoff_secs(3), 8);
        assert_eq!(backoff_secs(5), 30);
        assert_eq!(backoff_secs(100), 30);
    }

    #[test]
    fn bad_ids_are_skipped_not_fatal() {
        let msg = serde_json::json!({"ids": [hex_encode(sync_id(4).as_bytes()), "nope"]});
        assert_eq!(parse_ids(&msg).unwrap(), vec![sync_id(4)]);
        // `Want` 的列表键是 `want`，别和 `ids` 搞混（搞混则推出去的帧永远为 0）。
        let want = serde_json::json!({"t": "want", "want": [hex_encode(sync_id(4).as_bytes())]});
        assert_eq!(parse_id_list(&want, "want").unwrap(), vec![sync_id(4)]);
        assert!(parse_id_list(&want, "ids").unwrap().is_empty());
        let batch = serde_json::json!({"frames": [{"id": "nope", "frame": "!!!"}]});
        assert!(parse_frames(&batch).is_empty());
    }

    #[test]
    fn relay_url_must_be_ws() {
        let base = SyncConfig {
            relay_url: String::new(),
            api_key: None,
            poll_secs: 15,
        };
        for url in [
            "ws://127.0.0.1:8800/v1/sync/ws",
            "wss://example.com/v1/sync/ws",
        ] {
            assert!(SyncConfig {
                relay_url: url.to_owned(),
                ..base.clone()
            }
            .validate()
            .is_ok());
        }
        assert!(SyncConfig {
            relay_url: "http://127.0.0.1:8800/v1/sync/ws".into(),
            ..base.clone()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn validate_keeps_secrets_out_of_errors() {
        let with_password = SyncConfig {
            relay_url: "ws://user:hunter2@relay.test/v1/sync/ws".to_owned(),
            api_key: None,
            poll_secs: 15,
        };
        let error = with_password.validate().unwrap_err();
        assert!(!error.contains("hunter2"), "{error}");
        assert!(!error.contains("user"), "{error}");

        let with_query = SyncConfig {
            relay_url: "wss://relay.test/v1/sync/ws?token=sekret".to_owned(),
            api_key: Some("sekret".to_owned()),
            poll_secs: 15,
        };
        let error = with_query.validate().unwrap_err();
        assert!(!error.contains("sekret"), "{error}");
    }

    #[test]
    fn validate_rejects_fragments_and_bad_api_keys() {
        let fragment = SyncConfig {
            relay_url: "wss://relay.test/v1/sync/ws#sekret".to_owned(),
            api_key: None,
            poll_secs: 15,
        };
        let error = fragment.validate().unwrap_err();
        assert!(!error.contains("sekret"), "{error}");

        let bad_key = SyncConfig {
            relay_url: "ws://relay.test/v1/sync/ws".to_owned(),
            api_key: Some("bad\nkey".to_owned()),
            poll_secs: 15,
        };
        let error = bad_key.validate().unwrap_err();
        assert!(!error.contains("bad"), "{error}");
    }

    #[test]
    fn poll_interval_must_be_positive() {
        let config = SyncConfig {
            relay_url: "ws://relay.test/v1/sync/ws".to_owned(),
            api_key: None,
            poll_secs: 0,
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn state_serializes_as_a_flat_tag() {
        assert_eq!(
            serde_json::to_value(SyncState::Connecting).unwrap(),
            serde_json::json!({"state": "connecting"})
        );
        assert_eq!(
            serde_json::to_value(SyncState::Syncing).unwrap(),
            serde_json::json!({"state": "syncing"})
        );
        assert_eq!(
            serde_json::to_value(SyncState::Live).unwrap(),
            serde_json::json!({"state": "live"})
        );
        assert_eq!(
            serde_json::to_value(SyncState::Retrying {
                message: "relay closed connection".to_owned(),
                retry_secs: 8,
            })
            .unwrap(),
            serde_json::json!({
                "state": "retrying",
                "message": "relay closed connection",
                "retry_secs": 8,
            })
        );
    }
}

#[cfg(test)]
mod live_tests {
    use std::future::IntoFuture;

    use synap_surface::Library;

    use super::*;

    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir() -> TempDir {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "synap-net-sync-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    /// 只解 `/status`：测试要确认 relay 没被写脏，不值得为此拉一个 HTTP 客户端。
    fn relay_status_blocking(base: &str) -> Option<serde_json::Value> {
        use std::io::{Read, Write};
        let target = base.strip_prefix("http://")?;
        let mut stream = std::net::TcpStream::connect(target).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .ok()?;
        let request =
            format!("GET /status HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).ok()?;
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).ok()?;
        let head_end = bytes.windows(4).position(|window| window == b"\r\n\r\n")?;
        serde_json::from_slice(&bytes[head_end + 4..]).ok()
    }

    /// 阻塞调用（裸 TCP 客户端、库线程 mpsc）全部进 blocking 池：
    /// `#[tokio::test]` 默认单线程，绝不能在上面直接堵。
    async fn relay_status(base: &str) -> Option<serde_json::Value> {
        let base = base.to_owned();
        tokio::task::spawn_blocking(move || relay_status_blocking(&base))
            .await
            .ok()?
    }

    async fn wait_status(base: &str, key: &str, want: u64) {
        for _ in 0..150 {
            if let Some(status) = relay_status(base).await {
                if status[key].as_u64() == Some(want) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("timed out waiting for {key} == {want}");
    }

    async fn wait_status_min(base: &str, key: &str, want: u64) {
        for _ in 0..150 {
            if let Some(status) = relay_status(base).await {
                if status[key].as_u64().is_some_and(|got| got >= want) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("timed out waiting for {key} >= {want}");
    }

    async fn serve_relay() -> (String, String) {
        let relay = synap_relay::AppState::new(
            "test-relay".to_owned(),
            synap_relay::RelayAuth::Disabled,
            synap_relay::RelayBackend::memory(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, synap_relay::build_router(relay)).into_future());
        (format!("http://{addr}"), format!("ws://{addr}/v1/sync/ws"))
    }

    fn config(relay_url: String) -> SyncConfig {
        SyncConfig {
            relay_url,
            api_key: None,
            poll_secs: 1,
        }
    }

    #[tokio::test]
    async fn reconcile_pulls_a_chain_across_multiple_wire_batches() {
        use synap_core::{Block, BlockHash, BlockHeader, EntityId, Hlc, SchemaId};
        use synap_store::{CommitBatch, MasterCustody, Volume, MAIN_ROOT};

        let sender_dir = temp_dir();
        let receiver_dir = temp_dir();
        let sender = Volume::create(&sender_dir.0.join("volume"), MasterCustody::Embedded).unwrap();
        let mut receiver = Volume::create(
            &receiver_dir.0.join(synap_engine::vault::VOLUME_FILE),
            MasterCustody::Embedded,
        )
        .unwrap();
        let secret = sender
            .volume
            .export_content_key(&receiver.volume.device_id())
            .unwrap();
        receiver
            .volume
            .install_content_key(&receiver.master, &sender.volume.device_id(), &secret)
            .unwrap();
        drop(receiver);
        synap_engine::config::VaultConfig::init(
            &receiver_dir.0,
            &synap_engine::config::VaultConfig::new("receiver".into(), 0),
        )
        .unwrap();
        let receiver = synap_engine::open_session(&receiver_dir.0, "receiver").unwrap();

        let entity_id = EntityId::new();
        let mut blocks = Vec::new();
        let mut parents = Vec::new();
        for n in 0..(BATCH_LIMIT + 1) {
            let block = Block {
                header: BlockHeader {
                    entity_id,
                    parents,
                    schema_id: SchemaId::parse("notes/item").unwrap(),
                    schema_version: BlockHash::ZERO,
                    hlc: Hlc {
                        physical_ms: n as u64 + 1,
                        logical: 0,
                        node_id: 1,
                    },
                    author: None,
                    is_tombstone: false,
                },
                payload: n.to_le_bytes().to_vec(),
            };
            parents = vec![block.hash().unwrap()];
            blocks.push(block);
        }
        sender
            .volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(blocks))
            .unwrap();
        let ids = sender.volume.blockset_ids().unwrap();
        let frames = sender.volume.sync_frames(&ids).unwrap();

        let (base, relay_url) = serve_relay().await;
        let config = config(relay_url);
        let (mut write, mut read) = connect(&config).await.unwrap().split();
        for chunk in frames.chunks(BATCH_LIMIT) {
            send(&mut write, batch_json(chunk)).await.unwrap();
            assert_eq!(next_msg(&mut read).await.unwrap()["accepted"], chunk.len());
        }
        assert!(relay_status(&base).await.is_some());
        drop((write, read));
        let (mut write, mut read) = connect(&config).await.unwrap().split();
        tokio::time::timeout(
            Duration::from_secs(10),
            reconcile(&receiver.library, &mut write, &mut read),
        )
        .await
        .unwrap()
        .unwrap();
        let got = blocking(&receiver.library, |lib| lib.sync_leaves())
            .await
            .unwrap();
        assert!(ids.iter().all(|id| got.contains(id)));
    }

    /// 本地建实体 → 常驻任务对账推出 → relay 收到帧；全程不断连。
    #[tokio::test]
    async fn live_sync_pushes_local_frames_to_relay() {
        let dir = temp_dir();
        let data_dir = dir.0.clone();
        let session =
            tokio::task::spawn_blocking(move || synap_engine::open_session(&data_dir, "sync-test"))
                .await
                .expect("spawn")
                .expect("open");

        let (base, relay_url) = serve_relay().await;
        let config = SyncConfig {
            poll_secs: 3600,
            ..config(relay_url)
        };

        let (stop_tx, stop_rx) = watch::channel(());
        let (status_tx, _status_rx) = watch::channel(SyncState::Connecting);
        let handle = tokio::spawn(run_sync(
            session.library.clone(),
            config,
            stop_rx,
            status_tx,
        ));

        // 先等长连接建好。
        wait_status(&base, "live_subscribers", 1).await;

        // 轮询远晚于测试截止；新帧必须由本地提交唤醒并推出去。
        let library = session.library.clone();
        tokio::task::spawn_blocking(move || {
            library
                .plugin(synap_runtime::AUTHORING_GUIDE, true, None)
                .expect("install guide");
            library
                .create_entity(
                    "me.course/grade@1",
                    serde_json::json!({ "title": "sync", "score": 7, "credits": 1 }),
                )
                .expect("create");
        })
        .await
        .expect("spawn");
        // 插件安装与建实体都会落块，帧数 ≥1 即可（具体几块随实现变）。
        let expected = session.library.sync_leaves().unwrap().len() as u64;
        wait_status_min(&base, "frames", expected).await;

        let _ = stop_tx.send(());
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("sync task exits on stop")
            .expect("no panic");
    }

    /// 别人的内容密钥：先拉后推，帧在入库自证处整批拒绝，relay 不许被写脏。
    #[tokio::test]
    async fn sync_refuses_a_relay_holding_another_vaults_frames() {
        use synap_core::{Block, BlockHash, BlockHeader, EntityId, Hlc, SchemaId};
        use synap_store::{CommitBatch, MasterCustody, Volume, MAIN_ROOT};

        let sender_dir = temp_dir();
        let sender = Volume::create(&sender_dir.0.join("volume"), MasterCustody::Embedded).unwrap();
        let block = Block {
            header: BlockHeader {
                entity_id: EntityId::new(),
                parents: Vec::new(),
                schema_id: SchemaId::parse("notes/item").unwrap(),
                schema_version: BlockHash::ZERO,
                hlc: Hlc {
                    physical_ms: 1,
                    logical: 0,
                    node_id: 1,
                },
                author: None,
                is_tombstone: false,
            },
            payload: b"foreign vault".to_vec(),
        };
        sender
            .volume
            .commit(MAIN_ROOT, None, CommitBatch::of_blocks(vec![block]))
            .unwrap();
        let foreign_ids = sender.volume.blockset_ids().unwrap();
        let foreign_frames = sender.volume.sync_frames(&foreign_ids).unwrap();

        let (base, relay_url) = serve_relay().await;
        let config = config(relay_url);
        let (mut write, mut read) = connect(&config).await.unwrap().split();
        send(&mut write, batch_json(&foreign_frames)).await.unwrap();
        assert_eq!(
            next_msg(&mut read).await.unwrap()["accepted"],
            foreign_frames.len()
        );
        drop((write, read));
        let before = relay_status(&base).await.unwrap()["frames"]
            .as_u64()
            .unwrap();
        assert_eq!(before, foreign_ids.len() as u64);

        let receiver_dir = temp_dir();
        let data_dir = receiver_dir.0.clone();
        let receiver =
            tokio::task::spawn_blocking(move || synap_engine::open_session(&data_dir, "receiver"))
                .await
                .expect("spawn")
                .expect("open");
        let mut config = config;
        // 密钥绝不能被回显进状态/日志。
        config.api_key = Some("sekret-value".to_owned());

        let (stop_tx, stop_rx) = watch::channel(());
        let (status_tx, mut status_rx) = watch::channel(SyncState::Connecting);
        let handle = tokio::spawn(run_sync(
            receiver.library.clone(),
            config,
            stop_rx,
            status_tx,
        ));
        let state = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                status_rx.changed().await.expect("status channel");
                let state = status_rx.borrow_and_update().clone();
                if matches!(state, SyncState::Retrying { .. }) {
                    break state;
                }
            }
        })
        .await
        .expect("foreign relay fails the round");
        let SyncState::Retrying { message, .. } = &state else {
            unreachable!()
        };
        assert!(message.contains("rejected"), "{message}");
        assert!(!message.contains("sekret-value"), "{message}");
        assert!(!message.contains(&base), "{message}");

        let after = relay_status(&base).await.unwrap()["frames"]
            .as_u64()
            .unwrap();
        assert_eq!(
            after, before,
            "the receiver must not push into a foreign relay"
        );

        let _ = stop_tx.send(());
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("sync task exits on stop")
            .expect("no panic");
        assert!(matches!(*status_rx.borrow(), SyncState::Retrying { .. }));
    }

    /// 握手永远不答时，`stop` 仍能立刻收走任务，不用等连接超时。
    #[tokio::test]
    async fn stop_cancels_a_connect_that_never_answers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // 接住 TCP 就不再说话：WS 握手会一直等响应。
        let idle = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });

        let dir = temp_dir();
        let data_dir = dir.0.clone();
        let session =
            tokio::task::spawn_blocking(move || synap_engine::open_session(&data_dir, "stop-test"))
                .await
                .expect("spawn")
                .expect("open");
        let (stop_tx, stop_rx) = watch::channel(());
        let (status_tx, mut status_rx) = watch::channel(SyncState::Connecting);
        let handle = tokio::spawn(run_sync(
            session.library.clone(),
            config(format!("ws://{addr}/v1/sync/ws")),
            stop_rx,
            status_tx,
        ));
        tokio::time::timeout(Duration::from_secs(5), status_rx.changed())
            .await
            .expect("task starts connecting")
            .expect("status channel");
        assert_eq!(*status_rx.borrow_and_update(), SyncState::Connecting);
        // 给它一点时间真正进入握手，再从外面关掉。
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = stop_tx.send(());
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("stop must cancel the pending handshake")
            .expect("no panic");
        idle.abort();
    }
}
