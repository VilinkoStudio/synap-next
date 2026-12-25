//! 给界面用的资源：读写三件套 + 元数据目录。形状稳定，一次只做一件事。

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use synap_surface::{
    capabilities, draft_target, page_limit, required_draft_id, DraftAction, DraftCommand,
    ErrorCode, LibraryError, MetadataQuery, NodeState, WritingCommand, DEFAULT_CHANGESET_LIMIT,
    DEFAULT_ROWS_LIMIT, DEFAULT_SEARCH_LIMIT,
};

/// One failed App call: the HTTP status plus the same JSON error envelope the
/// WS and FFI surfaces send.
type ApiError = (StatusCode, Json<serde_json::Value>);

pub(crate) fn library_routes() -> Router<Arc<NodeState>> {
    Router::new()
        .route("/v1/entities", post(create_entity))
        .route("/v1/entities/{id}", get(get_entity).delete(delete_entity))
        .route("/v1/entities/{id}/calls", post(call_entity))
        .route("/v1/entities/{id}/attachments", post(attach_entity))
        .route("/v1/search", get(search))
        .route("/v1/rows", get(rows))
        .route("/v1/read", post(read_group))
        .route("/v1/read/entities", post(read_entities))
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
        .route("/v1/writings", post(writing))
        .route("/v1/capabilities", get(capabilities_route))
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
struct AttachBody {
    #[serde(rename = "trait")]
    trait_name: String,
    schema: Option<String>,
    args: Option<serde_json::Value>,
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
    /// Read the same group at one explicit draft root. Missing means main;
    /// an empty or blank id is rejected by the shared target rule.
    draft: Option<String>,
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
    /// The draft root returned by the review that this apply confirms.
    expected_root: Option<String>,
    /// Only reviewers that saw `main_moved` may ask for a replay.
    #[serde(default)]
    rebase: bool,
}

#[derive(Debug, Deserialize)]
struct BatchBody {
    ops: serde_json::Value,
}

/// Only a missing parameter means main. `?draft=` and `?draft=%20` are
/// explicit (invalid) targets: the shared surface rule answers 400 instead of
/// quietly reading or writing main. A valid id is passed through unmodified.
fn draft_of(query: &DraftQuery) -> Result<Option<&str>, LibraryError> {
    draft_target(query.draft.as_deref())
}

async fn create_entity(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<DraftQuery>,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let draft = draft_of(&query).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    let id = library
        .create_in(&body.schema, body.args, draft)
        .map_err(fail)?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))))
}

async fn delete_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<DraftQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let draft = draft_of(&query).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.delete_in(&id, draft).map_err(fail)?;
    Ok(Json(serde_json::json!({ "id": id, "deleted": true })))
}

async fn call_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<DraftQuery>,
    Json(body): Json<CallBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let draft = draft_of(&query).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .call_in(&id, &body.trait_name, &body.method, body.args, draft)
        .map_err(fail)?;
    Ok(Json(serde_json::json!({ "id": id })))
}

async fn attach_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<DraftQuery>,
    Json(body): Json<AttachBody>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let draft = draft_of(&query).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    let args = body.args.unwrap_or_else(|| serde_json::json!({}));
    let attachment = library
        .attach_in(&id, &body.trait_name, body.schema.as_deref(), args, draft)
        .map_err(fail)?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "id": attachment })),
    ))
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
) -> Result<Json<serde_json::Value>, ApiError> {
    let draft = draft_target(query.draft.as_deref()).map_err(fail)?;
    // 缺省 20；0 与 >1000 都是调用错误，不悄悄截断。
    let limit = page_limit(query.limit, DEFAULT_SEARCH_LIMIT).map_err(fail)?;
    let results = state
        .library
        .as_ref()
        .ok_or_else(closed)?
        .search(&query.q, limit, draft)
        .map_err(fail)?;
    Ok(Json(serde_json::json!({ "results": results })))
}

async fn rows(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<RowsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // 兼容形状 `{ "rows": [值…] }` 不变；分页逻辑走同一套 `read_group`，不另维护一套。
    // 目标先校验：空串/纯空白不是 main，也换不来一个空页。
    let draft = draft_target(query.draft.as_deref()).map_err(fail)?;
    // `limit=0` 是唯一的兼容空页；其它值走 surface 的同一张上限表。
    let limit = match query.limit {
        Some(0) => 0,
        other => page_limit(other, DEFAULT_ROWS_LIMIT).map_err(fail)?,
    };
    // 显式草稿仍要走库：未知/空 id 是错误，不是一个空页。
    if limit == 0 && draft.is_none() {
        return Ok(Json(serde_json::json!({ "rows": [] })));
    }
    let prefix = match query.key {
        Some(text) if !text.trim().is_empty() => serde_json::from_str(&text)
            .map_err(|err| fail(LibraryError::invalid(format!("key is not JSON: {err}"))))?,
        _ => serde_json::Value::Null,
    };
    // 草稿读仍走旧的 `rows_in`；main 读走新的整组快照读，保证同一套窗口语义。
    // `?draft=` 已在上面被目标规则拒绝，不会悄悄当 main。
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntityReadBody {
    entities: Vec<String>,
    #[serde(default)]
    expected_heads: std::collections::BTreeMap<String, Vec<String>>,
    draft: Option<String>,
}

async fn read_entities(
    State(state): State<Arc<NodeState>>,
    Json(body): Json<EntityReadBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let draft = draft_target(body.draft.as_deref()).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .get_many(&body.entities, &body.expected_heads, draft)
        .map(Json)
        .map_err(fail)
}

/// 一次性整组快照读。组内所有查询来自同一个 `View`，`snapshot` 标明该状态，
/// 与 `WS /v1/watch` 首帧同形；`draft` 缺省才是 main。
async fn read_group(
    State(state): State<Arc<NodeState>>,
    Json(body): Json<ReadBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // 目标先解析：空串/纯空白是调用错误，不是更小的请求。
    let draft = draft_target(body.draft.as_deref()).map_err(fail)?;
    let request_bytes = serde_json::to_vec(&body.queries)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    if request_bytes > 64 * 1024 {
        return Err(fail(LibraryError::coded(
            413,
            ErrorCode::QueryTooLarge,
            "request exceeds 64 KiB",
        )));
    }
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .read_group_in(body.queries, draft)
        .map(Json)
        .map_err(fail)
}

async fn describe(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<DraftQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    metadata(&state, MetadataQuery::Describe, query.draft.as_deref())
}

/// UI 的启动目录：轻量清单，不带写作指南。
async fn catalog(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<DraftQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    metadata(&state, MetadataQuery::Catalog, query.draft.as_deref())
}

async fn schema_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    metadata(
        &state,
        MetadataQuery::Schema(query.id),
        query.draft.as_deref(),
    )
}

