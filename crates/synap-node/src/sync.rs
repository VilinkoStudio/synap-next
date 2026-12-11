//! relay 长连接同步：WS 对账 + 订阅推送 + 断线重连。
//!
//! 一次会话 = `Hello→Root→NodesReq→Nodes→Batch→WantReq→Subscribe`，
//! 之后连接保持：远端 `Batch` 直接入库，本地 poll 到新根就再对账一轮推出去。
//! 集合幂等，乱序/重发/回声都无害；断线重连后整轮重对账补齐。
//!
//! 卷访问全部经 [`EngineLibrary`] 的 Job 进库线程，不碰 Lua；async 侧用
//! `spawn_blocking` 包一层，避免堵住 tokio worker。

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use synap_core::{NodeHash, SyncId};
use tokio::sync::watch;

use synap_engine::EngineLibrary;

#[derive(Debug, Clone)]
pub struct SyncConfig {
    /// relay 的 WS 地址，例如 `ws://127.0.0.1:8800/v1/sync/ws`。
    pub relay_url: String,
    /// relay 没设 API Key 时填 `None`。
    pub api_key: Option<String>,
    /// 本地新帧发现间隔（秒）。
    pub poll_secs: u64,
}

/// 一次入库/推送的分片。relay 侧同样建议 ≤200 帧一批。
const BATCH_LIMIT: usize = 200;
/// 应用层心跳间隔（秒）：NAT 保活 + 半开检测。
const PING_SECS: u64 = 30;
/// 重连退避上限（秒）。
const MAX_BACKOFF_SECS: u64 = 30;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type WriteHalf = futures_util::stream::SplitSink<WsStream, tokio_tungstenite::tungstenite::Message>;
type ReadHalf = futures_util::stream::SplitStream<WsStream>;

/// 常驻任务：连上 relay 就一直跑，`stop` 到就退出。断线/对端挂了自动退避重连。
pub async fn run_sync(library: Arc<EngineLibrary>, cfg: SyncConfig, mut stop: watch::Receiver<()>) {
    if let Err(err) = check_url(&cfg.relay_url) {
        eprintln!("synap-sync: {err}");
        return;
    }
    let mut failures: u32 = 0;
    loop {
        if is_stopped(&stop) {
            break;
        }
        match sync_session(&library, &cfg, &mut stop).await {
            Ok(()) => break,
            Err(err) => {
                let wait = backoff_secs(failures);
                failures = failures.saturating_add(1);
                eprintln!("synap-sync: {err}; retry in {wait}s");
                if sleep_or_stop(wait, &stop).await {
                    break;
                }
            }
        }
    }
    eprintln!("synap-sync: stopped");
}

/// 一次连接的生命期：对账 → 订阅 → 长连接，直到断线或 `stop`。
async fn sync_session(
    library: &Arc<EngineLibrary>,
    cfg: &SyncConfig,
    stop: &mut watch::Receiver<()>,
) -> Result<(), String> {
    let ws = connect(cfg).await?;
    let (mut write, mut read) = ws.split();
    let mut last = reconcile(library, &mut write, &mut read).await?;
    send(&mut write, serde_json::json!({"t": "subscribe"})).await?;
    let mut incoming = Vec::new();
    expect(&mut write, &mut read, &mut incoming, "subscribed").await?;
    ingest_frames(library, incoming).await?;
    eprintln!("synap-sync: live on {}", cfg.relay_url);

    let mut poll = tokio::time::interval(Duration::from_secs(cfg.poll_secs.max(1)));
    let mut ping = tokio::time::interval(Duration::from_secs(PING_SECS));
    poll.tick().await;
    ping.tick().await;
    loop {
        tokio::select! {
            _ = stop.changed() => return Ok(()),
            msg = read.next() => {
                let Some(msg) = msg else {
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
                        let n = ingest_frames(library, parse_frames(&value)).await?;
                        eprintln!("synap-sync: live +{n} frames");
                    }
                    Some("stale") => {
                        last = reconcile(library, &mut write, &mut read).await?;
                    }
                    Some("ping") => {
                        send(&mut write, serde_json::json!({"t": "pong"})).await?;
                    }
                    _ => {}
                }
            }
            _ = poll.tick() => {
                let current = root_of(library).await?;
                if current != last {
                    last = reconcile(library, &mut write, &mut read).await?;
                    eprintln!("synap-sync: pushed local changes");
                }
            }
            _ = ping.tick() => {
                send(&mut write, serde_json::json!({"t": "ping"})).await?;
            }
        }
    }
}

