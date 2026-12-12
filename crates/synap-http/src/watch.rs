//! `WS /v1/watch`：同一连接上的多订阅推送。只做 JSON/WS 翻译，
//! 查询语义与 `POST /v1/read` 共用 `Library::read_group`，不另写第二套监听。
//!
//! 协议（每条文本消息一个 JSON 对象）：
//! - 客户端 → 服务端：`{"type":"subscribe","id":"…","queries":{…}}`，
//!   `{"type":"unsubscribe","id":"…"}`。换窗用新 ID 订阅，不原地改旧查询。
//! - 服务端 → 客户端：`{"type":"snapshot","id":"…","snapshot":"…","results":{…}}`，
//!   `{"type":"error","id":"…","error":{"code":"…","message":"…"}}`。
//!   首帧与后续帧格式完全一样；订阅错误只终止该订阅；取消不需回执。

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

pub fn code_of(status: u16) -> &'static str {
    synap_surface::error_code(status)
}

pub fn error_frame(id: &str, status: u16, message: String) -> Value {
    json!({
        "type": "error",
        "id": id,
        "error": { "code": code_of(status), "message": message },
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
    let mut subs: HashMap<String, (Value, Value)> = HashMap::new();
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
                    let frame = json!({
                        "type": "error",
                        "id": Value::Null,
                        "error": { "code": "query_too_large", "message": "message exceeds 64 KiB" },
                    });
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
    subs: &mut HashMap<String, (Value, Value)>,
    raw: &str,
) -> bool {
    let msg: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            let frame = json!({
                "type": "error",
                "id": Value::Null,
                "error": { "code": "invalid_query", "message": format!("not JSON: {err}") },
            });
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
                let frame = json!({
                    "type": "error",
                    "id": msg.get("id").cloned().unwrap_or(Value::Null),
                    "error": { "code": "invalid_query", "message": "subscribe needs id 1..128" },
                });
                return send_json(socket, &frame).await.is_ok();
            }
            if subs.contains_key(&id) {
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
            let frame = json!({
                "type": "error",
                "id": msg.get("id").cloned().unwrap_or(Value::Null),
                "error": { "code": "invalid_query", "message": "type must be subscribe/unsubscribe" },
            });
            send_json(socket, &frame).await.is_ok()
        }
    }
}

/// 根变化后重算全部订阅：整组结果（含定义与续页信息）有变化才发整组，
/// 无变化不发；慢连接只看到合并后的最新结果，不排无界队列。
/// 返回 `false` 表示发送失败，连接该关了。
async fn push_updates(
    node: &Arc<NodeState>,
    socket: &mut WebSocket,
    subs: &mut HashMap<String, (Value, Value)>,
) -> bool {
    let Some(library) = node.library.as_ref() else {
        return true;
    };
    let mut dead: Vec<String> = Vec::new();
    // 先快照 id 列表：重算与发送之间不借 `subs` 的可变借用。
    let ids: Vec<String> = subs.keys().cloned().collect();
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
                // 定义换了而用了旧键（`stale_cursor`）等：按终止该订阅处理。
                let frame = json!({
                    "type": "error",
                    "id": id,
                    "error": err.to_json()["error"].clone(),
                });
                if send_json(socket, &frame).await.is_err() {
                    return false;
                }
                dead.push(id);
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
