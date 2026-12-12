//! `WS /v1/watch`：同一连接上的多订阅推送。只做 JSON/WS 翻译，
//! 查询语义与 `POST /v1/read` 共用 `Library::read_group`，不另写第二套监听。
//!
//! 协议（每条文本消息一个 JSON 对象）：
//! - 客户端 → 服务端：`{"type":"subscribe","id":"…","queries":{…}}`，
//!   `{"type":"unsubscribe","id":"…"}`。换窗用新 ID 订阅，不原地改旧查询。
//! - 服务端 → 客户端：`{"type":"snapshot","id":"…","snapshot":"…","results":{…}}`，
//!   `{"type":"error","id":"…","error":{"code","message","retryable","committed"}}`。
//!
//! # 订阅契约（与 `bridge_watch_start` 同一份语义）
//!
//! - **首帧**：`subscribe` 成功后第一条帧恒为整窗 `snapshot`，与后续帧同形；
//!   首帧读失败只回一帧 `error`，该 id 不成立、之后不会再收到任何帧。
//! - **去重**：只在整组 `results` 变化时推送整组新结果；根变了而窗口结果
//!   没变（无关写入、改到窗口外的行）不发帧。`snapshot` 修订号不参与比较。
//! - **错误**：`error.retryable == true`（瞬时 `internal`）只报本帧，订阅保留，
//!   下一次根变化重新计算；其余错误（`stale_cursor`、`query_too_large`、
//!   `invalid_query` 等）终止该订阅，帧后不再有该 id 的消息。
//! - **取消**：`unsubscribe` 无回执、可重复；取消后该 id 的推送立即停止，
//!   同一连接上的其它订阅不受影响。
//! - **重连**：传输层从不自动重连或补发。连接断开即该连接全部订阅结束；
//!   重连是消费者（`RangeStore` / 会话层）的职责：新建连接、用新 id 重新
//!   `subscribe`，把首帧当作新窗口的权威快照。
//! - **关闭**：连接关闭时服务端丢弃该连接的全部订阅与存储，不向其它连接
//!   广播“已关闭”，也不需要客户端确认。

use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Extension, State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde_json::{json, Value};
use synap_surface::NodeState;

/// 每连接最多订阅数；超限的订阅直接报 `query_too_large`，不建存储。
pub const MAX_SUBS_PER_CONN: usize = 32;
/// 单条 WS 消息的字节上限（64 KiB）；整组超限直接报错，不返回半份结果。
pub const MAX_WS_MESSAGE_BYTES: usize = 64 * 1024;

/// `Extension` 里传递的主根唤醒。`None` 表示该路由没接库线程的广播
/// （单测里的空节点）；订阅仍可建，首帧照常读，只是没有推送。
#[derive(Clone, Debug)]
pub struct WatchHolder(pub Option<tokio::sync::watch::Receiver<Option<String>>>);

/// 一条连接的订阅表：查询 + 最后一次发出的整组结果（去重依据）。
struct Subs(HashMap<String, (Value, Value)>);

impl Subs {
    fn new() -> Self {
        Self(HashMap::new())
    }

    fn get(&self, id: &str) -> Option<&(Value, Value)> {
        self.0.get(id)
    }

    /// 首帧成功后登记；重复 id 由调用方先行拒绝。
    fn insert(&mut self, id: String, entry: (Value, Value)) {
        if self.0.insert(id, entry).is_none() {
            account_subs(1);
        }
    }

    fn remove(&mut self, id: &str) -> bool {
        let removed = self.0.remove(id).is_some();
        if removed {
            account_subs(-1);
        }
        removed
    }

    fn contains(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn keys(&self) -> Vec<String> {
        self.0.keys().cloned().collect()
    }
}

/// 连接关闭时整表丢弃；显式清空让测试能观察“订阅归零”。
impl Drop for Subs {
    fn drop(&mut self) {
        account_subs(-(self.0.len() as isize));
    }
}

/// 会话与订阅的实时计数。只有测试读它们；生产构建里这两个函数被内联成空。
#[cfg(test)]
mod counts {
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub static SESSIONS: AtomicUsize = AtomicUsize::new(0);
    pub static SUBS: AtomicUsize = AtomicUsize::new(0);

    pub fn add_sessions(delta: isize) {
        if delta >= 0 {
            SESSIONS.fetch_add(delta as usize, Ordering::SeqCst);
        } else {
            SESSIONS.fetch_sub((-delta) as usize, Ordering::SeqCst);
        }
    }

