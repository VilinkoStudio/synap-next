//! `synap-http`: the App-facing REST surface.
//!
//! Parallel to `synap-bridge` (FFI): both carry the same application-shaped
//! contract. The AI-facing tools live in `synap-mcp` on their own listener;
//! this crate does not depend on the tool catalog.

mod api;
pub mod watch;

use std::sync::Arc;

use axum::{extract::State, http::StatusCode, routing::get, Extension, Json, Router};
use serde::Serialize;
use synap_surface::NodeState;

use crate::api::library_routes;

pub fn build_app_router(state: Arc<NodeState>) -> Router {
    build_app_router_with_watch(state, None)
}

/// 带主根唤醒的构造。`watch` 是库线程广播 `Option<根hex>` 的接收端；
/// `WS /v1/watch` 每个连接克隆一份，先注册再读首帧。`None` 时订阅仍可建，
/// 只是没有推送（单测里的空节点）。
pub fn build_app_router_with_watch(
    state: Arc<NodeState>,
    watch: Option<tokio::sync::watch::Receiver<Option<String>>>,
) -> Router {
    // Web 薄客户端是纯静态文件：同源托管时不需要 CORS，但 `flutter run -d web-server`
    // 这类开发联调是跨源的；个人节点默认 permissive，公网暴露时靠 HTTPS + 认证守门（见 008）。
    // WS 的跨站收紧在 `watch::ws_handler` 里按 `Origin` 另行检查，不靠 CORS 当授权。
    Router::new()
        .route("/healthz", get(healthz))
        .route("/version", get(version))
        .route("/v1/status", get(status))
        .merge(library_routes())
        .with_state(state)
        .layer(Extension(watch::WatchHolder(watch)))
        .layer(tower_http::cors::CorsLayer::permissive())
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

async fn healthz() -> Json<Health> {
    Json(Health { status: "ok" })
}

#[derive(Serialize)]
struct Version {
    service: &'static str,
    version: &'static str,
    server_name: String,
}

async fn version(State(state): State<Arc<NodeState>>) -> Json<Version> {
    Json(Version {
        service: "synap-node",
        version: env!("CARGO_PKG_VERSION"),
        server_name: state.server_name.clone(),
    })
}

#[derive(Serialize)]
struct Status {
    service: &'static str,
    server_name: String,
    data_dir: String,
    uptime_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custody: Option<String>,
}

async fn status(State(state): State<Arc<NodeState>>) -> Result<Json<Status>, (StatusCode, String)> {
    let (root, custody) = match &state.library {
        None => (None, None),
        Some(vault) => (
            vault.root().map_err(internal)?,
            Some(vault.custody().map_err(internal)?),
        ),
    };
    Ok(Json(Status {
        service: "synap-node",
        server_name: state.server_name.clone(),
        data_dir: state.data_dir.clone(),
        uptime_ms: synap_surface::uptime_ms(&state),
        root,
        custody,
    }))
}

fn internal(err: String) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    fn router() -> Router {
        build_app_router(Arc::new(NodeState::new(
            "test-node".to_string(),
            "/tmp/synap-test".to_string(),
        )))
    }

    async fn get(path: &str) -> (StatusCode, serde_json::Value) {
        let req = Request::builder().uri(path).body(Body::empty()).unwrap();
        let resp = router().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn control_plane_answers() {
        let (st, body) = get("/healthz").await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["status"], "ok");

        let (st, body) = get("/version").await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["service"], "synap-node");
        assert_eq!(body["server_name"], "test-node");

        let (st, body) = get("/v1/status").await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["data_dir"], "/tmp/synap-test");
    }
}
