//! HTTP + WebSocket 服务：运维端点、同步 REST、双向对账 WS、邮箱信令。
//!
//! 同步批量建议客户端按 ≤200 帧分片（默认 2MB body 上限），丢了下次补上。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, State,
    },
    http::{HeaderMap, Request, StatusCode},
    middleware::{self, Next},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde::Serialize;

use crate::auth::{self, RelayAuth};
use crate::mailbox::MailboxStore;
use crate::proto::*;
use crate::store::{self, RelayBackend, RelayStore};

#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    server_name: String,
    started_at_ms: u64,
    auth: RelayAuth,
    relay: tokio::sync::RwLock<RelayBackend>,
    mailbox: tokio::sync::Mutex<MailboxStore>,
    live: LiveHub,
}

/// 实时扇出：进程内广播，容量环形覆盖。
///
/// P2P 为主、relay 只做兜底时订阅者通常只有 0–1 个对端，
/// 不做房间/话题。`put`/`Batch` 入库后往这里 `send`，已 `Subscribe`
/// 的 WS 连接收到后以 unsolicited `Batch` 转发。溢出（Lagged）时
/// 给订阅端发 `Stale`，让它发 `Hello` 重新对账补齐——幂等兜底。
/// 多实例部署需换成 Redis Pub/Sub；单进程内这个足够。
#[derive(Debug, Clone)]
struct LiveHub {
    tx: tokio::sync::broadcast::Sender<Vec<FrameJson>>,
    live_n: Arc<AtomicUsize>,
}

/// 推送环形缓冲：突发 >256 批未消费就溢出走 Stale→Hello 补齐。
const LIVE_BUFFER: usize = 256;

impl LiveHub {
    fn new() -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(LIVE_BUFFER);
        Self {
            tx,
            live_n: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn publish(&self, frames: Vec<FrameJson>) {
        if !frames.is_empty() {
            let _ = self.tx.send(frames);
        }
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Vec<FrameJson>> {
        self.tx.subscribe()
    }

    fn mark_live(&self) {
        self.live_n.fetch_add(1, Ordering::Relaxed);
    }

    fn unmark_live(&self) {
        self.live_n.fetch_sub(1, Ordering::Relaxed);
    }

    fn live_count(&self) -> usize {
        self.live_n.load(Ordering::Relaxed)
    }
}

impl AppState {
    pub fn new(server_name: String, auth: RelayAuth, backend: RelayBackend) -> Self {
        Self {
            inner: Arc::new(Inner {
                server_name,
                started_at_ms: now_ms(),
                auth,
                relay: tokio::sync::RwLock::new(backend),
                mailbox: tokio::sync::Mutex::new(MailboxStore::new()),
                live: LiveHub::new(),
            }),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug)]
struct AppError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl AppError {
    fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code,
            message: message.into(),
        }
    }
    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: message.into(),
        }
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: message.into(),
        }
    }
    fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "backend_unavailable",
            message: message.into(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> axum::response::Response {
        #[derive(Serialize)]
        struct Body<'a> {
            code: &'a str,
            error: String,
        }
        (
            self.status,
            Json(Body {
                code: self.code,
                error: self.message,
            }),
        )
            .into_response()
    }
}

fn auth_err(e: auth::AuthError) -> AppError {
    match &e {
        auth::AuthError::Missing(_) | auth::AuthError::Invalid(_, _) => {
            AppError::bad_request(e.code(), e.to_string())
        }
        auth::AuthError::Unauthorized(_) => AppError::unauthorized(e.to_string()),
    }
}

fn require_api_key(state: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
    auth::check_api_key(&state.inner.auth, headers).map_err(auth_err)
}

async fn api_key_mw(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Request<axum::body::Body>,
    next: Next,
) -> Result<impl IntoResponse, AppError> {
    require_api_key(&state, &headers)?;
    Ok(next.run(request).await)
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/status", get(status))
        .route("/v1/sync/digest", get(sync_digest))
        .route("/v1/sync/diff", post(sync_diff))
        .route("/v1/sync/offer", post(sync_offer))
        .route("/v1/sync/ids", post(sync_ids))
        .route("/v1/sync/put", post(sync_put))
        .route("/v1/sync/fetch", post(sync_fetch))
        .route("/v1/sync/ws", get(sync_ws))
        .route(
            "/v1/mailboxes/{mailbox}",
            post(post_mailbox).get(get_mailbox),
        )
        .route("/v1/mailboxes/{mailbox}/acks", post(post_ack))
        .layer(middleware::from_fn_with_state(state.clone(), api_key_mw))
        .with_state(state)
}