    pub fn add_subs(delta: isize) {
        if delta >= 0 {
            SUBS.fetch_add(delta as usize, Ordering::SeqCst);
        } else {
            SUBS.fetch_sub((-delta) as usize, Ordering::SeqCst);
        }
    }

    pub fn live() -> (usize, usize) {
        (SESSIONS.load(Ordering::SeqCst), SUBS.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
fn account_subs(delta: isize) {
    counts::add_subs(delta);
}

#[cfg(not(test))]
#[inline]
fn account_subs(_delta: isize) {}

#[cfg(test)]
fn account_session(delta: isize) {
    counts::add_sessions(delta);
}

#[cfg(not(test))]
#[inline]
fn account_session(_delta: isize) {}

/// 连接级计数守卫：`watch_session` 结束（正常、出错或被丢弃）都归零。
struct SessionGuard;

impl SessionGuard {
    fn new() -> Self {
        account_session(1);
        Self
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        account_session(-1);
    }
}

pub fn code_of(status: u16) -> &'static str {
    synap_surface::error_code(status)
}

pub fn error_frame(id: &str, status: u16, message: String) -> Value {
    protocol_error_frame(Value::String(id.to_owned()), status, message)
}

/// 协议层错误与库错误同形：调用方永远能读到 `retryable/committed`，
/// 不必为“这帧是谁产生的”分叉。协议错误都是终止性的。
fn protocol_error_frame(id: Value, status: u16, message: impl Into<String>) -> Value {
    json!({
        "type": "error",
        "id": id,
        "error": {
            "code": code_of(status),
            "message": message.into(),
            "retryable": false,
            "committed": false,
        },
    })
}

/// 浏览器直连时检查 `Origin`：同源、或回环开发源（`flutter run -d web-server`
/// 这类跨端口联调）放行；其它跨站 Origin 拒绝。非浏览器客户端（无 Origin）
/// 不拦。本节点默认只听回环，不因此开放公网。
fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let origin = origin.to_lowercase();
    // 只拆出 authority 做精确比较，不做子串匹配：
    // `http://localhost.evil.com` 的 host 不是 `localhost`，不能放行。
    let Some(authority) = origin.split("://").nth(1) else {
        return false;
    };
    let authority = authority.trim_end_matches('/');
    // host 可能是 `name:port` 或 `[v6]:port`，端口不参与回环判断。
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']')
            .next()
            .map(|h| format!("[{h}]"))
            .unwrap_or_default()
    } else {
        authority
            .rsplit_once(':')
            .map(|(h, _)| h.to_owned())
            .unwrap_or_else(|| authority.to_owned())
    };
    if host == "localhost" || host == "127.0.0.1" || host == "[::1]" {
        return true;
    }
    // 同源：Origin 的 authority 与 Host 一致。
    let host_header = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_lowercase();
    authority == host_header
}

