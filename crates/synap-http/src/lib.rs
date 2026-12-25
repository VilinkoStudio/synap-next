//! `synap-http`: the App-facing REST surface.
//!
//! Parallel to `synap-bridge` (FFI): both carry the same application-shaped
//! contract. The AI-facing tools live in `synap-mcp` on their own listener;
//! this crate does not depend on the tool catalog.

mod api;
pub mod watch;
mod web;

use std::sync::Arc;

use axum::{extract::State, http::StatusCode, routing::get, Extension, Json, Router};
use serde::Serialize;
use synap_surface::NodeState;

use crate::api::library_routes;
pub use crate::web::with_web_dir;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    volume_bytes: Option<u64>,
}

async fn status(State(state): State<Arc<NodeState>>) -> Result<Json<Status>, (StatusCode, String)> {
    let (root, custody, volume_bytes) = match &state.library {
        None => (None, None, None),
        Some(vault) => (
            vault.root().map_err(internal)?,
            Some(vault.custody().map_err(internal)?),
            vault.volume_bytes().map_err(internal)?,
        ),
    };
    Ok(Json(Status {
        service: "synap-node",
        server_name: state.server_name.clone(),
        data_dir: state.data_dir.clone(),
        uptime_ms: synap_surface::uptime_ms(&state),
        root,
        custody,
        volume_bytes,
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
        assert!(body.get("volume_bytes").is_none(), "{body}");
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
    async fn status_reports_open_volume_bytes_without_backups() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "size-node").unwrap();
        let volume = dir.join(synap_engine::vault::VOLUME_FILE);
        std::fs::write(dir.join("volume.bak"), vec![0u8; 96 * 1024]).unwrap();
        let expected = std::fs::metadata(&volume).unwrap().len();
        let router = build_app_router(Arc::new(
            NodeState::new("size-node".into(), dir.display().to_string())
                .with_library(session.library.clone()),
        ));
        let (status, body) = get(router, "/v1/status").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let body = json(&body);
        assert_eq!(body["volume_bytes"].as_u64(), Some(expected), "{body}");
        assert_ne!(
            body["volume_bytes"].as_u64(),
            Some(expected + 96 * 1024),
            "backup copies must not be counted: {body}"
        );
        session.library.close();
        let _ = std::fs::remove_dir_all(&dir);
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
        let (status, catalog) = get(router.clone(), "/v1/catalog").await;
        assert_eq!(status, StatusCode::OK, "{catalog}");
        let catalog = json(&catalog);
        let preset = catalog["protected_pages"][0].as_str().unwrap();
        let preset_path = format!("/v1/entities/{preset}");
        let (status, body) = request(router.clone(), "DELETE", &preset_path).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(lib.get_entity(preset).unwrap()["deleted"], false);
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
    async fn apply_requires_the_reviewed_root_and_publishes_once() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "review-root").unwrap();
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
                limit: 5,
            })
            .unwrap();
        let router = build_app_router(Arc::new(
            NodeState::new("test".into(), dir.display().to_string()).with_library(lib.clone()),
        ));
        let apply = |body: serde_json::Value| {
            Request::post(format!("/v1/drafts/{draft}/apply"))
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };

        // An old caller without the reviewed root is rejected, not published.
        assert_eq!(
            router
                .clone()
                .oneshot(apply(serde_json::json!({})))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(lib.get_entity(&entity).unwrap()["deleted"], false);
        assert!(lib
            .draft(DraftCommand::Changeset {
                id: draft.clone(),
                limit: 5,
            })
            .is_ok());

        // A write after the review invalidates the reviewed root.
        let later = lib
            .create_in(
                "test.coffee/brew@1",
                serde_json::json!({"ratio": 12.0}),
                Some(&draft),
            )
            .unwrap();
        assert_eq!(
            router
                .clone()
                .oneshot(apply(
                    serde_json::json!({"expected_root": reviewed["root"]})
                ))
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert!(
            lib.get_entity(&later).is_err(),
            "the draft must not publish"
        );
        assert!(
            lib.get_in(&later, Some(&draft)).is_ok(),
            "the draft is retained"
        );

        // The fresh review publishes once; the same token cannot replay.
        let fresh = lib
            .draft(DraftCommand::Changeset {
                id: draft.clone(),
                limit: 5,
            })
            .unwrap();
        let response = router
            .clone()
            .oneshot(apply(serde_json::json!({"expected_root": fresh["root"]})))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            lib.get_entity(&later).is_ok(),
            "the reviewed draft landed on main"
        );
        assert_eq!(
            router
                .clone()
                .oneshot(apply(serde_json::json!({"expected_root": fresh["root"]})))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND,
            "a published token cannot publish a second time"
        );
    }

    #[tokio::test]
    async fn conditional_apply_refuses_a_moved_main_without_rebasing() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "review-main").unwrap();
        let lib = &session.library;
        lib.plugin(VIEW_PLUGIN, true, None).unwrap();
        let draft = lib.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let staged = lib
            .create_in(
                "test.coffee/brew@1",
                serde_json::json!({"ratio": 18.0}),
                Some(&draft),
            )
            .unwrap();
        let reviewed = lib
            .draft(DraftCommand::Changeset {
                id: draft.clone(),
                limit: 5,
            })
            .unwrap();
        let main = lib
            .create_entity("test.coffee/brew@1", serde_json::json!({"ratio": 9.0}))
            .unwrap();
        let router = build_app_router(Arc::new(
            NodeState::new("test".into(), dir.display().to_string()).with_library(lib.clone()),
        ));
        let apply = Request::post(format!("/v1/drafts/{draft}/apply"))
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({"expected_root": reviewed["root"]}).to_string(),
            ))
            .unwrap();
        assert_eq!(
            router.oneshot(apply).await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert!(lib.get_entity(&main).is_ok(), "main keeps its own entity");
        assert!(
            lib.get_entity(&staged).is_err(),
            "main did not adopt the draft"
        );
        assert!(
            lib.get_in(&staged, Some(&draft)).is_ok(),
            "the draft is retained"
        );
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

        let review = library
            .draft(DraftCommand::Changeset {
                id: id.clone(),
                limit: 20,
            })
            .unwrap();
        library
            .draft(DraftCommand::ApplyIfCurrent {
                id,
                rebase: false,
                root: review["root"].as_str().unwrap().to_owned(),
            })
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

    const TARGET_PLUGIN: &str = r#"
plugin "test.targets" { api = 1 }
trait "test.targets/Note@1" {
  read = { text = "text" },
  write = { retitle = { args = { text = "text" } } },
}
schema "test.targets/note" { fields = { text = "text" } }
impl "test.targets/Note@1" {
  schema = "test.targets/note@1",
  extract = function(r) return { text = r.text } end,
  retitle = function(r, a) r.text = a.text; return r end,
}
projection "test.targets/notes" {
  from = "test.targets/Note@1",
  map = function(t) return { t.Note.text }, { id = t.id, text = t.Note.text } end,
  index = true,
}
"#;

    const STAGED_PLUGIN: &str = r#"
plugin "test.staged" { api = 1 }
schema "test.staged/thing" { fields = { text = "text" } }
"#;

    async fn send_json(
        router: Router,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, String) {
        let builder = Request::builder().method(method).uri(path);
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        let resp = router.oneshot(request).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    fn assert_blank_target(status: StatusCode, body: &str, what: &str) {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {body}");
        let wire = json(body);
        assert_eq!(wire["error"]["code"], "invalid_query", "{what}: {body}");
        assert_eq!(
            wire["error"]["message"], "draft id must not be empty",
            "{what}: {body}"
        );
        assert_eq!(wire["error"]["committed"], false, "{what}: {body}");
    }

    /// P0-03：只有真正缺省的 `draft` 参数才是 main。空串、纯空白和未知 id
    /// 在每一条目标路由上都明确失败，且 main 与已有草稿都不变。
    #[tokio::test]
    async fn every_target_route_rejects_blank_and_unknown_drafts() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "targets").unwrap();
        let lib = &session.library;
        lib.plugin(TARGET_PLUGIN, true, None).unwrap();
        let main_id = lib
            .create_entity("test.targets/note@1", serde_json::json!({"text": "main"}))
            .unwrap();
        let opened = lib.draft(DraftCommand::Open).unwrap();
        let draft = opened["id"].as_str().unwrap().to_owned();
        let draft_id = lib
            .create_in(
                "test.targets/note@1",
                serde_json::json!({"text": "draft"}),
                Some(&draft),
            )
            .unwrap();
        let router = build_app_router(Arc::new(
            NodeState::new("targets".into(), dir.display().to_string()).with_library(lib.clone()),
        ));

        let main_rows = || lib.rows("test.targets/notes", None, 100).unwrap();
        let draft_rows = || {
            lib.rows_in("test.targets/notes", None, 100, Some(&draft))
                .unwrap()
        };
        let before = main_rows();

        // `POST /v1/entities`: default writes main; blank targets must not.
        let (status, body) = send_json(
            router.clone(),
            "POST",
            "/v1/entities",
            Some(serde_json::json!({"schema": "test.targets/note@1", "args": {"text": "created"}})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let created: String = json(&body)["id"].as_str().unwrap().to_owned();
        assert_eq!(
            lib.get_entity(&created).unwrap()["fields"]["text"],
            "created"
        );
        assert_eq!(main_rows().len(), before.len() + 1);
        for target in ["", "%20%20"] {
            let (status, body) = send_json(
                router.clone(),
                "POST",
                &format!("/v1/entities?draft={target}"),
                Some(serde_json::json!({"schema": "test.targets/note@1", "args": {"text": "bad"}})),
            )
            .await;
            assert_blank_target(status, &body, &format!("create draft={target:?}"));
        }
        let (status, _) = send_json(
            router.clone(),
            "POST",
            "/v1/entities?draft=missing",
            Some(serde_json::json!({"schema": "test.targets/note@1", "args": {"text": "bad"}})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(main_rows().len(), before.len() + 1);
        let (status, body) = send_json(
            router.clone(),
            "POST",
            &format!("/v1/entities?draft={draft}"),
            Some(
                serde_json::json!({"schema": "test.targets/note@1", "args": {"text": "in-draft"}}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let in_draft: String = json(&body)["id"].as_str().unwrap().to_owned();
        assert_eq!(
            main_rows().len(),
            before.len() + 1,
            "valid draft create stays out of main"
        );
        assert_eq!(draft_rows().len(), 3);
        assert!(
            lib.get_entity(&in_draft).is_err(),
            "the draft entity is not on main"
        );

        // `GET /v1/entities/{id}`.
        for target in ["", "%20"] {
            let (status, body) = get(
                router.clone(),
                &format!("/v1/entities/{draft_id}?draft={target}"),
            )
            .await;
            assert_blank_target(status, &body, &format!("get draft={target:?}"));
        }
        assert_eq!(
            get(
                router.clone(),
                &format!("/v1/entities/{draft_id}?draft=missing")
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(
                router.clone(),
                &format!("/v1/entities/{draft_id}?draft={draft}")
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            get(router.clone(), &format!("/v1/entities/{main_id}"))
                .await
                .0,
            StatusCode::OK
        );

        // `POST /v1/entities/{id}/calls`.
        let call = serde_json::json!({
            "trait": "test.targets/Note@1",
            "method": "retitle",
            "args": {"text": "called"},
        });
        for target in ["", "%20%20"] {
            let (status, body) = send_json(
                router.clone(),
                "POST",
                &format!("/v1/entities/{draft_id}/calls?draft={target}"),
                Some(call.clone()),
            )
            .await;
            assert_blank_target(status, &body, &format!("call draft={target:?}"));
        }
        let (status, _) = send_json(
            router.clone(),
            "POST",
            &format!("/v1/entities/{draft_id}/calls?draft=missing"),
            Some(call.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, body) = send_json(
            router.clone(),
            "POST",
            &format!("/v1/entities/{draft_id}/calls?draft={draft}"),
            Some(call.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            lib.get_in(&draft_id, Some(&draft)).unwrap()["fields"]["text"],
            "called"
        );
        assert!(lib.get_entity(&draft_id).is_err());
        let (status, body) = send_json(
            router.clone(),
            "POST",
            &format!("/v1/entities/{main_id}/calls"),
            Some(call),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            lib.get_entity(&main_id).unwrap()["fields"]["text"],
            "called"
        );
        assert_eq!(
            lib.get_in(&main_id, Some(&draft)).unwrap()["fields"]["text"],
            "main"
        );

        // `GET /v1/rows`: blank target is not main and not an empty page.
        for target in ["", "%20"] {
            let (status, body) = get(
                router.clone(),
                &format!("/v1/rows?projection=test.targets/notes&draft={target}"),
            )
            .await;
            assert_blank_target(status, &body, &format!("rows draft={target:?}"));
            let (status, body) = get(
                router.clone(),
                &format!("/v1/rows?projection=test.targets/notes&limit=0&draft={target}"),
            )
            .await;
            assert_blank_target(status, &body, &format!("rows limit=0 draft={target:?}"));
        }
        assert_eq!(
            get(
                router.clone(),
                "/v1/rows?projection=test.targets/notes&draft=missing"
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        let (status, body) = get(
            router.clone(),
            &format!("/v1/rows?projection=test.targets/notes&draft={draft}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let rows = json(&body);
        assert_eq!(rows["rows"].as_array().unwrap().len(), 3, "{rows}");
        let (status, body) = get(
            router.clone(),
            "/v1/rows?projection=test.targets/notes&limit=0",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json(&body), serde_json::json!({"rows": []}));
        assert_eq!(
            get(router.clone(), "/v1/rows?projection=test.targets/notes")
                .await
                .0,
            StatusCode::OK
        );

        // `DELETE /v1/entities/{id}`.
        let main_count = main_rows().len();
        for target in ["", "%20%20"] {
            let (status, body) = request(
                router.clone(),
                "DELETE",
                &format!("/v1/entities/{draft_id}?draft={target}"),
            )
            .await;
            assert_blank_target(status, &body, &format!("delete draft={target:?}"));
        }
        let (status, _) = request(
            router.clone(),
            "DELETE",
            &format!("/v1/entities/{draft_id}?draft=missing"),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            lib.get_in(&draft_id, Some(&draft)).unwrap()["deleted"],
            false,
            "a rejected delete must not touch the draft"
        );
        let (status, body) = request(
            router.clone(),
            "DELETE",
            &format!("/v1/entities/{draft_id}?draft={draft}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            lib.get_in(&draft_id, Some(&draft)).unwrap()["deleted"],
            true
        );
        assert_eq!(
            main_rows().len(),
            main_count,
            "draft delete leaves main alone"
        );
        assert_eq!(draft_rows().len(), 2);
        let (status, body) =
            request(router.clone(), "DELETE", &format!("/v1/entities/{created}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(lib.get_entity(&created).unwrap()["deleted"], true);
        assert_eq!(main_rows().len(), main_count - 1);

        // `GET /v1/catalog` (metadata target).
        for target in ["", "%20%20"] {
            let (status, body) = get(router.clone(), &format!("/v1/catalog?draft={target}")).await;
            assert_blank_target(status, &body, &format!("catalog draft={target:?}"));
        }
        assert_eq!(
            get(router.clone(), "/v1/catalog?draft=missing").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(router.clone(), &format!("/v1/catalog?draft={draft}"))
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(get(router.clone(), "/v1/catalog").await.0, StatusCode::OK);

        // `POST /v1/plugins`: a bad target must never authorize an install.
        let plugin_body = serde_json::json!({"source": STAGED_PLUGIN, "install": true});
        for target in ["", "%20%20"] {
            let (status, body) = send_json(
                router.clone(),
                "POST",
                &format!("/v1/plugins?draft={target}"),
                Some(plugin_body.clone()),
            )
            .await;
            assert_blank_target(status, &body, &format!("plugin draft={target:?}"));
        }
        let (status, _) = send_json(
            router.clone(),
            "POST",
            "/v1/plugins?draft=missing",
            Some(plugin_body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let catalog = json(&get(router.clone(), "/v1/catalog").await.1);
        assert!(
            !catalog["schemas"]
                .as_array()
                .unwrap()
                .iter()
                .any(|schema| schema["id"] == "test.staged/thing@1"),
            "a rejected target must not install on main: {catalog}"
        );
        // The same body with a genuinely missing target still installs on main.
        let (status, body) =
            send_json(router.clone(), "POST", "/v1/plugins", Some(plugin_body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let catalog = json(&get(router.clone(), "/v1/catalog").await.1);
        assert!(catalog["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["id"] == "test.staged/thing@1"));

        // A valid draft target stages only into that draft.
        let staged = serde_json::json!({"source": r#"
plugin "test.staged2" { api = 1 }
schema "test.staged2/thing" { fields = { text = "text" } }
"#, "install": true});
        let (status, body) = send_json(
            router.clone(),
            "POST",
            &format!("/v1/plugins?draft={draft}"),
            Some(staged),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json(&body)["draft"], serde_json::json!(draft));
        let main_catalog = json(&get(router.clone(), "/v1/catalog").await.1);
        assert!(!main_catalog["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["id"] == "test.staged2/thing@1"));
        let draft_catalog = json(
            &get(router.clone(), &format!("/v1/catalog?draft={draft}"))
                .await
                .1,
        );
        assert!(draft_catalog["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["id"] == "test.staged2/thing@1"));

        // Draft path ids share the same rule.
        for target in ["%20", "%20%20"] {
            assert_blank_target(
                get(router.clone(), &format!("/v1/drafts/{target}")).await.0,
                &get(router.clone(), &format!("/v1/drafts/{target}")).await.1,
                &format!("draft path {target:?}"),
            );
        }
        let (status, _) = request(router, "DELETE", "/v1/drafts/%20").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// A redefinition of the same projection changes its revision and therefore
    /// invalidates the old page cursor.
    const TARGET_PLUGIN_V2: &str = r#"
plugin "test.targets" { api = 1 }
trait "test.targets/Note@1" {
  read = { text = "text" },
  write = { retitle = { args = { text = "text" } } },
}
schema "test.targets/note" { fields = { text = "text" } }
impl "test.targets/Note@1" {
  schema = "test.targets/note@1",
  extract = function(r) return { text = r.text } end,
  retitle = function(r, a) r.text = a.text; return r end,
}
projection "test.targets/notes" {
  from = "test.targets/Note@1",
  map = function(t) return { t.Note.text }, { id = t.id, text = t.Note.text, revised = true } end,
  index = true,
}
"#;

    fn encoded(text: &str) -> String {
        let mut out = String::new();
        for byte in text.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(byte as char)
                }
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    }

    /// T13 acceptance: one target rule, one limit table and typed error codes on
    /// the HTTP surface. The same fixture is used by the FFI and node tests.
    #[tokio::test]
    async fn targets_limits_and_errors_share_one_contract() {
        let dir = temp_dir();
        let session = synap_engine::open_session(&dir, "contract").unwrap();
        let lib = &session.library;
        lib.plugin(TARGET_PLUGIN, true, None).unwrap();
        let main_id = lib
            .create_entity("test.targets/note@1", serde_json::json!({"text": "main"}))
            .unwrap();
        let draft = lib.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let staged = lib
            .create_in(
                "test.targets/note@1",
                serde_json::json!({"text": "draft"}),
                Some(&draft),
            )
            .unwrap();
        let router = build_app_router(Arc::new(
            NodeState::new("contract".into(), dir.display().to_string()).with_library(lib.clone()),
        ));

        // The declared hosts match the calls below.
        let (status, body) = get(router.clone(), "/v1/capabilities").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let capabilities = json(&body);
        let find = |operation: &str| {
            capabilities["operations"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["operation"] == operation)
                .unwrap_or_else(|| panic!("missing capability {operation}: {capabilities}"))
                .clone()
        };
        assert_eq!(
            find("rows")["hosts"],
            serde_json::json!(["http", "ffi", "node", "ai"])
        );
        assert_eq!(
            find("delete")["hosts"],
            serde_json::json!(["http", "ffi", "node"]),
            "the AI tools never delete outside a reviewed draft batch"
        );
        assert_eq!(find("get_many")["hosts"], serde_json::json!(["http", "ai"]));
        assert_eq!(
            find("writing")["hosts"],
            serde_json::json!(["http", "ffi"]),
            "unsaved text is never offered to the AI tools"
        );
        // Unsaved text takes the same command on every transport, and a
        // refusal carries the reason instead of a bare status.
        let writing =
            |body: serde_json::Value| send_json(router.clone(), "POST", "/v1/writings", Some(body));
        let (status, body) = writing(serde_json::json!({
            "op": "put", "owner": "web", "id": "w1", "expected": 0, "body": "写到一半"
        }))
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json(&body)["revision"], 1);
        let (_, body) = writing(serde_json::json!({"op": "list", "owner": "web"})).await;
        assert_eq!(json(&body)["writings"][0]["body"], "写到一半");
        let (status, body) = writing(serde_json::json!({
            "op": "put", "owner": "web", "id": "w1", "expected": 7, "body": "另一页"
        }))
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(json(&body)["error"]["code"], "writing_conflict");
        assert_eq!(json(&body)["error"]["details"]["reason"], "moved");
        let (status, _) = writing(serde_json::json!({"op": "list"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(find("draft.apply")["targets"], serde_json::json!(["draft"]));

        // A stale comparison must not expose the changed text, or fall back to main.
        let (status, body) = send_json(
            router.clone(),
            "POST",
            "/v1/read/entities",
            Some(serde_json::json!({
                "draft": draft, "entities": [staged, main_id],
                "expected_heads": { (main_id.clone()): ["00".repeat(32)] }
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let checked = json(&body);
        assert_eq!(checked["results"][0]["entity"]["fields"]["text"], "draft");
        assert_eq!(checked["results"][1]["status"], "changed");
        assert!(checked["results"][1].get("entity").is_none());
        let (status, body) = send_json(
            router.clone(),
            "POST",
            "/v1/read/entities",
            Some(serde_json::json!({"draft":"", "entities":[main_id]})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(json(&body)["error"]["code"], "invalid_query");

        // A group read can land on one draft root; the same body shape is the
        // FFI `bridge_read` input.
        let group = serde_json::json!({
            "notes": {
                "projection": "test.targets/notes",
                "window": { "kind": "page", "limit": 10 },
            }
        });
        let (status, body) = send_json(
            router.clone(),
            "POST",
            "/v1/read",
            Some(serde_json::json!({"queries": group, "draft": draft})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // The draft root is based on main, so it sees main's row plus its own.
        let rows = json(&body)["results"]["notes"]["rows"].clone();
        assert_eq!(rows.as_array().unwrap().len(), 2, "{body}");
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .any(|row| row["value"]["text"] == "draft"),
            "{body}"
        );

        let (status, body) = send_json(
            router.clone(),
            "POST",
            "/v1/read",
            Some(serde_json::json!({"queries": group, "draft": ""})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(json(&body)["error"]["code"], "invalid_query");

        // Limit: defaulted, capped at 1000, zero is the one legacy empty page.
        let (status, body) = get(
            router.clone(),
            "/v1/rows?projection=test.targets%2Fnotes&limit=0",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json(&body)["rows"], serde_json::json!([]));
        let (status, body) = get(
            router.clone(),
            "/v1/rows?projection=test.targets%2Fnotes&limit=1000",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = get(
            router.clone(),
            "/v1/rows?projection=test.targets%2Fnotes&limit=1001",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            json(&body)["error"]["message"],
            "limit must be at most 1000"
        );
        let (status, body) = get(
            router.clone(),
            &format!("/v1/rows?projection=test.targets%2Fnotes&draft={draft}&limit=0"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json(&body)["rows"], serde_json::json!([]));
        let (status, body) = get(
            router.clone(),
            "/v1/rows?projection=test.targets%2Fnotes&draft=missing",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(json(&body)["error"]["code"], "draft_missing");

        // `$ref` key prefixes: a good ref is a prefix; a mixed/illegal object
        // is a caller error, never an empty page.
        let good = encoded(&serde_json::json!([{ "$ref": main_id }]).to_string());
        let (status, body) = get(
            router.clone(),
            &format!("/v1/rows?projection=test.targets%2Fnotes&key={good}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(json(&body)["rows"].is_array(), "{body}");
        for bad in [
            serde_json::json!([{ "$ref": "not-a-uuid" }]),
            serde_json::json!([{ "$ref": 7 }]),
            serde_json::json!([{ "other": "x" }]),
        ] {
            let key = encoded(&bad.to_string());
            let (status, body) = get(
                router.clone(),
                &format!("/v1/rows?projection=test.targets%2Fnotes&key={key}"),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
            assert_eq!(
                json(&body)["error"]["code"],
                "invalid_query",
                "{bad}: {body}"
            );
        }

        // Unknown projection keeps its own code.
        let (status, body) = get(router.clone(), "/v1/rows?projection=test.targets%2Fabsent").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(json(&body)["error"]["code"], "unknown_projection");
        // It is an error, never an empty page.
        assert!(json(&body).get("rows").is_none(), "{body}");

        // A cursor from an older projection revision is `stale_cursor`.
        let (status, body) = send_json(
            router.clone(),
            "POST",
            "/v1/read",
            Some(serde_json::json!({
                "queries": {
                    "notes": {
                        "projection": "test.targets/notes",
                        "window": { "kind": "page", "limit": 1 },
                    }
                }
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let cursor = json(&body)["results"]["notes"]["rows"][0]["key"].clone();
        lib.plugin(TARGET_PLUGIN_V2, true, None).unwrap();
        let (status, body) = send_json(
            router,
            "POST",
            "/v1/read",
            Some(serde_json::json!({
                "queries": {
                    "notes": {
                        "projection": "test.targets/notes",
                        "window": { "kind": "page", "limit": 1, "after": cursor },
                    }
                }
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(json(&body)["error"]["code"], "stale_cursor");
        assert_eq!(json(&body)["error"]["committed"], false);
    }
}