// ---- 运维 ----

#[derive(Serialize)]
struct ServiceInfo {
    service: &'static str,
    server_name: String,
    mode: &'static str,
}

async fn root(State(state): State<AppState>) -> Json<ServiceInfo> {
    Json(ServiceInfo {
        service: "synap-relay",
        server_name: state.inner.server_name.clone(),
        mode: "blind",
    })
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    server_name: String,
    backend: String,
    uptime_ms: u64,
}

async fn healthz(State(state): State<AppState>) -> Json<Health> {
    let relay = state.inner.relay.read().await;
    Json(Health {
        status: "ok",
        server_name: state.inner.server_name.clone(),
        backend: relay.backend_name().to_string(),
        uptime_ms: now_ms().saturating_sub(state.inner.started_at_ms),
    })
}

#[derive(Serialize)]
struct Ready {
    ready: bool,
    backend: String,
}

async fn readyz(State(state): State<AppState>) -> Result<Json<Ready>, AppError> {
    let relay = state.inner.relay.read().await;
    relay.health().await.map_err(AppError::unavailable)?;
    Ok(Json(Ready {
        ready: true,
        backend: relay.backend_name().to_string(),
    }))
}

#[derive(Serialize)]
struct StatusResponse {
    service: &'static str,
    server_name: String,
    backend: String,
    frames: usize,
    bytes: u64,
    mailboxes: usize,
    buffered_slots: usize,
    total_post: u64,
    total_ack: u64,
    live_subscribers: usize,
    uptime_ms: u64,
}

async fn status(State(state): State<AppState>) -> Json<StatusResponse> {
    let relay = state.inner.relay.read().await;
    let mailbox = state.inner.mailbox.lock().await;
    Json(StatusResponse {
        service: "synap-relay",
        server_name: state.inner.server_name.clone(),
        backend: relay.backend_name().to_string(),
        frames: relay.frame_count().await,
        bytes: relay.total_bytes().await,
        mailboxes: mailbox.mailbox_count(),
        buffered_slots: mailbox.buffered_slots(),
        total_post: mailbox.total_post,
        total_ack: mailbox.total_ack,
        live_subscribers: state.inner.live.live_count(),
        uptime_ms: now_ms().saturating_sub(state.inner.started_at_ms),
    })
}

// ---- 同步 REST ----

async fn sync_digest(State(state): State<AppState>) -> Json<DigestResponse> {
    let relay = state.inner.relay.read().await;
    let d = store::local_digest(&*relay).await;
    Json(DigestResponse::from(&d))
}

async fn sync_diff(
    State(state): State<AppState>,
    Json(body): Json<DigestBody>,
) -> Result<Json<DiffResponse>, AppError> {
    let remote = body
        .to_digest()
        .map_err(|e| AppError::bad_request("bad_digest", e))?;
    let relay = state.inner.relay.read().await;
    let buckets = relay.sync_ids().await.digest().diff_buckets(&remote);
    Ok(Json(DiffResponse { buckets }))
}

async fn sync_offer(
    State(state): State<AppState>,
    Json(body): Json<OfferBody>,
) -> Result<Json<WantResponse>, AppError> {
    let mut offered = Vec::with_capacity(body.ids.len());
    for s in &body.ids {
        offered.push(id_from_hex(s).map_err(|e| AppError::bad_request("bad_id", e))?);
    }
    let relay = state.inner.relay.read().await;
    let want = store::missing_from_offer(&*relay, &offered).await;
    Ok(Json(WantResponse {
        want: want.iter().map(id_to_hex).collect(),
    }))
}

async fn sync_ids(State(state): State<AppState>, Json(body): Json<IdsBody>) -> Json<IdsResponse> {
    let relay = state.inner.relay.read().await;
    let ids = store::ids_in_buckets(&*relay, &body.buckets).await;
    Json(IdsResponse {
        ids: ids.iter().map(id_to_hex).collect(),
    })
}

