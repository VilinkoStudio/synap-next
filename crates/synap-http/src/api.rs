//! 给界面用的资源：读写三件套 + 元数据目录。形状稳定，一次只做一件事。

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use synap_surface::{DraftCommand, LibraryError, MetadataQuery, NodeState};

pub(crate) fn library_routes() -> Router<Arc<NodeState>> {
    Router::new()
        .route("/v1/entities", post(create_entity))
        .route("/v1/entities/{id}", get(get_entity).delete(delete_entity))
        .route("/v1/entities/{id}/calls", post(call_entity))
        .route("/v1/search", get(search))
        .route("/v1/rows", get(rows))
        .route("/v1/read", post(read_group))
        .route("/v1/watch", get(crate::watch::ws_handler))
        .route("/v1/describe", get(describe))
        .route("/v1/catalog", get(catalog))
        .route("/v1/schemas", get(schema_info))
        .route("/v1/traits", get(trait_info))
        .route("/v1/projections", get(projection_info))
        .route("/v1/components", get(component_info))
        .route("/v1/views", get(view_info))
        .route("/v1/plugins", post(plugin).get(plugin_source))
        .route("/v1/drafts/{id}/views", axum::routing::delete(remove_view))
        .route("/v1/drafts", get(list_drafts).post(open_draft))
        .route("/v1/drafts/{id}", get(changeset).delete(discard_draft))
        .route("/v1/drafts/{id}/undo", post(undo_draft))
        .route("/v1/drafts/{id}/apply", post(apply_draft))
        .route("/v1/drafts/{id}/batch", post(draft_batch))
}

/// 单项元数据查询：`?id=ns/name@major`（投影用名字）。
#[derive(Debug, Deserialize)]
struct InfoQuery {
    id: String,
    draft: Option<String>,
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
    draft: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReadBody {
    queries: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct PluginBody {
    source: String,
    #[serde(default)]
    install: bool,
}

#[derive(Debug, Default, Deserialize)]
struct DraftQuery {
    draft: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct UndoBody {
    #[serde(default)]
    n: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct ApplyBody {
    expected_root: Option<String>,
    #[serde(default = "yes")]
    rebase: bool,
}

#[derive(Debug, Deserialize)]
struct BatchBody {
    ops: serde_json::Value,
}

fn yes() -> bool {
    true
}

/// `?draft=` is an explicit (invalid) target, not a request for main: the
/// empty string reaches the library, which answers 400. Only a missing
/// parameter means main.
fn draft_of(query: &DraftQuery) -> Option<&str> {
    query.draft.as_deref()
}

async fn create_entity(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<DraftQuery>,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<serde_json::Value>), (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    let id = library
        .create_in(&body.schema, body.args, draft_of(&query))
        .map_err(fail)?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))))
}

async fn delete_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<DraftQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.delete_in(&id, draft_of(&query)).map_err(fail)?;
    Ok(Json(serde_json::json!({ "id": id, "deleted": true })))
}

async fn call_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<DraftQuery>,
    Json(body): Json<CallBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .call_in(
            &id,
            &body.trait_name,
            &body.method,
            body.args,
            draft_of(&query),
        )
        .map_err(fail)?;
    Ok(Json(serde_json::json!({ "id": id })))
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
    draft: Option<String>,
}

async fn search(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let results = state
        .library
        .as_ref()
        .ok_or_else(closed)?
        .search(&query.q, query.limit.unwrap_or(20), query.draft.as_deref())
        .map_err(fail)?;
    Ok(Json(serde_json::json!({ "results": results })))
}

async fn rows(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<RowsQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    // 兼容形状 `{ "rows": [值…] }` 不变；分页逻辑走同一套 `read_group`，不另维护一套。
    let limit = query.limit.unwrap_or(50);
    if limit > 1000 {
        return Err((
            StatusCode::BAD_REQUEST,
            "limit must be at most 1000".to_owned(),
        ));
    }
    // 兼容旧语义：`limit=0` 返回空页，不进新的窗口校验（新接口要求 limit>=1）。
    // 显式草稿仍要走库：未知/空 id 是错误，不是一个空页。
    if limit == 0 && query.draft.is_none() {
        return Ok(Json(serde_json::json!({ "rows": [] })));
    }
    let prefix = match query.key {
        Some(text) if !text.trim().is_empty() => serde_json::from_str(&text)
            .map_err(|err| (StatusCode::BAD_REQUEST, format!("key is not JSON: {err}")))?,
        _ => serde_json::Value::Null,
    };
    // 草稿读仍走旧的 `rows_in`；main 读走新的整组快照读，保证同一套窗口语义。
    // `?draft=` 是显式写错的目标，交给库报 400，不在这里悄悄当 main。
    let draft = query.draft.as_deref();
    if draft.is_some() {
        let key = if prefix.is_null() { None } else { Some(prefix) };
        let rows = state
            .library
            .as_ref()
            .ok_or_else(closed)?
            .rows_in(&query.projection, key, limit, draft)
            .map_err(fail)?;
        return Ok(Json(serde_json::json!({ "rows": rows })));
    }
    let queries = serde_json::json!({
        "q": {
            "projection": query.projection,
            "prefix": prefix,
            "direction": "forward",
            "window": { "kind": "page", "limit": limit },
        }
    });
    let library = state.library.as_ref().ok_or_else(closed)?;
    let out = library.read_group(queries).map_err(fail)?;
    let rows = out
        .get("results")
        .and_then(|r| r.get("q"))
        .and_then(|q| q.get("rows"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|row| row.get("value").cloned().unwrap_or(serde_json::Value::Null))
        .collect::<Vec<_>>();
    Ok(Json(serde_json::json!({ "rows": rows })))
}

/// 一次性整组快照读。组内所有查询来自同一个 `View`，`snapshot` 标明该状态。
/// 错误形状统一为 `{"error":{"code","message"}}`。
async fn read_group(
    State(state): State<Arc<NodeState>>,
    Json(body): Json<ReadBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let request_bytes = serde_json::to_vec(&body.queries)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    if request_bytes > 64 * 1024 {
        return Err(group_fail(413, "request exceeds 64 KiB"));
    }
    let library = state
        .library
        .as_ref()
        .ok_or_else(|| group_fail(503, "library is not open"))?;
    library
        .read_group(body.queries)
        .map(Json)
        .map_err(|err| group_fail(err.status, err.message))
}

fn group_fail(status: u16, message: impl Into<String>) -> (StatusCode, Json<serde_json::Value>) {
    let code = crate::watch::code_of(status);
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        Json(serde_json::json!({ "error": { "code": code, "message": message.into() } })),
    )
}