pub async fn ws_handler(
    State(state): State<Arc<NodeState>>,
    Extension(holder): Extension<WatchHolder>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> impl IntoResponse {
    if !origin_allowed(&headers) {
        return (
            StatusCode::FORBIDDEN,
            "cross-origin websocket is not allowed".to_owned(),
        )
            .into_response();
    }
    let node = state.clone();
    let watch = holder.0.clone();
    upgrade.on_upgrade(move |socket| watch_session(node, watch, socket))
}

async fn watch_session(
    node: Arc<NodeState>,
    watch: Option<tokio::sync::watch::Receiver<Option<String>>>,
    mut socket: WebSocket,
) {
    let _session = SessionGuard::new();
    let mut subs = Subs::new();
    let mut watch_rx = watch;
    // 先注册唤醒再读首帧：`watch` 发端在库线程提交后才广播，
    // 首帧读的是订阅时刻的最新根，中间的提交会落在 `changed()` 里重算，
    // 比较整组结果决定发不发——不漏状态，也不用轮询查根。
    loop {
        tokio::select! {
            biased;
            msg = socket.recv() => {
                let Some(msg) = msg else { break };
                let msg = match msg {
                    Ok(Message::Text(text)) => text,
                    Ok(Message::Close(_)) => break,
                    Ok(_) => continue,
                    Err(_) => break,
                };
                if msg.len() > MAX_WS_MESSAGE_BYTES {
                    // 不知道 id，无法按订阅报错；整连接发一个通用错误后继续。
                    let frame = protocol_error_frame(
                        Value::Null,
                        413,
                        "message exceeds 64 KiB",
                    );
                    if send_json(&mut socket, &frame).await.is_err() {
                        break;
                    }
                    continue;
                }
                if !handle_client_msg(&node, &mut socket, &mut subs, &msg).await {
                    break;
                }
            }
            changed = async {
                match watch_rx.as_mut() {
                    Some(rx) => rx.changed().await.map(|_| true),
                    None => {
                        std::future::pending::<Result<bool, tokio::sync::watch::error::RecvError>>().await
                    }
                }
            } => {
                let Ok(true) = changed else { break };
                if !push_updates(&node, &mut socket, &mut subs).await {
                    break;
                }
            }
        }
    }
}

/// 处理一条客户端消息。返回 `false` 表示连接已断，该关了。
async fn handle_client_msg(
    node: &Arc<NodeState>,
    socket: &mut WebSocket,
    subs: &mut Subs,
    raw: &str,
) -> bool {
    let msg: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            let frame = protocol_error_frame(Value::Null, 400, format!("not JSON: {err}"));
            return send_json(socket, &frame).await.is_ok();
        }
    };
    let kind = msg.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "subscribe" => {
            let id = msg
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if id.is_empty() || id.len() > 128 {
                let frame = protocol_error_frame(
                    msg.get("id").cloned().unwrap_or(Value::Null),
                    400,
                    "subscribe needs id 1..128",
                );
                return send_json(socket, &frame).await.is_ok();
            }
            if subs.contains(&id) {
                let frame = error_frame(&id, 400, "subscription id is already in use".to_owned());
                return send_json(socket, &frame).await.is_ok();
            }
            if subs.len() >= MAX_SUBS_PER_CONN {
                let frame = error_frame(
                    &id,
                    413,
                    "too many subscriptions on this connection".to_owned(),
                );
                return send_json(socket, &frame).await.is_ok();
            }
            let queries = msg.get("queries").cloned().unwrap_or(Value::Null);
            if !queries.is_object() {
                let frame = error_frame(&id, 400, "subscribe needs a queries object".to_owned());
                return send_json(socket, &frame).await.is_ok();
            }
            let Some(library) = node.library.as_ref() else {
                let frame = error_frame(&id, 503, "library is not open".to_owned());
                return send_json(socket, &frame).await.is_ok();
            };
            match library.read_group(queries.clone()) {
                Ok(out) => {
                    let results = out.get("results").cloned().unwrap_or(Value::Null);
                    let snapshot = out.get("snapshot").cloned().unwrap_or(Value::Null);
                    let frame = json!({
                        "type": "snapshot",
                        "id": id,
                        "snapshot": snapshot,
                        "results": results,
                    });
                    if send_json(socket, &frame).await.is_err() {
                        return false;
                    }
                    subs.insert(id, (queries, results));
                    true
                }
                Err(err) => {
                    // The library knows the reason; keep its code and flags
                    // instead of deriving one from the status again.
                    let frame = json!({
                        "type": "error",
                        "id": id,
                        "error": err.to_json()["error"].clone(),
                    });
                    send_json(socket, &frame).await.is_ok()
                }
            }
        }
        "unsubscribe" => {
            if let Some(id) = msg.get("id").and_then(Value::as_str) {
                subs.remove(id);
            }
            // 取消不需回执，前端按 ID 丢掉迟到帧。
            true
        }
        _ => {
            let frame = protocol_error_frame(
                msg.get("id").cloned().unwrap_or(Value::Null),
                400,
                "type must be subscribe/unsubscribe",
            );
            send_json(socket, &frame).await.is_ok()
        }
    }
}

/// 订阅级错误是否终止该订阅：生产者把“稍后重试可能成功”的失败标成
/// `retryable`（瞬时 `internal`），其余（游标过期、预算超限、参数错误）都
/// 是终止性的。两个宿主共用这一条判定。
fn ends_subscription(err: &synap_surface::LibraryError) -> bool {
    !err.retryable
}