async fn sync_put(
    State(state): State<AppState>,
    Json(body): Json<PutBody>,
) -> Result<Json<PutResponse>, AppError> {
    let mut relay = state.inner.relay.write().await;
    let mut accepted = 0;
    for f in &body.frames {
        let (id, raw) = f
            .decode()
            .map_err(|e| AppError::bad_request("bad_frame", e))?;
        relay.put(id, raw).await;
        accepted += 1;
    }
    drop(relay);
    // 入库即扇出：已 Subscribe 的长连接以 unsolicited Batch 收到。
    state.inner.live.publish(body.frames.clone());
    Ok(Json(PutResponse { accepted }))
}

async fn sync_fetch(
    State(state): State<AppState>,
    Json(body): Json<FetchBody>,
) -> Result<Json<FetchResponse>, AppError> {
    let mut ids = Vec::with_capacity(body.ids.len());
    for s in &body.ids {
        ids.push(id_from_hex(s).map_err(|e| AppError::bad_request("bad_id", e))?);
    }
    let relay = state.inner.relay.read().await;
    let frames = relay
        .batch_get(&ids)
        .await
        .iter()
        .map(|(id, raw)| FrameJson::encode(id, raw))
        .collect();
    Ok(Json(FetchResponse { frames }))
}

// ---- 双向对账 WS：对称状态机 + 可选长连接实时推送 ----
//
// 一轮制对账（Hello→Diff→Offer→Want→Batch→Ack）语义不变；
// 发过 `Subscribe` 的连接升级为长连接：之后任何入库帧（REST put
// 或任一 WS 的 Batch）都以 unsolicited `Batch` 推送。`Done` 不挂断。
async fn sync_ws(State(state): State<AppState>, upgrade: WebSocketUpgrade) -> impl IntoResponse {
    upgrade.on_upgrade(move |socket| ws_loop(state, socket))
}

