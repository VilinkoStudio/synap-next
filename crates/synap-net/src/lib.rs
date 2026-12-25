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

mod fault;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use fault::{Fault, FaultKind};

use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, Request, Uri};
use serde::Serialize;
use synap_core::{NodeHash, SyncId};
use synap_engine::{EngineLibrary, MainWatcher};
use synap_sync::Progress;
use tokio::sync::{watch, Notify};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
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

/// 常驻任务现在在做什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum SyncState {
    /// 正在连 relay（含 TLS 与 WS 握手）。
    Connecting,
    /// 已连上，正在比较或搬运。
    Syncing,
    /// 对账完成并订阅，长连接保持中。
    Live,
    /// 这一轮失败；到 `retry_at`（Unix 毫秒）自动重连。
    Retrying { trouble: Fault, retry_at: u64 },
}

/// 最近一次与中继内容完全一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Aligned {
    /// Unix 毫秒，本机时钟。
    pub at: u64,
    /// 那之后本机又多了多少处还没交给中继。数不出来时没有。
    pub behind: Option<usize>,
    #[serde(skip)]
    root: Option<NodeHash>,
}

/// 一个中继的可见状态。序列化成扁平 JSON：
/// `{"state":"live","durable":true,"aligned":{"at":…,"behind":0}}`。
///
/// 中继不是设备：`aligned` 只说明密文到了中继，不说明别的设备已经读到。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RelayStatus {
    #[serde(flatten)]
    pub state: SyncState,
    /// 中继自报：重启后数据还在不在。没说就是 `None`。
    pub durable: Option<bool>,
    pub aligned: Option<Aligned>,
}

impl RelayStatus {
    pub fn connecting() -> Self {
        Self {
            state: SyncState::Connecting,
            durable: None,
            aligned: None,
        }
    }
}

/// 状态的唯一写入口。没有变化就不惊动接收者。
struct Board(watch::Sender<RelayStatus>);

impl Board {
    fn change(&self, change: impl FnOnce(&mut RelayStatus)) {
        self.0.send_if_modified(|status| {
            let before = status.clone();
            change(status);
            *status != before
        });
    }

    fn state(&self, state: SyncState) {
        self.change(|status| status.state = state);
    }

    fn aligned(&self, root: Option<NodeHash>) {
        self.change(|status| {
            status.aligned = Some(Aligned {
                at: unix_ms(),
                behind: Some(0),
                root,
            })
        });
    }

    /// 连不上的时候本机还在写。数一数上次一致之后又多了多少。
    async fn count_behind(&self, library: &Arc<EngineLibrary>) {
        let Some(aligned) = self.0.borrow().aligned.clone() else {
            return;
        };
        let base = vec![aligned.root];
        let counted = blocking(library, move |lib| lib.sync_behind(base)).await;
        let behind = counted.ok().and_then(|counted| counted.behind[0]);
        self.change(|status| {
            if let Some(aligned) = &mut status.aligned {
                aligned.behind = behind;
            }
        });
    }
}

fn unix_ms() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.unwrap_or_default().as_millis() as u64
}

/// 一次入库/推送的分片。relay 侧同样建议 ≤200 帧一批。
const BATCH_LIMIT: usize = 200;
/// 应用层心跳间隔（秒）：NAT 保活 + 半开检测。
const PING_SECS: u64 = 30;
/// 重连退避上限（秒）。
const MAX_BACKOFF_SECS: u64 = 30;
/// 中继里是别的资料库时，多久再看一次（秒）。
const FOREIGN_REST_SECS: u64 = 300;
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

/// 常驻任务：连上 relay 就一直跑，`stop` 到就退出。断线/对端挂了自动退避重连，
/// `nudge` 让它不等退避、马上再试（网络恢复、应用回到前台、用户点了重试）。
///
/// `status` 每次状态变化都会推送；没有接收者时照常工作。`cfg` 先过
/// [`SyncConfig::validate`]，调用方最好提前校验并把错误交给用户。
pub async fn run_sync(
    library: Arc<EngineLibrary>,
    cfg: SyncConfig,
    mut stop: watch::Receiver<()>,
    nudge: Arc<Notify>,
    status: watch::Sender<RelayStatus>,
) {
    if cfg.validate().is_err() {
        return;
    }
    let board = Board(status);
    // 一个外层 select 管住整个任务：取消时直接丢掉会话 future，
    // 连接/读写/对账/退避里所有 await 一起结束。
    tokio::select! {
        _ = stop.changed() => {}
        _ = keep_syncing(&library, &cfg, &nudge, &board) => {}
    }
}