/// 整轮对账：推出本地多的，拉回本地缺的。返回轮次开始时看到的根；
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
    let remote = match root_msg["root"].as_str() {
        Some(text) => Some(NodeHash::from_bytes(hex_decode32(text)?)),
        None => None,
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
            return Err("relay omitted a blockset node".into());
        }
    }
    let remote_ids = synap_sync::remote_ids(remote, &resolved).map_err(|err| err.to_string())?;
    let local_ids = blocking(library, |lib| lib.sync_leaves()).await?;
    let (push, pull) = diff_sets(&local_ids, &remote_ids);

    for chunk in push.chunks(BATCH_LIMIT) {
        let want = chunk.to_vec();
        let frames = blocking(library, move |lib| lib.sync_frames(&want)).await?;
        if frames.is_empty() {
            continue;
        }
        send(write, batch_json(&frames)).await?;
        let ack = expect(write, read, &mut incoming, "ack").await?;
        if ack["accepted"].as_u64() != Some(frames.len() as u64) {
            return Err("relay did not accept all frames".into());
        }
    }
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
            return Err("relay did not return all requested frames".into());
        }
        incoming.extend(frames);
    }
    // Frames on the wire are ordered by SyncId, not by ancestry. Validate and
    // commit the complete pull together so the store can order parents first.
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
            Some("stale") => return Err("relay lost buffered frames during reconcile".into()),
            Some("ping") => send(write, serde_json::json!({"t": "pong"})).await?,
            _ => {}
        }
    }
}

async fn next_msg(read: &mut ReadHalf) -> Result<serde_json::Value, String> {
    match read.next().await {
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
    write
        .send(tokio_tungstenite::tungstenite::Message::Text(
            value.to_string().into(),
        ))
        .await
        .map_err(|err| format!("relay write: {err}"))
}

async fn connect(cfg: &SyncConfig) -> Result<WsStream, String> {
    check_url(&cfg.relay_url)?;
    let uri: axum::http::Uri = cfg
        .relay_url
        .parse()
        .map_err(|err| format!("bad relay url: {err}"))?;
    let host = uri
        .authority()
        .map(|authority| authority.as_str())
        .unwrap_or("localhost")
        .to_owned();
    let mut builder = axum::http::Request::builder()
        .method("GET")
        .uri(&cfg.relay_url)
        .header("Host", host)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            tokio_tungstenite::tungstenite::handshake::client::generate_key(),
        );
    if let Some(key) = &cfg.api_key {
        builder = builder.header("x-api-key", key);
    }
    let request = builder
        .body(())
        .map_err(|err| format!("bad relay request: {err}"))?;
    let (ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|err| format!("relay connect: {err}"))?;
    Ok(ws)
}

fn check_url(url: &str) -> Result<(), String> {
    let uri: axum::http::Uri = url.parse().map_err(|err| format!("bad relay url: {err}"))?;
    match uri.scheme_str() {
        Some("ws") | Some("wss") => Ok(()),
        other => Err(format!("relay url scheme must be ws/wss, got {other:?}")),
    }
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
    blocking(library, move |lib| lib.ingest_frames(&frames)).await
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
            eprintln!("synap-sync: skip bad frame for {id:?}");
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
            match hex_decode32(text) {
                Ok(raw) => ids.push(SyncId::from_bytes(raw)),
                Err(_) => eprintln!("synap-sync: skip bad id {text:?}"),
            }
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
        assert!(check_url("ws://127.0.0.1:8800/v1/sync/ws").is_ok());
        assert!(check_url("wss://example.com/v1/sync/ws").is_ok());
        assert!(check_url("http://127.0.0.1:8800/v1/sync/ws").is_err());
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
            "synap-node-sync-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    /// 阻塞调用（裸 TCP 客户端、库线程 mpsc）全部进 blocking 池：
    /// `#[tokio::test]` 默认单线程，绝不能在上面直接堵。
    async fn relay_status(base: &str) -> Option<serde_json::Value> {
        let base = base.to_owned();
        tokio::task::spawn_blocking(move || crate::client::get_json(&base, "/status"))
            .await
            .ok()?
            .ok()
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

        let relay = synap_relay::AppState::new(
            "test-relay".to_owned(),
            synap_relay::RelayAuth::Disabled,
            synap_relay::RelayBackend::memory(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, synap_relay::build_router(relay)).into_future());
        let config = SyncConfig {
            relay_url: format!("ws://{addr}/v1/sync/ws"),
            api_key: None,
            poll_secs: 1,
        };
        let (mut write, mut read) = connect(&config).await.unwrap().split();
        for chunk in frames.chunks(BATCH_LIMIT) {
            send(&mut write, batch_json(chunk)).await.unwrap();
            assert_eq!(next_msg(&mut read).await.unwrap()["accepted"], chunk.len());
        }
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
        let session = tokio::task::spawn_blocking(move || {
            synap_engine::open_session(&data_dir, "sync-test")
        })
        .await
        .expect("spawn")
        .expect("open");

        let relay = synap_relay::AppState::new(
            "test-relay".to_owned(),
            synap_relay::RelayAuth::Disabled,
            synap_relay::RelayBackend::memory(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, synap_relay::build_router(relay)).into_future());
        let base = format!("http://{addr}");
        let config = SyncConfig {
            relay_url: format!("ws://{addr}/v1/sync/ws"),
            api_key: None,
            poll_secs: 1,
        };

        let (stop_tx, stop_rx) = watch::channel(());
        let handle = tokio::spawn(run_sync(session.library.clone(), config, stop_rx));

        // 先等长连接建好。
        wait_status(&base, "live_subscribers", 1).await;

        // 本地建一个实体，下一轮 poll 就该推出去。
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
        wait_status_min(&base, "frames", 1).await;

        let _ = stop_tx.send(());
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("sync task exits on stop")
            .expect("no panic");
    }
}
