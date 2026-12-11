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

#[cfg(test)]
mod views_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use synap_surface::{DraftCommand, Library};

    const VIEW_PLUGIN: &str = r#"
plugin "test.coffee" { api = 1 }
trait "test.coffee/Brew@1" { read = { ratio = "float" } }
schema "test.coffee/brew" { fields = { ratio = "float" } }
impl "test.coffee/Brew@1" {
  schema = "test.coffee/brew@1",
  extract = function(r) return { ratio = r.ratio } end,
}
view "test.coffee/brew_card@1" {
  match = { schema = "test.coffee/brew@1", traits = { "test.coffee/Brew@1" } },
  slot = "body",
  density = { "card", "page" },
  label = "萃取参数",
  render = ui.col({ gap = "sm" }, {
    ui.metric({ label = "粉水比", value = ui.get("Brew.ratio") }),
  }),
}
"#;

    const DRAFT_VIEW_PLUGIN: &str = r#"
plugin "test.draftui" { api = 1 }
trait "test.draftui/Note@1" { read = { text = "text" } }
schema "test.draftui/note" { fields = { text = "text" } }
impl "test.draftui/Note@1" {
  schema = "test.draftui/note@1",
  extract = function(r) return { text = r.text } end,
}
view "test.draftui/card@1" {
  match = { schema = "test.draftui/note@1", traits = { "test.draftui/Note@1" } },
  slot = "body",
  density = { "card" },
  render = ui.text(ui.get("Note.text"), { role = "body" }),
}
"#;

    fn temp_dir() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "synap-http-views-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    async fn get(router: Router, path: &str) -> (StatusCode, String) {
        request(router, "GET", path).await
    }

    async fn request(router: Router, method: &str, path: &str) -> (StatusCode, String) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    fn json(body: &str) -> serde_json::Value {
        serde_json::from_str(body).unwrap_or_else(|error| panic!("not JSON ({error}): {body}"))
    }

    #[tokio::test]
    async fn search_reads_the_requested_root() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "search").unwrap();
        let lib = &session.library;
        let router = build_app_router(Arc::new(
            NodeState::new("search".into(), dir.display().to_string()).with_library(lib.clone()),
        ));
        let draft = lib.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let id = lib
            .create_in(
                "std/context@1",
                serde_json::json!({"title":"日本旅行"}),
                Some(&draft),
            )
            .unwrap();
        let path = "/v1/search?q=%E6%97%A5%E6%9C%AC";
        for empty in ["/v1/search?q=", path] {
            let (status, body) = get(router.clone(), empty).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(json(&body), serde_json::json!({"results":[]}));
        }
        let (status, body) = get(router.clone(), &format!("{path}&draft={draft}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["results"][0]["id"], id);
        assert_eq!(
            get(router.clone(), &format!("{path}&draft=")).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            get(router, &format!("{path}&draft=missing")).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn catalog_lists_views_and_a_single_view_carries_its_render_tree() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "test-node").expect("open session");
        session
            .library
            .plugin(VIEW_PLUGIN, true, None)
            .expect("install the view plugin");
        let state = Arc::new(
            NodeState::new("test-node".to_string(), dir.display().to_string())
                .with_library(session.library.clone()),
        );
        let router = build_app_router(state);

        let (status, body) = get(router.clone(), "/v1/catalog").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let catalog = json(&body);
        let views = catalog["views"].as_array().expect("views array");
        assert_eq!(views.len(), 1, "{catalog}");
        assert_eq!(views[0]["id"], serde_json::json!("test.coffee/brew_card@1"));
        assert_eq!(views[0]["slot"], serde_json::json!("body"));
        assert!(views[0].get("render").is_none(), "{catalog}");

        let (status, body) = get(router.clone(), "/v1/views?id=test.coffee/brew_card@1").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let detail = json(&body);
        assert_eq!(detail["id"], serde_json::json!("test.coffee/brew_card@1"));
        assert_eq!(detail["density"], serde_json::json!(["card", "page"]));
        assert_eq!(
            detail["match"]["schema"],
            serde_json::json!("test.coffee/brew@1")
        );
        assert_eq!(detail["render"]["$node"], serde_json::json!("col"));
        assert_eq!(
            detail["render"]["children"][0]["value"],
            serde_json::json!({ "$node": "get", "path": "Brew.ratio" })
        );

        let (status, body) = get(router.clone(), "/v1/views?id=test.coffee/missing@1").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(body.contains("test.coffee/missing@1"), "{body}");

        let (status, _) = get(router, "/v1/views").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "id is required");
    }

    #[tokio::test]
    async fn delete_targets_main_or_explicit_draft() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "delete-test").unwrap();
        let lib = &session.library;
        lib.plugin(VIEW_PLUGIN, true, None).unwrap();
        let entity = lib
            .create_entity("test.coffee/brew@1", serde_json::json!({"ratio": 16.0}))
            .unwrap();
        let draft = lib.draft(DraftCommand::Open).unwrap();
        let router = build_app_router(Arc::new(
            NodeState::new("test".into(), dir.display().to_string()).with_library(lib.clone()),
        ));
        let path = format!("/v1/entities/{entity}");
        let preview = format!("{path}?draft={}", draft["id"].as_str().unwrap());
        for (target, expected) in [
            (format!("{path}?draft="), StatusCode::BAD_REQUEST),
            (format!("{path}?draft=missing"), StatusCode::NOT_FOUND),
            (
                "/v1/entities/01932222-2222-7222-8222-222222222222".into(),
                StatusCode::NOT_FOUND,
            ),
            (preview.clone(), StatusCode::OK),
            (preview.clone(), StatusCode::CONFLICT),
        ] {
            let (status, body) = request(router.clone(), "DELETE", &target).await;
            assert_eq!(status, expected, "{target}: {body}");
            if status.is_success() {
                assert_eq!(
                    json(&body),
                    serde_json::json!({"id":entity, "deleted":true})
                );
            }
        }
        assert_eq!(
            json(&get(router.clone(), &preview).await.1)["deleted"],
            true
        );
        assert_eq!(json(&get(router.clone(), &path).await.1)["deleted"], false);
        let (status, body) = request(router.clone(), "DELETE", &path).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            json(&body),
            serde_json::json!({"id":entity, "deleted":true})
        );
        assert_eq!(lib.get_entity(&entity).unwrap()["deleted"], true);
        assert_eq!(
            request(router, "DELETE", &path).await.0,
            StatusCode::CONFLICT
        );
    }

    #[tokio::test]
    async fn conditional_apply_keeps_a_concurrently_staged_delete_for_review() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "review-test").unwrap();
        let lib = &session.library;
        lib.plugin(VIEW_PLUGIN, true, None).unwrap();
        let entity = lib
            .create_entity("test.coffee/brew@1", serde_json::json!({"ratio": 16.0}))
            .unwrap();
        let draft = lib.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let reviewed = lib
            .draft(DraftCommand::Changeset {
                id: draft.clone(),
                limit: 1,
            })
            .unwrap();
        lib.delete_in(&entity, Some(&draft)).unwrap();
        let router = build_app_router(Arc::new(
            NodeState::new("test".into(), dir.display().to_string()).with_library(lib.clone()),
        ));
        let apply = Request::post(format!("/v1/drafts/{draft}/apply"))
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({"expected_root":reviewed["root"]}).to_string(),
            ))
            .unwrap();
        assert_eq!(
            router.oneshot(apply).await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(lib.get_entity(&entity).unwrap()["deleted"], false);
        assert_eq!(lib.get_in(&entity, Some(&draft)).unwrap()["deleted"], true);
    }

    #[tokio::test]
    async fn export_and_remove_view_use_the_selected_root() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "plugin-manager").unwrap();
        let library = &session.library;
        library.plugin(VIEW_PLUGIN, true, None).unwrap();
        let entity = library
            .create_entity("test.coffee/brew@1", serde_json::json!({"ratio": 16.0}))
            .unwrap();
        let router = build_app_router(Arc::new(
            NodeState::new("test".into(), dir.display().to_string()).with_library(library.clone()),
        ));
        let path = "/v1/plugins?id=test.coffee";
        let (status, body) = get(router.clone(), path).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let original = json(&body)["source"].as_str().unwrap().to_owned();
        assert!(original.contains("test.coffee/brew_card"));
        assert!(!original.contains(&entity));
        let id = library.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let request = Request::delete(format!("/v1/drafts/{id}/views?id=test.coffee/brew_card@1"))
            .body(Body::empty())
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let report: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(report["draft"], id);
        assert_eq!(report["definitions"].as_array().unwrap().len(), 1);
        assert_eq!(report["definitions"][0]["kind"], "removed");
        assert_eq!(report["entities"]["changed"], 0);
        let (_, preview) = get(router.clone(), &format!("{path}&draft={id}")).await;
        assert!(!json(&preview)["source"]
            .as_str()
            .unwrap()
            .contains("test.coffee/brew_card"));
        assert_eq!(json(&get(router.clone(), path).await.1)["source"], original);

        library
            .draft(DraftCommand::Apply { id, rebase: false })
            .unwrap();
        assert_eq!(
            get(router.clone(), "/v1/views?id=test.coffee/brew_card@1")
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            library.get_entity(&entity).unwrap()["fields"]["ratio"],
            16.0
        );
        library.plugin(&original, true, None).unwrap();
        assert_eq!(json(&get(router, path).await.1)["source"], original);
    }

    #[tokio::test]
    async fn draft_views_are_previewed_only_under_their_own_draft() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "test-node").expect("open session");
        let opened = session
            .library
            .draft(DraftCommand::Open)
            .expect("open draft");
        let draft = opened["id"].as_str().unwrap().to_owned();
        session
            .library
            .plugin(DRAFT_VIEW_PLUGIN, true, Some(&draft))
            .expect("stage the draft view");
        let state = Arc::new(
            NodeState::new("test-node".to_string(), dir.display().to_string())
                .with_library(session.library.clone()),
        );
        let router = build_app_router(state);

        let (status, body) = get(router.clone(), "/v1/views?id=test.draftui/card@1").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

        let (status, body) = get(
            router.clone(),
            &format!("/v1/views?id=test.draftui/card@1&draft={draft}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let detail = json(&body);
        assert_eq!(
            detail["render"],
            serde_json::json!({ "$node": "text", "value": { "$node": "get", "path": "Note.text" }, "role": "body" })
        );

        let (status, body) = get(router, &format!("/v1/catalog?draft={draft}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let catalog = json(&body);
        assert!(catalog["views"]
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["id"] == "test.draftui/card@1"));
    }
}