async fn keep_syncing(
    library: &Arc<EngineLibrary>,
    cfg: &SyncConfig,
    nudge: &Notify,
    board: &Board,
) {
    let mut failures: u32 = 0;
    loop {
        board.state(SyncState::Connecting);
        let mut reached_live = false;
        let Err(trouble) = sync_session(library, cfg, board, &mut reached_live).await;
        // 跑通过一轮后再断线，不算连续失败：从头开始退避。
        if reached_live {
            failures = 0;
        }
        let rest = rest_secs(trouble.kind, failures);
        failures = failures.saturating_add(1);
        board.state(SyncState::Retrying {
            trouble,
            retry_at: unix_ms() + rest * 1000,
        });
        rest_until(library, Duration::from_secs(rest), nudge, board).await;
    }
}

/// 退避，同时让「还有多少没交给中继」跟着本机的写入走。
async fn rest_until(library: &Arc<EngineLibrary>, rest: Duration, nudge: &Notify, board: &Board) {
    let mut changes = library.subscribe_main();
    let wake = tokio::time::sleep(rest);
    tokio::pin!(wake);
    board.count_behind(library).await;
    loop {
        tokio::select! {
            _ = &mut wake => return,
            _ = nudge.notified() => return,
            changed = changes.changed() => {
                if changed.is_err() {
                    return wake.await;
                }
                board.count_behind(library).await;
            }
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
    board: &Board,
    reached_live: &mut bool,
) -> Result<std::convert::Infallible, Fault> {
    let mut changes = library.subscribe_main();
    let ws = connect(cfg).await?;
    let (mut write, mut read) = ws.split();
    board.state(SyncState::Syncing);
    let mut last = align(library, &mut write, &mut read, board).await?;
    send(&mut write, serde_json::json!({"t": "subscribe"})).await?;
    let mut incoming = Vec::new();
    expect(&mut write, &mut read, &mut incoming, "subscribed").await?;
    ingest_frames(library, incoming).await?;
    *reached_live = true;
    board.state(SyncState::Live);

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
                if let Some(value) = message(next)? {
                    match value["t"].as_str() {
                        Some("batch") => {
                            ingest_frames(library, parse_frames(&value)).await?;
                        }
                        Some("stale") => {
                            last = align(library, &mut write, &mut read, board).await?;
                            board.state(SyncState::Live);
                        }
                        Some("ping") => {
                            send(&mut write, serde_json::json!({"t": "pong"})).await?;
                        }
                        _ => {}
                    }
                }
                // 处理期间（尤其入库/对账）可能很久，静默计时从活干完再算。
                read_deadline = Instant::now() + Duration::from_secs(READ_TIMEOUT_SECS);
            }
            _ = tokio::time::sleep_until(read_deadline) => return Err(silent()),
            // 唤醒只说明 main 变了。投影重建不改变 blockset，不能因此上行。
            _ = async { tokio::select! { _ = poll.tick() => (), _ = changes.changed() => () } } => {
                if root_of(library).await? != last {
                    last = align(library, &mut write, &mut read, board).await?;
                    board.state(SyncState::Live);
                    read_deadline = Instant::now() + Duration::from_secs(READ_TIMEOUT_SECS);
                }
            }
            _ = ping.tick() => {
                send(&mut write, serde_json::json!({"t": "ping"})).await?;
            }
        }
    }
}

/// 对账到中继和本机某个根一致为止，返回那个根。之后的本地写入要再对一次。
async fn align(
    library: &Arc<EngineLibrary>,
    write: &mut WriteHalf,
    read: &mut ReadHalf,
    board: &Board,
) -> Result<Option<NodeHash>, Fault> {
    loop {
        let round = reconcile(library, write, read, board).await?;
        // 拉到过东西，本机的根就变了，中继是否也停在新根上要再问一次。
        if !round.pulled {
            board.aligned(round.root);
            return Ok(round.root);
        }
    }
}