/// 根变化后重算全部订阅：整组 `results` 有变化才发整组，无变化不发
/// （`snapshot` 修订号不参与比较，避免无关写入唤醒窗口）；慢连接只看到
/// 合并后的最新结果，不排无界队列。
/// 返回 `false` 表示发送失败，连接该关了。
async fn push_updates(node: &Arc<NodeState>, socket: &mut WebSocket, subs: &mut Subs) -> bool {
    let Some(library) = node.library.as_ref() else {
        return true;
    };
    let mut dead: Vec<String> = Vec::new();
    // 先快照 id 列表：重算与发送之间不借 `subs` 的可变借用。
    let ids = subs.keys();
    for id in ids {
        let Some((queries, last)) = subs.get(&id).cloned() else {
            continue;
        };
        match library.read_group(queries.clone()) {
            Ok(out) => {
                let results = out.get("results").cloned().unwrap_or(Value::Null);
                if results == last {
                    continue;
                }
                let snapshot = out.get("snapshot").cloned().unwrap_or(Value::Null);
                let frame = json!({
                    "type": "snapshot",
                    "id": id,
                    "snapshot": snapshot,
                    "results": results.clone(),
                });
                if send_json(socket, &frame).await.is_err() {
                    return false;
                }
                subs.insert(id.clone(), (queries, results));
            }
            Err(err) => {
                // The producer decides whether retrying can help: a transient
                // `internal` keeps the subscription (old rows stay, retry on the
                // next root change); every domain error ends this subscription.
                let frame = json!({
                    "type": "error",
                    "id": id,
                    "error": err.to_json()["error"].clone(),
                });
                if send_json(socket, &frame).await.is_err() {
                    return false;
                }
                if ends_subscription(&err) {
                    dead.push(id);
                }
            }
        }
    }
    for id in dead {
        subs.remove(&id);
    }
    true
}