async fn describe(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<DraftQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    metadata(&state, MetadataQuery::Describe, query.draft.as_deref())
}

/// UI 的启动目录：轻量清单，不带写作指南。
async fn catalog(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<DraftQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    metadata(&state, MetadataQuery::Catalog, query.draft.as_deref())
}

async fn schema_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    metadata(
        &state,
        MetadataQuery::Schema(query.id),
        query.draft.as_deref(),
    )
}

async fn trait_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    metadata(
        &state,
        MetadataQuery::Trait(query.id),
        query.draft.as_deref(),
    )
}

async fn projection_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    metadata(
        &state,
        MetadataQuery::Projection(query.id),
        query.draft.as_deref(),
    )
}

/// 单条声明式视图的完整定义（含规范化 `render` AST）。
async fn view_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    metadata(
        &state,
        MetadataQuery::View(query.id),
        query.draft.as_deref(),
    )
}

fn metadata(
    state: &NodeState,
    query: MetadataQuery,
    draft: Option<&str>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.metadata(query, draft).map(Json).map_err(fail)
}

async fn get_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<DraftQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .get_in(&id, draft_of(&query))
        .map(Json)
        .map_err(fail)
}

async fn component_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    metadata(
        &state,
        MetadataQuery::Component(query.id),
        query.draft.as_deref(),
    )
}

async fn plugin_source(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    metadata(
        &state,
        MetadataQuery::PluginSource(query.id),
        query.draft.as_deref(),
    )
}

async fn remove_view(
    State(state): State<Arc<NodeState>>,
    Path(draft): Path<String>,
    Query(query): Query<ViewToRemove>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .stage_remove_view(&draft, &query.id)
        .map(Json)
        .map_err(fail)
}

#[derive(Deserialize)]
struct ViewToRemove {
    id: String,
}

async fn plugin(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<DraftQuery>,
    Json(body): Json<PluginBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .plugin(&body.source, body.install, draft_of(&query))
        .map(Json)
        .map_err(fail)
}

async fn list_drafts(
    State(state): State<Arc<NodeState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    draft(&state, DraftCommand::List).map(Json).map_err(fail)
}

async fn open_draft(
    State(state): State<Arc<NodeState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    draft(&state, DraftCommand::Open).map(Json).map_err(fail)
}

async fn changeset(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<LimitQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    draft(
        &state,
        DraftCommand::Changeset {
            id,
            limit: query.limit.unwrap_or(20),
        },
    )
    .map(Json)
    .map_err(fail)
}

async fn discard_draft(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    draft(&state, DraftCommand::Discard { id })
        .map(Json)
        .map_err(fail)
}

async fn undo_draft(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Json(body): Json<UndoBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    draft(&state, DraftCommand::Undo { id, n: body.n })
        .map(Json)
        .map_err(fail)
}

async fn apply_draft(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Json(body): Json<ApplyBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    draft(
        &state,
        match body.expected_root {
            Some(root) => DraftCommand::ApplyIfCurrent {
                id,
                rebase: body.rebase,
                root,
            },
            None => DraftCommand::Apply {
                id,
                rebase: body.rebase,
            },
        },
    )
    .map(Json)
    .map_err(fail)
}

async fn draft_batch(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Json(body): Json<BatchBody>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    draft(&state, DraftCommand::Batch { id, ops: body.ops })
        .map(Json)
        .map_err(fail)
}

fn draft(state: &NodeState, command: DraftCommand) -> Result<serde_json::Value, LibraryError> {
    let library = state.library.as_ref().ok_or_else(|| LibraryError {
        status: 503,
        message: "library is not open".to_owned(),
    })?;
    library.draft(command)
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
