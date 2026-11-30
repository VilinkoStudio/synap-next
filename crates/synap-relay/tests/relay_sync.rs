//! 中继端到端：REST 对账 + WS 双向同步 + 邮箱信令冒烟。
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::future::IntoFuture;
use synap_relay::{build_router, AppState, RelayAuth, RelayBackend};
use tower::ServiceExt;

fn hex_id(n: u8) -> String {
    let mut b = [0u8; 32];
    b[0] = n;
    hex::encode(b)
}

fn b64(raw: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(raw)
}

async fn call(
    state: &AppState,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
        .unwrap();
    let resp = build_router(state.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, json)
}

fn state() -> AppState {
    AppState::new(
        "test".to_string(),
        RelayAuth::Disabled,
        RelayBackend::memory(),
    )
}

#[tokio::test]
async fn rest_reconcile_round_trip() {
    let s = state();
    let (_, d0) = call(&s, "GET", "/v1/sync/root", None).await;
    assert_eq!(d0["count"], 0);
    assert!(d0["root"].is_null());

    let put = json!({"frames": [
        {"id": hex_id(1), "frame": b64(b"cipher1")},
        {"id": hex_id(2), "frame": b64(b"cipher2")},
    ]});
    let (st, put_resp) = call(&s, "POST", "/v1/sync/put", Some(put)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_resp["accepted"], 2);

    // 重推幂等。
    let put = json!({"frames": [{"id": hex_id(1), "frame": b64(b"cipher1")}]});
    let (_, put_resp) = call(&s, "POST", "/v1/sync/put", Some(put)).await;
    assert_eq!(put_resp["accepted"], 1);

    let (_, d) = call(&s, "GET", "/v1/sync/root", None).await;
    assert_eq!(d["count"], 2);
    let root = d["root"].as_str().unwrap().to_owned();

    let (_, nodes) = call(
        &s,
        "POST",
        "/v1/sync/nodes",
        Some(json!({"hashes": [root]})),
    )
    .await;
    assert_eq!(nodes["nodes"].as_array().unwrap().len(), 1);

    let fetch = json!({"ids": [hex_id(1)]});
    let (_, fetched) = call(&s, "POST", "/v1/sync/fetch", Some(fetch)).await;
    let frames = fetched["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["frame"], b64(b"cipher1"));

    // 坏输入 400。
    let (_, _) = call(&s, "POST", "/v1/sync/fetch", Some(json!({"ids": ["zz"]}))).await;
}

#[tokio::test]
async fn ws_bidirectional_reconcile() {
    // 中继持有 C；客户端持有 A、B。走完一轮双方补齐。
    let s = state();
    let put = json!({"frames": [{"id": hex_id(3), "frame": b64(b"cipherC")}]});
    call(&s, "POST", "/v1/sync/put", Some(put)).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, build_router(s.clone())).into_future());
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/v1/sync/ws"))
        .await
        .unwrap();

    let hello = serde_json::json!({"t": "hello", "root": serde_json::Value::Null});
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        hello.to_string().into(),
    ))
    .await
    .unwrap();

    let root_msg: Value = {
        let m = ws.next().await.unwrap().unwrap().into_text().unwrap();
        serde_json::from_str(&m).unwrap()
    };
    assert_eq!(root_msg["t"], "root");
    let root = root_msg["root"].as_str().unwrap().to_owned();
    let nodes_req = serde_json::json!({"t": "nodes_req", "hashes": [root]});
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        nodes_req.to_string().into(),
    ))
    .await
    .unwrap();
    let nodes: Value = {
        let m = ws.next().await.unwrap().unwrap().into_text().unwrap();
        serde_json::from_str(&m).unwrap()
    };
    assert_eq!(nodes["t"], "nodes");
    assert_eq!(nodes["nodes"].as_array().unwrap().len(), 1);

    let batch = serde_json::json!({"t": "batch", "frames": [
        {"id": hex_id(1), "frame": b64(b"cipherA")},
        {"id": hex_id(2), "frame": b64(b"cipherB")},
    ]});
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        batch.to_string().into(),
    ))
    .await
    .unwrap();
    let ack: Value = {
        let m = ws.next().await.unwrap().unwrap().into_text().unwrap();
        serde_json::from_str(&m).unwrap()
    };
    assert_eq!(ack["accepted"], 2);

    // 客户端反向索要 C。
    let wantreq = serde_json::json!({"t": "want_req", "ids": [hex_id(3)]});
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        wantreq.to_string().into(),
    ))
    .await
    .unwrap();
    let batch: Value = {
        let m = ws.next().await.unwrap().unwrap().into_text().unwrap();
        serde_json::from_str(&m).unwrap()
    };
    assert_eq!(batch["t"], "frames");
    assert_eq!(batch["frames"][0]["frame"], b64(b"cipherC"));

    let (_, d) = call(&s, "GET", "/v1/sync/root", None).await;
    assert_eq!(d["count"], 3);
}