struct Round {
    /// 轮次开始时本机的根。
    root: Option<NodeHash>,
    pulled: bool,
}

/// 整轮对账：先拉齐远端，再推本地多的。
async fn reconcile(
    library: &Arc<EngineLibrary>,
    write: &mut WriteHalf,
    read: &mut ReadHalf,
    board: &Board,
) -> Result<Round, Fault> {
    let root = root_of(library).await?;
    let mut incoming = Vec::new();
    send(
        write,
        serde_json::json!({
            "t": "hello",
            "root": root.map(|hash| hex_encode(hash.as_bytes())),
        }),
    )
    .await?;
    let root_msg = expect(write, read, &mut incoming, "root").await?;
    // 空库必须显式 `null`；缺字段或类型不对是坏帧，不能当成空库继续推。
    let remote = match root_msg.get("root") {
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => Some(NodeHash::from_bytes(hex_decode32(text)?)),
        _ => return Err(bad("relay sent a root frame without a root field")),
    };
    board.change(|status| status.durable = root_msg["durable"].as_bool());
    let mut progress = blocking(library, move |lib| lib.compare(remote)).await?;
    let difference = loop {
        let comparison = match progress {
            Progress::Settled(difference) => break difference,
            Progress::Asking(comparison) => comparison,
        };
        board.state(SyncState::Syncing);
        let hashes: Vec<_> = comparison
            .wants()
            .iter()
            .map(|hash| hex_encode(hash.as_bytes()))
            .collect();
        send(
            write,
            serde_json::json!({"t": "nodes_req", "hashes": hashes}),
        )
        .await?;
        let nodes_msg = expect(write, read, &mut incoming, "nodes").await?;
        let mut nodes = Vec::new();
        for item in nodes_msg["nodes"].as_array().into_iter().flatten() {
            let hash = hex_decode32(item["hash"].as_str().unwrap_or_default())?;
            let body = base64::Engine::decode(
                &base64::engine::general_purpose::STANDARD,
                item["body"].as_str().unwrap_or_default(),
            )
            .map_err(|err| bad(format!("bad node: {err}")))?;
            nodes.push((NodeHash::from_bytes(hash), body));
        }
        progress = blocking(library, move |lib| lib.supply(comparison, nodes)).await?;
    };
    let (push, pull) = (difference.surplus, difference.missing);
    if !(push.is_empty() && pull.is_empty()) {
        board.state(SyncState::Syncing);
    }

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
            return Err(bad("relay did not return all requested frames"));
        }
        incoming.extend(frames);
    }
    // Frames on the wire are ordered by SyncId, not by ancestry. Validate and
    // commit the complete pull together so the store can order parents first.
    let mut pulled = !incoming.is_empty();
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
            return Err(bad("relay did not accept all frames"));
        }
    }
    // 实时批次只可能在订阅后到达，推完再收一遍，下一轮 poll 前不丢。
    pulled |= !incoming.is_empty();
    ingest_frames(library, incoming).await?;
    Ok(Round { root, pulled })
}

/// 读到 `want` 之前的实时帧先合并进本轮，等父块一起到齐。
async fn expect(
    write: &mut WriteHalf,
    read: &mut ReadHalf,
    incoming: &mut Vec<(SyncId, Vec<u8>)>,
    want: &str,
) -> Result<serde_json::Value, Fault> {
    loop {
        let msg = next_msg(read).await?;
        if msg["t"] == want {
            return Ok(msg);
        }
        match msg["t"].as_str() {
            Some("batch") => incoming.extend(parse_frames(&msg)),
            Some("stale") => {
                let detail = "relay lost buffered frames during reconcile";
                return Err(Fault::new(FaultKind::Interrupted, detail));
            }
            Some("ping") => send(write, serde_json::json!({"t": "pong"})).await?,
            _ => {}
        }
    }
}

async fn next_msg(read: &mut ReadHalf) -> Result<serde_json::Value, Fault> {
    let next = tokio::time::timeout(Duration::from_secs(READ_TIMEOUT_SECS), read.next())
        .await
        .map_err(|_| silent())?;
    Ok(message(next)?.unwrap_or_default())
}

type Received = Option<Result<Message, tokio_tungstenite::tungstenite::Error>>;