async fn trait_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    metadata(
        &state,
        MetadataQuery::Trait(query.id),
        query.draft.as_deref(),
    )
}

async fn projection_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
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
) -> Result<Json<serde_json::Value>, ApiError> {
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
) -> Result<Json<serde_json::Value>, ApiError> {
    let draft = draft_target(draft).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.metadata(query, draft).map(Json).map_err(fail)
}

async fn get_entity(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<DraftQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let draft = draft_of(&query).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.get_in(&id, draft).map(Json).map_err(fail)
}

async fn component_info(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    metadata(
        &state,
        MetadataQuery::Component(query.id),
        query.draft.as_deref(),
    )
}

async fn plugin_source(
    State(state): State<Arc<NodeState>>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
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
) -> Result<Json<serde_json::Value>, ApiError> {
    let draft = required_draft_id(Some(&draft)).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .stage_remove_view(draft, &query.id)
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
) -> Result<Json<serde_json::Value>, ApiError> {
    let draft = draft_of(&query).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    library
        .plugin(&body.source, body.install, draft)
        .map(Json)
        .map_err(fail)
}

async fn list_drafts(
    State(state): State<Arc<NodeState>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    draft(&state, DraftCommand::List).map(Json).map_err(fail)
}

async fn open_draft(
    State(state): State<Arc<NodeState>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    draft(&state, DraftCommand::Open).map(Json).map_err(fail)
}

async fn changeset(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Query(query): Query<LimitQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = required_draft_id(Some(&id)).map_err(fail)?;
    draft(
        &state,
        DraftCommand::Changeset {
            id: id.to_owned(),
            limit: query.limit.unwrap_or(DEFAULT_CHANGESET_LIMIT),
        },
    )
    .map(Json)
    .map_err(fail)
}

async fn discard_draft(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = required_draft_id(Some(&id)).map_err(fail)?;
    draft(&state, DraftCommand::Discard { id: id.to_owned() })
        .map(Json)
        .map_err(fail)
}

async fn undo_draft(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Json(body): Json<UndoBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = required_draft_id(Some(&id)).map_err(fail)?;
    draft(
        &state,
        DraftCommand::Undo {
            id: id.to_owned(),
            n: body.n,
        },
    )
    .map(Json)
    .map_err(fail)
}

async fn apply_draft(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Json(body): Json<ApplyBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = required_draft_id(Some(&id)).map_err(fail)?;
    // Publishing always confirms a review. Without the reviewed root there is
    // nothing to compare, so an old caller is rejected instead of silently
    // publishing whatever the draft contains now. The rule lives in the
    // shared command builder, not in this handler.
    let command = DraftCommand::from_parts(
        DraftAction::Apply,
        Some(id),
        None,
        body.rebase,
        DEFAULT_CHANGESET_LIMIT,
        body.expected_root.as_deref(),
        None,
    )
    .map_err(fail)?;
    draft(&state, command).map(Json).map_err(fail)
}

async fn draft_batch(
    State(state): State<Arc<NodeState>>,
    Path(id): Path<String>,
    Json(body): Json<BatchBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = required_draft_id(Some(&id)).map_err(fail)?;
    draft(
        &state,
        DraftCommand::Batch {
            id: id.to_owned(),
            ops: body.ops,
        },
    )
    .map(Json)
    .map_err(fail)
}

fn draft(state: &NodeState, command: DraftCommand) -> Result<serde_json::Value, LibraryError> {
    let library = state.library.as_ref().ok_or_else(LibraryError::not_open)?;
    library.draft(command)
}

async fn writing(
    State(state): State<Arc<NodeState>>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let command = WritingCommand::parse(body).map_err(fail)?;
    let library = state.library.as_ref().ok_or_else(closed)?;
    library.writing(command).map(Json).map_err(fail)
}

async fn capabilities_route() -> Json<serde_json::Value> {
    Json(capabilities())
}

fn closed() -> ApiError {
    fail(LibraryError::not_open())
}

/// One failure, one envelope: the code and flags come from the error itself,
/// never from the status.
fn fail(err: LibraryError) -> ApiError {
    let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(err.to_json()))
}