async fn ws_loop(state: AppState, mut socket: WebSocket) {
    let mut live_rx = state.inner.live.subscribe();
    let mut live = false;
    loop {
        tokio::select! {
            next = socket.recv() => {
                let text = match next {
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                let incoming: WsMsg = match serde_json::from_str(&text) {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                let reply: Option<WsMsg> = match incoming {
                    WsMsg::Hello {
                        count,
                        root,
                        buckets,
                    } => {
                        let remote = DigestBody {
                            count,
                            root,
                            buckets,
                        }
                        .to_digest();
                        match remote {
                            Ok(d) => {
                                let relay = state.inner.relay.read().await;
                                let buckets = relay.sync_ids().await.digest().diff_buckets(&d);
                                Some(WsMsg::Diff { buckets })
                            }
                            Err(_) => None,
                        }
                    }
                    WsMsg::Offer { ids } => {
                        let mut offered = Vec::with_capacity(ids.len());
                        let mut ok = true;
                        for s in &ids {
                            match id_from_hex(s) {
                                Ok(id) => offered.push(id),
                                Err(_) => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if !ok {
                            None
                        } else {
                            let relay = state.inner.relay.read().await;
                            let want = store::missing_from_offer(&*relay, &offered).await;
                            Some(WsMsg::Want {
                                want: want.iter().map(id_to_hex).collect(),
                            })
                        }
                    }
                    WsMsg::WantReq { ids } => {
                        let mut wanted = Vec::with_capacity(ids.len());
                        let mut ok = true;
                        for s in &ids {
                            match id_from_hex(s) {
                                Ok(id) => wanted.push(id),
                                Err(_) => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if !ok {
                            None
                        } else {
                            let relay = state.inner.relay.read().await;
                            let frames = relay
                                .batch_get(&wanted)
                                .await
                                .iter()
                                .map(|(id, raw)| FrameJson::encode(id, raw))
                                .collect();
                            Some(WsMsg::Batch { frames })
                        }
                    }
                    WsMsg::IdsReq { buckets } => {
                        let relay = state.inner.relay.read().await;
                        let ids = store::ids_in_buckets(&*relay, &buckets).await;
                        Some(WsMsg::Ids {
                            ids: ids.iter().map(id_to_hex).collect(),
                        })
                    }
                    WsMsg::Batch { frames } => {
                        let mut relay = state.inner.relay.write().await;
                        let mut accepted = 0;
                        let mut valid = Vec::new();
                        for f in &frames {
                            if let Ok((id, raw)) = f.decode() {
                                relay.put(id, raw).await;
                                accepted += 1;
                                valid.push(f.clone());
                            }
                        }
                        drop(relay);
                        // 入库即扇出（含回声：发送方自己若已订阅也会收到一份，去重即可）。
                        state.inner.live.publish(valid);
                        Some(WsMsg::Ack { accepted })
                    }
                    WsMsg::Subscribe {} => {
                        if !live {
                            live = true;
                            state.inner.live.mark_live();
                        }
                        Some(WsMsg::Subscribed {})
                    }
                    WsMsg::Ping {} => Some(WsMsg::Pong {}),
                    WsMsg::Want { .. }
                    | WsMsg::Diff { .. }
                    | WsMsg::Ack { .. }
                    | WsMsg::Done {}
                    | WsMsg::Subscribed {}
                    | WsMsg::Pong {}
                    | WsMsg::Stale {}
                    | WsMsg::Ids { .. } => None,
                };
                if let Some(reply) = reply {
                    let text = serde_json::to_string(&reply).unwrap_or_default();
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
            }
            frames = live_rx.recv() => {
                if !live {
                    continue;
                }
                let push = match frames {
                    Ok(frames) => WsMsg::Batch { frames },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => WsMsg::Stale {},
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let text = serde_json::to_string(&push).unwrap_or_default();
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        }
    }
    if live {
        state.inner.live.unmark_live();
    }
}

// ---- 邮箱信令（一次性消息，保留老语义） ----

async fn post_mailbox(
    State(state): State<AppState>,
    Path(mailbox): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, AppError> {
    let mailbox = auth::normalize_mailbox_key(&mailbox).map_err(auth_err)?;
    if body.is_empty() {
        return Err(AppError::bad_request(
            "empty_body",
            "envelope body required",
        ));
    }
    let path = format!("/v1/mailboxes/{mailbox}");
    auth::verify_mailbox_request(&mailbox, &headers, "POST", &path, auth::now_ms())
        .map_err(auth_err)?;
    let sender = headers
        .get(auth::MESSAGE_SENDER_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut m = state.inner.mailbox.lock().await;
    m.post(&mailbox, &sender, body.to_vec(), auth::now_ms());
    m.cleanup(auth::now_ms());
    Ok(Json(serde_json::json!({"stored": true})))
}

async fn get_mailbox(
    State(state): State<AppState>,
    Path(mailbox): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let mailbox = auth::normalize_mailbox_key(&mailbox).map_err(auth_err)?;
    let path = format!("/v1/mailboxes/{mailbox}");
    auth::verify_mailbox_request(&mailbox, &headers, "GET", &path, auth::now_ms())
        .map_err(auth_err)?;
    let mut m = state.inner.mailbox.lock().await;
    m.cleanup(auth::now_ms());
    match m.take(&mailbox, auth::now_ms()) {
        None => Ok((StatusCode::NO_CONTENT, HeaderMap::new(), Bytes::new()).into_response()),
        Some(leased) => {
            let mut h = HeaderMap::new();
            h.insert("x-synap-lease-id", leased.lease_id.parse().unwrap());
            h.insert(
                "x-synap-leased-until",
                leased.leased_until_ms.to_string().parse().unwrap(),
            );
            h.insert("x-synap-sender-ed25519", leased.sender.parse().unwrap());
            Ok((StatusCode::OK, h, Bytes::from(leased.body)).into_response())
        }
    }
}

#[derive(serde::Deserialize)]
struct AckBody {
    lease_id: String,
}

async fn post_ack(
    State(state): State<AppState>,
    Path(mailbox): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AckBody>,
) -> Result<impl IntoResponse, AppError> {
    let mailbox = auth::normalize_mailbox_key(&mailbox).map_err(auth_err)?;
    let path = format!("/v1/mailboxes/{mailbox}/acks");
    auth::verify_mailbox_request(&mailbox, &headers, "POST", &path, auth::now_ms())
        .map_err(auth_err)?;
    let mut m = state.inner.mailbox.lock().await;
    if m.ack(&mailbox, &body.lease_id, auth::now_ms()) {
        Ok(Json(serde_json::json!({"acked": true})))
    } else {
        Err(AppError::not_found("unknown lease"))
    }
}