/// 收到的一帧。不是文本就没有内容；关闭和断线在这里分出原因。
fn message(received: Received) -> Result<Option<serde_json::Value>, Fault> {
    let lost = |detail: String| Fault::new(FaultKind::Interrupted, detail);
    match received {
        None => Err(lost("relay closed connection".into())),
        Some(Err(err)) => Err(lost(format!("relay read: {err}"))),
        // 1011：中继读写不了自己的存储，见 `synap-relay` 的 `answer`。
        Some(Ok(Message::Close(Some(frame)))) if frame.code == CloseCode::Error => Err(Fault::new(
            FaultKind::RelayStorage,
            "the relay cannot use its storage",
        )),
        Some(Ok(Message::Close(_))) => Err(lost("relay closed connection".into())),
        Some(Ok(Message::Text(text))) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| bad(format!("bad frame: {err}"))),
        Some(Ok(_)) => Ok(None),
    }
}

fn silent() -> Fault {
    let detail = format!("relay read timed out after {READ_TIMEOUT_SECS}s");
    Fault::new(FaultKind::Interrupted, detail)
}

fn bad(detail: impl std::fmt::Display) -> Fault {
    Fault::new(FaultKind::Protocol, detail)
}

async fn send(write: &mut WriteHalf, value: serde_json::Value) -> Result<(), Fault> {
    let lost = |detail: String| Fault::new(FaultKind::Interrupted, detail);
    let text = value.to_string();
    tokio::time::timeout(
        Duration::from_secs(WRITE_TIMEOUT_SECS),
        write.send(Message::Text(text.into())),
    )
    .await
    .map_err(|_| lost(format!("relay write timed out after {WRITE_TIMEOUT_SECS}s")))?
    .map_err(|err| lost(format!("relay write: {err}")))
}

