//! 给界面用的资源：读写三件套 + 元数据目录。形状稳定，一次只做一件事。

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use synap_surface::{LibraryError, NodeState};

pub(crate) fn library_routes() -> Router<Arc<NodeState>> {
    Router::new()
        .route("/v1/entities", post(create_entity))
        .route("/v1/entities/{id}", get(get_entity))
        .route("/v1/entities/{id}/calls", post(call_entity))
        .route("/v1/rows", get(rows))
        .route("/v1/describe", get(describe))
        .route("/v1/catalog", get(catalog))
        .route("/v1/schemas", get(schema_info))
        .route("/v1/traits", get(trait_info))
        .route("/v1/projections", get(projection_info))
        .route("/v1/plugins", post(plugin))
}

/// 单项元数据查询：`?id=ns/name@major`（投影用名字）。
#[derive(Debug, Deserialize)]
struct InfoQuery {
    id: String,
}

#[derive(Debug, Deserialize)]
struct CreateBody {
    schema: String,
    #[serde(default)]
    args: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct CallBody {
    #[serde(rename = "trait")]
    trait_name: String,
    method: String,
    #[serde(default)]
    args: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct RowsQuery {
    projection: String,
    limit: Option<usize>,
    /// 排序键前缀，JSON 标量数组，例如 `["fact"]`。
    key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PluginBody {
    source: String,
    #[serde(default)]
    install: bool,
}

async fn create_entity(
    State(state): State<Arc<NodeState>>,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<serde_json::Value>), (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    let id = library
        .create_entity(&body.schema, body.args)
        .map_err(fail)?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))))
}

async fn call_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Json(body): Json<CallBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .call_entity(&id, &body.trait_name, &body.method, body.args)
        .map_err(fail)?;
    Ok(Json(serde_json::json!({ "id": id })))
}

async fn rows(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<RowsQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let limit = query.limit.unwrap_or(50);
    if limit > 1000 {
        return Err((
            StatusCode::BAD_REQUEST,
            "limit must be at most 1000".to_owned(),
        ));
    }
    let key = match query.key {
        Some(text) if !text.trim().is_empty() => {
            let value: serde_json::Value = serde_json::from_str(&text)
                .map_err(|err| (StatusCode::BAD_REQUEST, format!("key is not JSON: {err}")))?;
            Some(value)
        }
        _ => None,
    };
    let library = state.library.as_ref().ok_or_else(closed)?;
    let rows = library.rows(&query.projection, key, limit).map_err(fail)?;
    Ok(Json(serde_json::json!({ "rows": rows })))
}

async fn describe(
    State(state): State<Arc<NodeState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.describe().map(Json).map_err(fail)
}

/// UI 的启动目录：轻量清单，不带写作指南。
async fn catalog(
    State(state): State<Arc<NodeState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.catalog().map(Json).map_err(fail)
}

async fn schema_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.schema_info(&query.id).map(Json).map_err(fail)
}

async fn trait_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.trait_info(&query.id).map(Json).map_err(fail)
}

async fn projection_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.projection_info(&query.id).map(Json).map_err(fail)
}

async fn get_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.get_entity(&id).map(Json).map_err(fail)
}

async fn plugin(
    State(state): State<Arc<NodeState>>,
    Json(body): Json<PluginBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .plugin(&body.source, body.install)
        .map(Json)
        .map_err(fail)
}

fn closed() -> (StatusCode, String) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "library is not open".to_owned(),
    )
}

fn fail(err: LibraryError) -> (StatusCode, String) {
    let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, err.message)
}