async fn send_json(socket: &mut WebSocket, frame: &Value) -> Result<(), String> {
    let text = serde_json::to_string(frame).map_err(|e| e.to_string())?;
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use synap_engine::MainWatcher;
    use synap_surface::Library;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{
        connect_async, tungstenite::Message as WsMessage, MaybeTlsStream, WebSocketStream,
    };

    const PLUGIN: &str = r#"
plugin "test.watch" { api = 1 }
trait "test.watch/Note@1" {
  read = { text = "text" },
  write = { retitle = { args = { text = "text" } } },
}
schema "test.watch/note" { fields = { text = "text" } }
impl "test.watch/Note@1" {
  schema = "test.watch/note@1",
  extract = function(r) return { text = r.text } end,
  retitle = function(r, a) r.text = a.text; return r end,
}
projection "test.watch/notes" {
  from = "test.watch/Note@1",
  map = function(t) return { t.Note.text }, { id = t.id, text = t.Note.text } end,
  index = true,
}
"#;

    const UNRELATED: &str = r#"
plugin "test.other" { api = 1 }
schema "test.other/thing" { fields = { text = "text" } }
"#;

    type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    fn notes_query() -> Value {
        json!({
            "notes": {
                "projection": "test.watch/notes",
                "direction": "forward",
                "window": { "kind": "page", "limit": 10 },
            }
        })
    }

    async fn recv_json(socket: &mut Socket) -> Value {
        let deadline = std::time::Duration::from_secs(10);
        loop {
            let message = tokio::time::timeout(deadline, socket.next())
                .await
                .expect("expected a watch frame")
                .expect("socket ended")
                .expect("socket error");
            if let WsMessage::Text(text) = message {
                return serde_json::from_str(&text).expect("frame is JSON");
            }
        }
    }

    /// 250ms 内没有任何文本帧：去重与取消后的“不发帧”是外部行为。
    async fn expect_no_frame(socket: &mut Socket) {
        match tokio::time::timeout(std::time::Duration::from_millis(250), socket.next()).await {
            Err(_) => {}
            Ok(Some(Ok(WsMessage::Text(text)))) => panic!("unexpected watch frame: {text}"),
            Ok(other) => panic!("unexpected socket event: {other:?}"),
        }
    }

    async fn send(socket: &mut Socket, frame: Value) {
        socket
            .send(WsMessage::Text(frame.to_string().into()))
            .await
            .expect("send request");
    }

    async fn subscribe(socket: &mut Socket, id: &str) {
        send(
            socket,
            json!({"type": "subscribe", "id": id, "queries": notes_query()}),
        )
        .await;
    }

    fn rows(frame: &Value) -> usize {
        frame["results"]["notes"]["rows"]
            .as_array()
            .unwrap_or_else(|| panic!("no rows in {frame}"))
            .len()
    }

    /// T17：HTTP 宿主的 watch 脚本，与 bridge 的同名测试逐步对应。
    /// 首帧 → 无关写入不发帧 → 相关写入发一帧 → 重复取消 → 重连 → 关闭后计数归零。
    #[tokio::test]
    async fn watch_first_frame_dedupe_cancel_and_close_match_bridge() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("synap-http-watch-{stamp}"));
        let _ = std::fs::remove_dir_all(&dir);
        let session = synap_engine::open_session(&dir, "watch").expect("open session");
        let library = &session.library;
        library.plugin(PLUGIN, true, None).unwrap();
        library.plugin(UNRELATED, true, None).unwrap();
        library
            .create_entity("test.watch/note@1", json!({"text": "first"}))
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let router = crate::build_app_router_with_watch(
            Arc::new(
                NodeState::new("watch".into(), dir.display().to_string())
                    .with_library(library.clone()),
            ),
            Some(library.subscribe_main()),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("serve");
        });

        let url = format!("ws://{addr}/v1/watch");
        let (mut socket, _) = connect_async(&url).await.expect("connect ws");

        subscribe(&mut socket, "a").await;
        let first = recv_json(&mut socket).await;
        assert_eq!(first["type"], "snapshot", "{first}");
        assert_eq!(first["id"], "a");
        assert_eq!(rows(&first), 1, "{first}");

        // 无关写入：根变了，窗口结果没变，不发帧。
        library
            .create_entity("test.other/thing@1", json!({"text": "elsewhere"}))
            .unwrap();
        expect_no_frame(&mut socket).await;

        // 相关写入：只发一帧整组新结果。
        library
            .create_entity("test.watch/note@1", json!({"text": "second"}))
            .unwrap();
        let updated = recv_json(&mut socket).await;
        assert_eq!(updated["type"], "snapshot", "{updated}");
        assert_eq!(rows(&updated), 2, "{updated}");
        expect_no_frame(&mut socket).await;

        // 同一连接上的第二个订阅不受第一个取消影响；重复取消无回执。
        subscribe(&mut socket, "b").await;
        let other = recv_json(&mut socket).await;
        assert_eq!(other["id"], "b", "{other}");
        assert_eq!(rows(&other), 2, "{other}");
        send(&mut socket, json!({"type": "unsubscribe", "id": "a"})).await;
        send(&mut socket, json!({"type": "unsubscribe", "id": "a"})).await;
        // 取消没有回执：用一条同连接的协议错误当屏障，确认两条 unsubscribe
        // 已按序处理后，再触发写入。
        send(&mut socket, json!({"type": "noop"})).await;
        let barrier = recv_json(&mut socket).await;
        assert_eq!(barrier["type"], "error", "{barrier}");
        library
            .create_entity("test.watch/note@1", json!({"text": "third"}))
            .unwrap();
        let listener_frame = recv_json(&mut socket).await;
        assert_eq!(listener_frame["id"], "b", "{listener_frame}");
        assert_eq!(rows(&listener_frame), 3, "{listener_frame}");
        expect_no_frame(&mut socket).await;
        assert_eq!(
            counts::live().1,
            1,
            "cancel removed exactly the first subscription"
        );

        // 重连 = 新连接 + 新 id；首帧就是新窗口的权威快照。
        socket.close(None).await.expect("close");
        drop(socket);
        let (mut again, _) = connect_async(&url).await.expect("reconnect ws");
        subscribe(&mut again, "c").await;
        let reconnected = recv_json(&mut again).await;
        assert_eq!(reconnected["id"], "c", "{reconnected}");
        assert_eq!(rows(&reconnected), 3, "{reconnected}");
        again.close(None).await.expect("close again");
        drop(again);

        // 关闭所有连接后，服务端的连接与订阅计数归零，之后不再有事件。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if counts::live() == (0, 0) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "watch resources did not drain: {:?}",
                counts::live()
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        library
            .create_entity("test.watch/note@1", json!({"text": "after-close"}))
            .unwrap();
        assert_eq!(counts::live(), (0, 0));

        // 新连接仍能读到关闭后的最终状态（服务端没有被旧连接拖住）。
        let (mut final_socket, _) = connect_async(&url).await.expect("final ws");
        subscribe(&mut final_socket, "d").await;
        let final_frame = recv_json(&mut final_socket).await;
        assert_eq!(rows(&final_frame), 4, "{final_frame}");
        final_socket.close(None).await.expect("close final");

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_retryable_failures_keep_a_subscription() {
        use synap_surface::{ErrorCode, LibraryError};
        assert!(!ends_subscription(&LibraryError::internal("transient")));
        assert!(ends_subscription(&LibraryError::stale_cursor("old cursor")));
        assert!(ends_subscription(&LibraryError::coded(
            413,
            ErrorCode::QueryTooLarge,
            "budget"
        )));
        assert!(ends_subscription(&LibraryError::invalid("bad query")));
    }
}