async fn connect(cfg: &SyncConfig) -> Result<WsStream, Fault> {
    ensure_crypto_provider();
    let address = |detail: String| Fault::new(FaultKind::Address, detail);
    cfg.validate().map_err(address)?;
    let uri: Uri = cfg
        .relay_url
        .parse()
        .map_err(|_| address("relay url is not a valid URL".into()))?;
    let host = uri
        .authority()
        .map(|authority| authority.as_str().to_owned())
        .ok_or_else(|| address("relay url needs a host".into()))?;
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
        builder = builder.header("x-api-key", key.as_str());
    }
    let request = builder
        .body(())
        .map_err(|_| address("relay url cannot form a valid request".into()))?;
    let limit = Duration::from_secs(CONNECT_TIMEOUT_SECS);
    match tokio::time::timeout(limit, tokio_tungstenite::connect_async(request)).await {
        Err(_) => Err(Fault::new(
            FaultKind::Unreachable,
            format!("relay connect timed out after {CONNECT_TIMEOUT_SECS}s"),
        )),
        Ok(connected) => Ok(connected.map_err(Fault::connect)?.0),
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

async fn root_of(library: &Arc<EngineLibrary>) -> Result<Option<NodeHash>, Fault> {
    blocking(library, |lib| lib.sync_root()).await
}

/// 整批自证后一次入库。被拒说明中继里的内容不是这份资料库的。
async fn ingest_frames(
    library: &Arc<EngineLibrary>,
    frames: Vec<(SyncId, Vec<u8>)>,
) -> Result<usize, Fault> {
    if frames.is_empty() {
        return Ok(0);
    }
    ask(library, FaultKind::Foreign, move |lib| {
        lib.ingest_frames(&frames)
    })
    .await
}

async fn blocking<F, T>(library: &Arc<EngineLibrary>, run: F) -> Result<T, Fault>
where
    F: FnOnce(&EngineLibrary) -> Result<T, synap_surface::LibraryError> + Send + 'static,
    T: Send + 'static,
{
    ask(library, FaultKind::Protocol, run).await
}

/// 库线程是阻塞的（`std::mpsc`），包进 `spawn_blocking` 再用。
async fn ask<F, T>(library: &Arc<EngineLibrary>, rejected: FaultKind, run: F) -> Result<T, Fault>
where
    F: FnOnce(&EngineLibrary) -> Result<T, synap_surface::LibraryError> + Send + 'static,
    T: Send + 'static,
{
    let library = library.clone();
    tokio::task::spawn_blocking(move || run(&library))
        .await
        .map_err(|err| Fault::new(FaultKind::Storage, format!("sync task stopped: {err}")))?
        .map_err(|err| Fault::refused(&err, rejected))
}

/// 失败之后歇多久。内容不属于这份库时重试一次就要重新拉完整个中继，
/// 而且不会自己变好，直接歇最久；换了配置或 `nudge` 会马上再试。
fn rest_secs(kind: FaultKind, failures: u32) -> u64 {
    match kind {
        FaultKind::Foreign => FOREIGN_REST_SECS,
        _ => 2u64.saturating_pow(failures).min(MAX_BACKOFF_SECS),
    }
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

fn hex_decode32(text: &str) -> Result<[u8; 32], Fault> {
    if text.len() != 64 {
        return Err(bad(format!("bad id length: {}", text.len())));
    }
    let mut raw = [0u8; 32];
    for (index, pair) in text.as_bytes().chunks(2).enumerate() {
        raw[index] = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Ok(raw)
}

fn nibble(byte: u8) -> Result<u8, Fault> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(bad(format!("bad hex: {byte}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn backoff_caps_at_thirty() {
        let rest = |failures| rest_secs(FaultKind::Unreachable, failures);
        assert_eq!([rest(0), rest(3), rest(5), rest(100)], [1, 8, 30, 30]);
        assert_eq!(rest_secs(FaultKind::Foreign, 0), FOREIGN_REST_SECS);
    }

    #[test]
    fn bad_frames_are_skipped_not_fatal() {
        let good = serde_json::json!({"id": hex_encode(sync_id(4).as_bytes()), "frame": "YQ=="});
        let batch = serde_json::json!({"frames": [{"id": "nope", "frame": "!!!"}, good]});
        assert_eq!(parse_frames(&batch), [(sync_id(4), b"a".to_vec())]);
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
    fn status_serializes_flat_and_names_the_trouble() {
        let mut status = RelayStatus::connecting();
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({"state": "connecting", "durable": null, "aligned": null})
        );
        status.durable = Some(false);
        status.aligned = Some(Aligned {
            at: 5,
            behind: Some(2),
            root: Some(NodeHash::from_bytes([7; 32])),
        });
        status.state = SyncState::Retrying {
            trouble: Fault::new(FaultKind::Interrupted, "relay closed connection"),
            retry_at: 9,
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({
                "state": "retrying",
                "trouble": "interrupted",
                "retry_at": 9,
                "durable": false,
                "aligned": {"at": 5, "behind": 2},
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
            align(
                &receiver.library,
                &mut write,
                &mut read,
                &Board(watch::channel(RelayStatus::connecting()).0),
            ),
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
        let (status_tx, _status_rx) = watch::channel(RelayStatus::connecting());
        let handle = tokio::spawn(run_sync(
            session.library.clone(),
            config,
            stop_rx,
            Arc::default(),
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
        let (status_tx, mut status_rx) = watch::channel(RelayStatus::connecting());
        let handle = tokio::spawn(run_sync(
            receiver.library.clone(),
            config,
            stop_rx,
            Arc::default(),
            status_tx,
        ));
        let trouble = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                status_rx.changed().await.expect("status channel");
                let state = status_rx.borrow_and_update().state.clone();
                if let SyncState::Retrying { trouble, .. } = state {
                    break trouble;
                }
            }
        })
        .await
        .expect("foreign relay fails the round");
        assert_eq!(trouble.kind, FaultKind::Foreign);
        let message = trouble.to_string();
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
        assert!(matches!(
            status_rx.borrow().state,
            SyncState::Retrying { .. }
        ));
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
        let (status_tx, status_rx) = watch::channel(RelayStatus::connecting());
        let handle = tokio::spawn(run_sync(
            session.library.clone(),
            config(format!("ws://{addr}/v1/sync/ws")),
            stop_rx,
            Arc::default(),
            status_tx,
        ));
        // 给它一点时间真正进入握手，再从外面关掉。
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = stop_tx.send(());
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("stop must cancel the pending handshake")
            .expect("no panic");
        assert_eq!(status_rx.borrow().state, SyncState::Connecting);
        idle.abort();
    }
}