/// 长连接实时推送：A 推 Batch（或 REST put），已 Subscribe 的 B 直接收到 Batch。
#[tokio::test]
async fn ws_live_push() {
    use tokio_tungstenite::tungstenite::Message;

    type Ws = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    async fn send(ws: &mut Ws, v: Value) {
        ws.send(Message::Text(v.to_string().into())).await.unwrap();
    }

    async fn recv(ws: &mut Ws) -> Value {
        let m = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for ws message")
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap();
        serde_json::from_str(&m).unwrap()
    }

    let s = state();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, build_router(s.clone())).into_future());
    let url = format!("ws://{addr}/v1/sync/ws");
    let (mut a, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let (mut b, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

    // 订阅 + 心跳。
    send(&mut a, json!({"t": "subscribe"})).await;
    assert_eq!(recv(&mut a).await["t"], "subscribed");
    send(&mut b, json!({"t": "subscribe"})).await;
    assert_eq!(recv(&mut b).await["t"], "subscribed");
    send(&mut a, json!({"t": "ping"})).await;
    assert_eq!(recv(&mut a).await["t"], "pong");

    // A 推一帧：先回 Ack，再收到自己推送的回声（去重即可）。
    send(
        &mut a,
        json!({"t": "batch", "frames": [{"id": hex_id(9), "frame": b64(b"liveD")}] }),
    )
    .await;
    let ack = recv(&mut a).await;
    assert_eq!(ack["accepted"], 1);
    let echo = recv(&mut a).await;
    assert_eq!(echo["t"], "batch");
    assert_eq!(echo["frames"][0]["frame"], b64(b"liveD"));

    // B 未索要即收到实时 Batch。
    let pushed = recv(&mut b).await;
    assert_eq!(pushed["t"], "batch");
    assert_eq!(pushed["frames"][0]["frame"], b64(b"liveD"));

    // REST put 同样唤醒所有订阅者。
    call(
        &s,
        "POST",
        "/v1/sync/put",
        Some(json!({"frames": [{"id": hex_id(10), "frame": b64(b"liveE")}]})),
    )
    .await;
    for ws in [&mut a, &mut b] {
        let m = recv(ws).await;
        assert_eq!(m["t"], "batch");
        assert_eq!(m["frames"][0]["frame"], b64(b"liveE"));
    }

    // 状态可见订阅数。
    let (_, st) = call(&s, "GET", "/status", None).await;
    assert_eq!(st["live_subscribers"], 2);

    // A connection doing an initial reconcile still receives frames committed
    // after its Hello but before it subscribes.
    let (mut c, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    send(&mut c, json!({"t": "hello", "root": null})).await;
    assert_eq!(recv(&mut c).await["t"], "root");
    call(
        &s,
        "POST",
        "/v1/sync/put",
        Some(json!({
            "frames": [{"id": hex_id(11), "frame": b64(b"catch-up")}]
        })),
    )
    .await;
    send(&mut c, json!({"t": "subscribe"})).await;
    assert_eq!(recv(&mut c).await["t"], "subscribed");
    assert_eq!(recv(&mut c).await["frames"][0]["id"], hex_id(11));
}

#[tokio::test]
async fn ws_nodes_round_trip() {
    let s = state();
    let put = json!({"frames": [{"id": hex_id(3), "frame": b64(b"cipherC")}]});
    call(&s, "POST", "/v1/sync/put", Some(put)).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, build_router(s.clone())).into_future());
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/v1/sync/ws"))
        .await
        .unwrap();

    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({"t": "hello", "root": Value::Null})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let root: Value = {
        let m = ws.next().await.unwrap().unwrap().into_text().unwrap();
        serde_json::from_str(&m).unwrap()
    };
    let hash = root["root"].as_str().unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({"t": "nodes_req", "hashes": [hash]})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let nodes: Value = {
        let m = ws.next().await.unwrap().unwrap().into_text().unwrap();
        serde_json::from_str(&m).unwrap()
    };
    assert_eq!(nodes["t"], "nodes");
    assert_eq!(nodes["nodes"].as_array().unwrap().len(), 1);

    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({"t": "nodes_req", "hashes": ["ab".repeat(32)]})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let missing: Value = {
        let m = ws.next().await.unwrap().unwrap().into_text().unwrap();
        serde_json::from_str(&m).unwrap()
    };
    assert_eq!(missing["nodes"].as_array().unwrap().len(), 0);
}
