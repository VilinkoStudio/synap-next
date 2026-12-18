//! The one execution mapping from decoded tool arguments to the narrow waist.
//!
//! Every host that owns an opened vault — the node's MCP endpoint and the
//! in-process AI host — decodes the same wire arguments with [`ToolCall::decode`]
//! and runs the same [`run`] mapping. A transport only contributes how a call
//! reaches the process (a protocol listener, a blocking thread) and how the
//! resulting JSON is framed. Success envelopes and error wrapping therefore
//! cannot drift between MCP, FFI and HTTP again.
//!
//! # Deliberately not exposed as tools
//!
//! The catalog is fixed on purpose. These capabilities stay behind the
//! reviewed draft flow or the App surfaces and are *not* reachable by extending
//! this mapping:
//!
//! - **Direct entity delete.** A model deletes only through `draft.batch`
//!   (`{"op":"delete"}`) so the removal is reviewed with the rest of the draft.
//!   There is no `delete` tool and no main-target delete path here.
//! - **View removal / staging.** `stage_remove_view` belongs to the App REST
//!   surface; using it as a tool would publish a draft without the review
//!   token.
//! - **Arbitrary metadata reads.** `schema`, `trait`, `projection`, `view`,
//!   `component` and `plugin_source` lookups stay in `describe`; the tool
//!   surface never grows a second metadata verb.
//! - **Raw `read_group` / watch snapshots.** `query` is the only read window
//!   exposed; watches and multi-query snapshots are transport concerns.
//! - **Plugin source inspection and uninstall.** `plugin` only checks or
//!   installs one source; it never lists the vault's plugin sources.
//!
//! Adding any of these means adding a tool *and* its policy entry, not
//! widening this mapping.

use serde_json::{json, Value};
use synap_surface::{page_limit, DraftCommand, Library, DEFAULT_ROWS_LIMIT, DEFAULT_SEARCH_LIMIT};

use crate::{
    names, AttachArgs, CallArgs, ConstructArgs, DescribeArgs, DraftArgs, GetArgs, PluginArgs,
    QueryArgs, QueryDirection, QueryRange, QueryWindow, QueryWindowKind, SearchArgs, ToolError,
};

/// One decoded tool call, ready to run against a [`Library`].
#[derive(Debug)]
pub enum ToolCall {
    /// Read definitions at main or one draft.
    Describe { draft: Option<String> },
    /// Search indexed user text.
    Search(SearchArgs),
    /// Read one projection window.
    Query(Box<QueryArgs>),
    /// Read one entity.
    Get(GetArgs),
    /// Create an entity.
    Construct(ConstructArgs),
    /// Attach a new provider entity to an existing source entity.
    Attach(AttachArgs),
    /// Call a trait write method.
    Call(CallArgs),
    /// Check, stage or install one plugin.
    Plugin(PluginArgs),
    /// Draft lifecycle.
    Draft(DraftCommand),
}

impl ToolCall {
    /// The catalog name this call decodes from.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            ToolCall::Describe { .. } => names::DESCRIBE,
            ToolCall::Search(_) => names::SEARCH,
            ToolCall::Query(_) => names::QUERY,
            ToolCall::Get(_) => names::GET,
            ToolCall::Construct(_) => names::CONSTRUCT,
            ToolCall::Attach(_) => names::ATTACH,
            ToolCall::Call(_) => names::CALL,
            ToolCall::Plugin(_) => names::PLUGIN,
            ToolCall::Draft(_) => names::DRAFT,
        }
    }

    /// Decode the wire arguments of one catalog tool.
    ///
    /// `status` is not decodeable here: it reports facts about the transport
    /// process (name, data dir, uptime) that a [`Library`] does not own.
    ///
    /// # Errors
    ///
    /// Unknown names, malformed argument objects and invalid draft lifecycle
    /// parameters are [`ToolError`]s so the model can correct itself.
    pub fn decode(name: &str, args: Value) -> Result<Self, ToolError> {
        // Every tool takes a JSON object (or nothing). A string here means the
        // provider could not parse the model's arguments. Say so without
        // echoing arbitrary caller text back into the model or the trace.
        if let Value::String(_) = &args {
            return Err(ToolError::new(format!(
                "arguments for `{name}` are not valid JSON; send one JSON object"
            )));
        }
        if !args.is_object() && !args.is_null() {
            return Err(ToolError::new(format!(
                "arguments for `{name}` must be a JSON object"
            )));
        }
        fn parse<T: serde::de::DeserializeOwned>(args: Value, name: &str) -> Result<T, ToolError> {
            serde_json::from_value(args)
                .map_err(|error| ToolError::new(format!("bad arguments for `{name}`: {error}")))
        }
        Ok(match name {
            names::DESCRIBE => ToolCall::Describe {
                draft: if args.is_null() {
                    None
                } else {
                    parse::<DescribeArgs>(args, name)?.draft
                },
            },
            names::SEARCH => ToolCall::Search(parse(args, name)?),
            names::QUERY => ToolCall::Query(parse(args, name)?),
            names::GET => ToolCall::Get(parse(args, name)?),
            names::CONSTRUCT => ToolCall::Construct(parse(args, name)?),
            names::ATTACH => ToolCall::Attach(parse(args, name)?),
            names::CALL => ToolCall::Call(parse(args, name)?),
            names::PLUGIN => ToolCall::Plugin(parse(args, name)?),
            names::DRAFT => ToolCall::Draft(parse::<DraftArgs>(args, name)?.command()?),
            other => return Err(ToolError::new(format!("unknown tool `{other}`"))),
        })
    }
}

/// Decode `args` for `name` and run the call against `library`.
///
/// The result goes through [`crate::redact::redact_result`] before it is
/// returned, so every host that uses this entry shares the T4 gate.
///
/// # Errors
///
/// Argument decoding and library failures both become [`ToolError`], keeping
/// the library's status, stable code and `committed` flag.
pub fn run(library: &dyn Library, call: ToolCall) -> Result<Value, ToolError> {
    let name = call.name();
    let mut value = dispatch(library, call)?;
    crate::redact::redact_result(name, &mut value);
    Ok(value)
}

/// Same as [`run`], from the wire name and unparsed arguments.
///
/// # Errors
///
/// See [`ToolCall::decode`] and [`run`].
pub fn run_json(library: &dyn Library, name: &str, args: Value) -> Result<Value, ToolError> {
    run(library, ToolCall::decode(name, args)?)
}

fn dispatch(library: &dyn Library, call: ToolCall) -> Result<Value, ToolError> {
    match call {
        ToolCall::Describe { draft } => library
            .metadata(synap_surface::MetadataQuery::Describe, draft.as_deref())
            .map_err(ToolError::from_library),
        ToolCall::Search(args) => {
            let limit =
                page_limit(args.limit, DEFAULT_SEARCH_LIMIT).map_err(ToolError::from_library)?;
            library
                .search(&args.query, limit, args.draft.as_deref())
                .map(Value::Array)
                .map_err(ToolError::from_library)
        }
        ToolCall::Query(args) => query(library, *args),
        ToolCall::Get(args) => get(library, args),
        ToolCall::Construct(args) => {
            let id = library
                .create_in(&args.schema, args.args, args.draft.as_deref())
                .map_err(ToolError::from_library)?;
            Ok(json!({ "id": id }))
        }
        ToolCall::Attach(args) => {
            let id = library
                .attach_in(
                    &args.entity,
                    &args.trait_id,
                    args.schema.as_deref(),
                    args.args,
                    args.draft.as_deref(),
                )
                .map_err(ToolError::from_library)?;
            Ok(json!({ "id": id }))
        }
        ToolCall::Call(args) => {
            library
                .call_in(
                    &args.entity,
                    &args.trait_id,
                    &args.method,
                    args.args,
                    args.draft.as_deref(),
                )
                .map_err(ToolError::from_library)?;
            // Same success shape as the node's REST call: the entity it wrote.
            Ok(json!({ "id": args.entity }))
        }
        ToolCall::Plugin(args) => library
            .plugin(&args.source, args.install, args.draft.as_deref())
            .map_err(ToolError::from_library),
        ToolCall::Draft(command) => library.draft(command).map_err(ToolError::from_library),
    }
}

/// Read one projection. A simple query keeps the legacy covering-value list;
/// a query with an explicit `window` goes through the shared `read_group`
/// snapshot and returns `{snapshot, definition, rows, next}` for one projection.
fn query(library: &dyn Library, args: QueryArgs) -> Result<Value, ToolError> {
    let QueryArgs {
        projection,
        limit,
        key,
        window,
        direction,
        range,
        text_prefix,
        draft,
    } = args;
    let Some(window) = window else {
        if direction.is_some() || range.is_some() || text_prefix.is_some() {
            return Err(ToolError::status(
                400,
                "`direction`, `range`, and `text_prefix` require `window`",
            ));
        }
        return simple_query(library, projection, limit, key, draft).map(Value::Array);
    };

    let queries = build_window_query(
        projection,
        limit,
        key,
        window,
        direction,
        range,
        text_prefix,
    )?;
    // `draft` travels beside the query body, never inside it, and decides
    // which root the whole snapshot is read from.
    let out = match draft.as_deref() {
        Some(draft) => library.read_group_in(queries, Some(draft)),
        None => library.read_group(queries),
    }
    .map_err(ToolError::from_library)?;
    window_result(out)
}

/// Build the single-query `read_group` body for an explicit window query.
/// Validation lives here so a transport calling the node directly rejects the
/// same ambiguous or malformed options as the shared execution mapping.
///
/// # Errors
///
/// A missing window, ambiguous options, or a window shape that does not match
/// its kind is a 400 [`ToolError`].
pub fn window_query(args: QueryArgs) -> Result<Value, ToolError> {
    let QueryArgs {
        projection,
        limit,
        key,
        window,
        direction,
        range,
        text_prefix,
        draft: _,
    } = args;
    let window = window.ok_or_else(|| ToolError::status(400, "`window` is required"))?;
    build_window_query(
        projection,
        limit,
        key,
        window,
        direction,
        range,
        text_prefix,
    )
}

fn build_window_query(
    projection: String,
    limit: Option<usize>,
    key: Option<Value>,
    window: QueryWindow,
    direction: Option<QueryDirection>,
    range: Option<QueryRange>,
    text_prefix: Option<String>,
) -> Result<Value, ToolError> {
    if limit.is_some() {
        return Err(ToolError::status(
            400,
            "`limit` cannot be combined with `window`; set `window.limit` on a page window",
        ));
    }
    if key.is_some() && text_prefix.is_some() {
        return Err(ToolError::status(
            400,
            "`key` and `text_prefix` are mutually exclusive",
        ));
    }
    if range.is_some() && text_prefix.is_some() {
        return Err(ToolError::status(
            400,
            "`range` and `text_prefix` are mutually exclusive",
        ));
    }
    if let Some(range) = &range {
        if range.start >= range.end {
            return Err(ToolError::status(
                400,
                "range.start must be below range.end",
            ));
        }
    }
    let window = validate_window(window)?;
    let mut spec = serde_json::Map::new();
    spec.insert("projection".to_owned(), Value::String(projection));
    spec.insert("prefix".to_owned(), key.unwrap_or(Value::Null));
    spec.insert("window".to_owned(), window);
    if let Some(direction) = direction {
        spec.insert(
            "direction".to_owned(),
            serde_json::to_value(direction).map_err(|err| ToolError::new(err.to_string()))?,
        );
    }
    if let Some(range) = range {
        spec.insert(
            "range".to_owned(),
            serde_json::to_value(range).map_err(|err| ToolError::new(err.to_string()))?,
        );
    }
    if let Some(text_prefix) = text_prefix {
        spec.insert("text_prefix".to_owned(), Value::String(text_prefix));
    }
    Ok(json!({ "q": Value::Object(spec) }))
}

fn simple_query(
    library: &dyn Library,
    projection: String,
    limit: Option<usize>,
    key: Option<Value>,
    draft: Option<String>,
) -> Result<Vec<Value>, ToolError> {
    let limit = match limit {
        Some(0) => 0,
        other => page_limit(other, DEFAULT_ROWS_LIMIT).map_err(ToolError::from_library)?,
    };
    if limit == 0 && draft.is_none() {
        return Ok(Vec::new());
    }
    if draft.is_some() {
        return library
            .rows_in(&projection, key, limit, draft.as_deref())
            .map_err(ToolError::from_library);
    }
    let prefix = key.unwrap_or(Value::Null);
    let queries = json!({
        "q": {
            "projection": projection,
            "prefix": prefix,
            "direction": "forward",
            "window": { "kind": "page", "limit": limit },
        }
    });
    let out = library
        .read_group(queries)
        .map_err(ToolError::from_library)?;
    Ok(out
        .get("results")
        .and_then(|results| results.get("q"))
        .and_then(|query| query.get("rows"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|row| row.get("value").cloned().unwrap_or(Value::Null))
        .collect())
}

fn validate_window(window: QueryWindow) -> Result<Value, ToolError> {
    match window.kind {
        QueryWindowKind::Page => {
            if window.lower.is_some()
                || window.upper.is_some()
                || window.anchor.is_some()
                || window.before.is_some()
            {
                return Err(ToolError::status(
                    400,
                    "`lower`, `upper`, `anchor`, and `before` are not valid on a page window",
                ));
            }
            if let Some(after) = &window.after {
                if !after.is_string() {
                    return Err(ToolError::status(
                        400,
                        "window.after must be a key cursor string on a page window",
                    ));
                }
            }
        }
        QueryWindowKind::Span => {
            if window.limit.is_some()
                || window.after.is_some()
                || window.anchor.is_some()
                || window.before.is_some()
            {
                return Err(ToolError::status(
                    400,
                    "`limit`, `after`, `anchor`, and `before` are not valid on a span window",
                ));
            }
        }
        QueryWindowKind::Around => {
            if window.limit.is_some() || window.lower.is_some() || window.upper.is_some() {
                return Err(ToolError::status(
                    400,
                    "`limit`, `lower`, and `upper` are not valid on an around window",
                ));
            }
            let Some(anchor) = &window.anchor else {
                return Err(ToolError::status(
                    400,
                    "window.anchor is required on an around window",
                ));
            };
            let anchor_ok = match anchor {
                Value::String(text) => !text.is_empty(),
                Value::Object(map) => {
                    map.len() == 1
                        && map
                            .get("$ref")
                            .and_then(Value::as_str)
                            .is_some_and(|id| !id.is_empty())
                }
                _ => false,
            };
            if !anchor_ok {
                return Err(ToolError::status(
                    400,
                    "window.anchor must be a key cursor string or {\"$ref\":\"<uuid>\"}",
                ));
            }
            if let Some(after) = &window.after {
                if after.as_u64().is_none() {
                    return Err(ToolError::status(
                        400,
                        "window.after must be a non-negative integer count on an around window",
                    ));
                }
            }
        }
    }
    serde_json::to_value(&window).map_err(|err| ToolError::new(err.to_string()))
}

fn malformed_window(message: &str) -> ToolError {
    ToolError::status(
        500,
        format!("read_group returned a malformed window result: {message}"),
    )
}

/// Project the shared `read_group` envelope for one projection (`q`) into the
/// window-mode tool shape `{snapshot, definition, rows, next}`.
///
/// # Errors
///
/// A response missing any of those fields, or carrying the wrong JSON type,
/// is a 500 [`ToolError`] rather than a silent empty result.
pub fn window_result(out: Value) -> Result<Value, ToolError> {
    let Value::Object(mut out) = out else {
        return Err(malformed_window("not an object"));
    };
    let snapshot = out
        .remove("snapshot")
        .ok_or_else(|| malformed_window("missing snapshot"))?;
    if !snapshot.is_string() {
        return Err(malformed_window("snapshot is not a string"));
    }
    let results = match out.remove("results") {
        Some(Value::Object(mut results)) => results.remove("q"),
        _ => None,
    }
    .ok_or_else(|| malformed_window("missing results.q"))?;
    let Value::Object(mut result) = results else {
        return Err(malformed_window("results.q is not an object"));
    };
    let definition = result
        .remove("definition")
        .ok_or_else(|| malformed_window("missing definition"))?;
    if !definition.is_string() {
        return Err(malformed_window("definition is not a string"));
    }
    let rows = result
        .remove("rows")
        .ok_or_else(|| malformed_window("missing rows"))?;
    if !rows.is_array() {
        return Err(malformed_window("rows is not an array"));
    }
    let next = result
        .remove("next")
        .ok_or_else(|| malformed_window("missing next"))?;
    if !next.is_null() && !next.is_string() {
        return Err(malformed_window("next is not a cursor string or null"));
    }
    Ok(json!({
        "snapshot": snapshot,
        "definition": definition,
        "rows": rows,
        "next": next,
    }))
}

fn get(library: &dyn Library, args: GetArgs) -> Result<Value, ToolError> {
    let GetArgs {
        entity,
        entities,
        expected_heads,
        draft,
    } = args;
    match (entity, entities) {
        (Some(_), Some(_)) => Err(ToolError::status(
            400,
            "provide either `entity` or `entities`, not both",
        )),
        (None, None) => Err(ToolError::status(400, "`get` needs `entity` or `entities`")),
        (Some(entity), None) => {
            if expected_heads.is_some() {
                return Err(ToolError::status(
                    400,
                    "`expected_heads` requires `entities`",
                ));
            }
            library
                .get_in(&entity, draft.as_deref())
                .map_err(ToolError::from_library)
        }
        (None, Some(entities)) => {
            if entities.is_empty() {
                return Err(ToolError::status(400, "`entities` must not be empty"));
            }
            let expected_heads = expected_heads.unwrap_or_default();
            library
                .get_many(&entities, &expected_heads, draft.as_deref())
                .map_err(ToolError::from_library)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use synap_surface::{LibraryError, MetadataQuery, VaultFacts};

    #[derive(Default)]
    struct RecordingLibrary {
        log: Mutex<Vec<String>>,
    }

    impl RecordingLibrary {
        fn log(&self) -> Vec<String> {
            self.log.lock().expect("lock poisoned").clone()
        }
    }

    impl VaultFacts for RecordingLibrary {
        fn root(&self) -> Result<Option<String>, String> {
            Ok(Some("root".to_owned()))
        }

        fn custody(&self) -> Result<String, String> {
            Ok("embedded".to_owned())
        }
    }

    impl Library for RecordingLibrary {
        fn create_entity(&self, schema: &str, args: Value) -> Result<String, LibraryError> {
            self.create_in(schema, args, None)
        }

        fn delete_in(&self, entity: &str, _: Option<&str>) -> Result<(), LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("delete:{entity}"));
            Ok(())
        }

        fn call_entity(
            &self,
            entity: &str,
            t: &str,
            m: &str,
            args: Value,
        ) -> Result<(), LibraryError> {
            self.call_in(entity, t, m, args, None)
        }

        fn search(
            &self,
            query: &str,
            limit: usize,
            draft: Option<&str>,
        ) -> Result<Vec<Value>, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("search:{query}:{limit}:{draft:?}"));
            Ok(vec![json!({ "query": query, "limit": limit })])
        }

        fn rows(
            &self,
            projection: &str,
            key: Option<Value>,
            limit: usize,
        ) -> Result<Vec<Value>, LibraryError> {
            self.rows_in(projection, key, limit, None)
        }

        fn metadata(
            &self,
            query: MetadataQuery,
            draft: Option<&str>,
        ) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("metadata:{query:?}:{draft:?}"));
            Ok(json!({ "schemas": [] }))
        }

        fn plugin(
            &self,
            _: &str,
            install: bool,
            draft: Option<&str>,
        ) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("plugin:{install}:{draft:?}"));
            Ok(json!({ "checked": !install, "staged_in": draft }))
        }

        fn stage_remove_view(&self, _: &str, _: &str) -> Result<Value, LibraryError> {
            Err(LibraryError::forbidden("not exposed"))
        }

        fn create_in(
            &self,
            schema: &str,
            _: Value,
            draft: Option<&str>,
        ) -> Result<String, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("create:{schema}:{draft:?}"));
            Ok("0193a-new".to_owned())
        }

        fn attach_in(
            &self,
            entity: &str,
            trait_name: &str,
            schema: Option<&str>,
            _: Value,
            draft: Option<&str>,
        ) -> Result<String, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("attach:{entity}:{trait_name}:{schema:?}:{draft:?}"));
            Ok("0193a-attached".to_owned())
        }

        fn call_in(
            &self,
            entity: &str,
            trait_name: &str,
            method: &str,
            _: Value,
            draft: Option<&str>,
        ) -> Result<(), LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("call:{entity}:{trait_name}:{method}:{draft:?}"));
            Ok(())
        }

        fn read_group_in(
            &self,
            queries: Value,
            draft: Option<&str>,
        ) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("read_group:{draft:?}:{queries}"));
            Ok(json!({
                "snapshot": "snap-1",
                "results": { "q": {
                    "definition": "def-1",
                    "rows": [
                        { "key": "key-1", "value": { "id": "row-1" } },
                        { "key": "key-2", "value": { "id": "row-2" } },
                    ],
                    "next": "key-2",
                } }
            }))
        }

        fn rows_in(
            &self,
            projection: &str,
            _: Option<Value>,
            limit: usize,
            draft: Option<&str>,
        ) -> Result<Vec<Value>, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("rows_in:{projection}:{limit}:{draft:?}"));
            Ok(vec![json!({ "row": 1 })])
        }

        fn get_entity(&self, entity: &str) -> Result<Value, LibraryError> {
            self.get_in(entity, None)
        }

        fn get_in(&self, entity: &str, draft: Option<&str>) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("get:{entity}:{draft:?}"));
            Ok(json!({
                "id": entity,
                "schema_id": "synap.settings/model_service@1",
                "fields": { "api_key": "sentinel-secret", "model": "first" },
                "traits": {},
            }))
        }

        fn get_many(
            &self,
            entities: &[String],
            expected_heads: &std::collections::BTreeMap<String, Vec<String>>,
            draft: Option<&str>,
        ) -> Result<Value, LibraryError> {
            self.log.lock().expect("lock poisoned").push(format!(
                "get_many:{entities:?}:{expected_heads:?}:{draft:?}"
            ));
            let results: Vec<Value> = entities
                .iter()
                .map(|id| -> Result<Value, LibraryError> {
                    if let Some(expected) = expected_heads.get(id) {
                        let unchanged = expected.len() == 1 && expected[0] == "head-1";
                        if !unchanged {
                            return Ok(json!({
                                "id": id,
                                "status": "changed",
                                "expected_heads": expected,
                            }));
                        }
                    }
                    Ok(match id.as_str() {
                        "missing" => json!({ "id": id, "status": "missing" }),
                        "broken" => json!({
                            "id": id,
                            "status": "error",
                            "message": "entity could not be read",
                        }),
                        _ => json!({
                            "id": id,
                            "status": "ok",
                            "entity": self.get_in(id, draft)?,
                        }),
                    })
                })
                .collect::<Result<Vec<_>, LibraryError>>()?;
            Ok(json!({
                "snapshot": "snap-1",
                "results": results,
            }))
        }

        fn draft(&self, command: DraftCommand) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("draft:{command:?}"));
            match command {
                DraftCommand::Batch { ops, .. } => {
                    Ok(json!({ "results": [{ "index": 0, "entity": "ent-deleted", "op": ops }] }))
                }
                DraftCommand::ApplyIfCurrent { .. } => Err(LibraryError::main_moved("d1")),
                _ => Ok(json!({ "id": "d1" })),
            }
        }
    }

    fn created() -> Value {
        json!({ "id": "0193a-new" })
    }

    #[test]
    fn construct_and_call_share_one_success_envelope() {
        let library = RecordingLibrary::default();
        let out = run_json(
            &library,
            names::CONSTRUCT,
            json!({ "schema": "mem/note@1", "args": { "title": "x" }, "draft": "d1" }),
        )
        .expect("construct");
        assert_eq!(out, created());

        let out = run_json(
            &library,
            names::ATTACH,
            json!({
                "entity": "0193a-new",
                "trait": "std/Checkable@1",
                "schema": "std/check@1",
                "draft": "d1",
            }),
        )
        .expect("attach");
        assert_eq!(out, json!({ "id": "0193a-attached" }));
        assert!(library.log().iter().any(|line| {
            line == "attach:0193a-new:std/Checkable@1:Some(\"std/check@1\"):Some(\"d1\")"
        }));

        let out = run_json(
            &library,
            names::ATTACH,
            json!({ "entity": "0193a-new", "trait": "std/Checkable@1" }),
        )
        .expect("attach defaults args and omits schema");
        assert_eq!(out, json!({ "id": "0193a-attached" }));
        assert!(library
            .log()
            .iter()
            .any(|line| line == "attach:0193a-new:std/Checkable@1:None:None"));

        // A titled todo is an independent entity made with construct, not an
        // attach provider.
        let out = run_json(
            &library,
            names::CONSTRUCT,
            json!({
                "schema": "synap.workspace/todo@1",
                "args": { "title": "y", "subject": { "$ref": "0193a-new" } },
                "draft": "d1",
            }),
        )
        .expect("construct independent todo");
        assert_eq!(out, created());
        assert!(library
            .log()
            .iter()
            .any(|line| line == "create:synap.workspace/todo@1:Some(\"d1\")"));

        let out = run_json(
            &library,
            names::CALL,
            json!({
                "entity": "0193a-new",
                "trait": "std/Titled@1",
                "method": "set_title",
                "args": { "title": "y" },
                "draft": "d1",
            }),
        )
        .expect("call");
        assert_eq!(out, json!({ "id": "0193a-new" }));
        assert!(library
            .log()
            .iter()
            .any(|line| line == "call:0193a-new:std/Titled@1:set_title:Some(\"d1\")"));
    }

    #[test]
    fn query_uses_one_window_rule_and_reads_main_through_the_shared_snapshot() {
        let library = RecordingLibrary::default();
        let rows = run_json(
            &library,
            names::QUERY,
            json!({ "projection": "mem/recent", "limit": 2 }),
        )
        .expect("main query");
        assert_eq!(rows, json!([{ "id": "row-1" }, { "id": "row-2" }]));
        assert!(
            library
                .log()
                .iter()
                .any(|line| line.starts_with("read_group:")),
            "main reads the shared snapshot, not a second window implementation"
        );

        let rows = run_json(
            &library,
            names::QUERY,
            json!({ "projection": "mem/recent", "limit": 2, "draft": "d1" }),
        )
        .expect("draft query");
        assert_eq!(rows, json!([{ "row": 1 }]));

        assert_eq!(
            run_json(
                &library,
                names::QUERY,
                json!({ "projection": "mem/recent", "limit": 0 }),
            )
            .expect("legacy empty page"),
            json!([])
        );

        let error = run_json(
            &library,
            names::QUERY,
            json!({ "projection": "p", "limit": 1001 }),
        )
        .expect_err("out of range");
        assert_eq!(error.status, Some(400));
    }

    #[test]
    fn batch_delete_and_plugin_install_reach_the_library_unmodified() {
        let library = RecordingLibrary::default();
        let ops = json!([{ "op": "delete", "entity": "ent-1" }]);
        let out = run_json(
            &library,
            names::DRAFT,
            json!({ "action": "batch", "id": "d1", "ops": ops }),
        )
        .expect("batch");
        assert_eq!(out["results"][0]["entity"], "ent-deleted");
        assert!(library
            .log()
            .iter()
            .any(|line| line.contains("delete") && line.contains("ent-1")));

        run_json(
            &library,
            names::PLUGIN,
            json!({ "source": "plugin \"x\" {}", "install": true, "draft": "d1" }),
        )
        .expect("stage plugin");
        let plugin = run_json(
            &library,
            names::PLUGIN,
            json!({ "source": "plugin \"x\" {}", "install": false }),
        )
        .expect("check plugin");
        assert_eq!(plugin["checked"], true);
        assert!(library
            .log()
            .iter()
            .any(|line| line == "plugin:true:Some(\"d1\")"));
    }

    #[test]
    fn review_conflicts_keep_their_status_and_code() {
        let library = RecordingLibrary::default();
        let error = run_json(
            &library,
            names::DRAFT,
            json!({
                "action": "apply",
                "id": "d1",
                "expected_root": "old-root",
                "rebase": false,
            }),
        )
        .expect_err("main moved");
        assert_eq!(error.status, Some(409));
        assert_eq!(error.code, Some(synap_surface::ErrorCode::MainMoved));
    }

    #[test]
    fn results_leave_through_the_redaction_gate() {
        let library = RecordingLibrary::default();
        let out = run_json(&library, names::GET, json!({ "entity": "0193a-set" })).expect("get");
        assert_eq!(out["fields"]["api_key"], crate::redact::REDACTED);
        assert_eq!(out["fields"]["model"], "first");
    }

    #[test]
    fn status_is_not_part_of_the_library_mapping() {
        let error = ToolCall::decode(names::STATUS, json!({})).expect_err("status is transport");
        assert!(error.message.contains("unknown tool"));
    }

    #[test]
    fn query_window_returns_the_shared_snapshot_shape_and_forwards_options() {
        let library = RecordingLibrary::default();
        let out = run_json(
            &library,
            names::QUERY,
            json!({
                "projection": "mem/recent",
                "key": ["fact"],
                "window": { "kind": "around", "anchor": { "$ref": "0193a-anchor" }, "before": 2, "after": 3 },
                "direction": "backward",
                "range": { "start": 10, "end": 20 },
                "draft": "d1",
            }),
        )
        .expect("window query");
        assert_eq!(
            out,
            json!({
                "snapshot": "snap-1",
                "definition": "def-1",
                "rows": [
                    { "key": "key-1", "value": { "id": "row-1" } },
                    { "key": "key-2", "value": { "id": "row-2" } },
                ],
                "next": "key-2",
            })
        );
        let log = library.log();
        let call = log
            .iter()
            .find(|line| line.starts_with("read_group:Some(\"d1\"):"))
            .expect("draft read group");
        assert!(call.contains("\"kind\":\"around\""), "{call}");
        assert!(call.contains("\"$ref\":\"0193a-anchor\""), "{call}");
        assert!(call.contains("\"before\":2"), "{call}");
        assert!(call.contains("\"after\":3"), "{call}");
        assert!(call.contains("\"direction\":\"backward\""), "{call}");
        assert!(
            call.contains("\"range\":{\"start\":10,\"end\":20}"),
            "{call}"
        );
        assert!(call.contains("\"prefix\":[\"fact\"]"), "{call}");
        assert!(
            !call.contains("\"draft\""),
            "draft is out-of-band, never in the query body: {call}"
        );

        let out = run_json(
            &library,
            names::QUERY,
            json!({
                "projection": "mem/recent",
                "window": { "kind": "span", "lower": "lo", "upper": "hi" },
                "text_prefix": "hom",
            }),
        )
        .expect("main span");
        assert_eq!(out["snapshot"], "snap-1");
        assert!(
            library
                .log()
                .iter()
                .any(|line| line.starts_with("read_group:None:")
                    && line.contains("\"kind\":\"span\""))
        );
    }

    #[test]
    fn query_window_rejects_ambiguous_or_malformed_options() {
        let library = RecordingLibrary::default();
        let cases = [
            json!({ "projection": "p", "limit": 2, "window": { "kind": "page", "limit": 2 } }),
            json!({ "projection": "p", "window": { "kind": "page" }, "key": ["a"], "text_prefix": "b" }),
            json!({ "projection": "p", "window": { "kind": "page" }, "range": { "start": 1, "end": 2 }, "text_prefix": "b" }),
            json!({ "projection": "p", "window": { "kind": "page" }, "range": { "start": 2, "end": 2 } }),
            json!({ "projection": "p", "direction": "backward" }),
            json!({ "projection": "p", "range": { "start": 1, "end": 2 } }),
            json!({ "projection": "p", "text_prefix": "x" }),
            json!({ "projection": "p", "window": { "kind": "page", "lower": "x" } }),
            json!({ "projection": "p", "window": { "kind": "span", "after": "x" } }),
            json!({ "projection": "p", "window": { "kind": "around" } }),
            json!({ "projection": "p", "window": { "kind": "around", "anchor": { "id": "x" } } }),
            json!({ "projection": "p", "window": { "kind": "around", "anchor": "k", "after": "2" } }),
            json!({ "projection": "p", "window": { "kind": "page", "bogus": true } }),
            json!({ "projection": "p", "window": { "kind": "sideways" } }),
        ];
        for args in cases {
            let error = run_json(&library, names::QUERY, args.clone())
                .expect_err(&format!("must reject {args}"));
            assert!(
                error.status == Some(400) || error.message.starts_with("bad arguments"),
                "{args}: {error:?}"
            );
        }
        assert!(
            library.log().is_empty(),
            "bad options are rejected before the library"
        );
    }

    #[test]
    fn get_batch_calls_get_many_with_expected_heads_and_draft_and_redacts() {
        let library = RecordingLibrary::default();
        let out = run_json(
            &library,
            names::GET,
            json!({
                "entities": ["0193a-ok", "missing", "broken", "0193a-changed"],
                "expected_heads": { "0193a-changed": ["stale"] },
                "draft": "d1",
            }),
        )
        .expect("batch get");
        assert_eq!(out["snapshot"], "snap-1");
        let results = out["results"].as_array().expect("results");
        assert_eq!(results.len(), 4);
        assert_eq!(results[0]["status"], "ok");
        assert_eq!(
            results[0]["entity"]["fields"]["api_key"],
            crate::redact::REDACTED
        );
        assert_eq!(results[0]["entity"]["fields"]["model"], "first");
        assert_eq!(results[1]["status"], "missing");
        assert_eq!(results[2]["status"], "error");
        assert_eq!(results[3]["status"], "changed");
        assert_eq!(
            results[3]["expected_heads"],
            json!(["stale"]),
            "expected_heads reach get_many"
        );
        assert!(
            !out.to_string().contains("sentinel-secret"),
            "nested batch entities leave through redaction"
        );
        assert!(library.log().iter().any(|line| {
            line == "get_many:[\"0193a-ok\", \"missing\", \"broken\", \"0193a-changed\"]:{\"0193a-changed\": [\"stale\"]}:Some(\"d1\")"
        }));

        let out = run_json(&library, names::GET, json!({ "entities": ["0193a-ok"] }))
            .expect("main batch get");
        assert_eq!(out["results"][0]["status"], "ok");
    }

    #[test]
    fn get_rejects_missing_or_ambiguous_targets_and_options() {
        let library = RecordingLibrary::default();
        for args in [
            json!({}),
            json!({ "entity": "a", "entities": ["b"] }),
            json!({ "entity": "a", "expected_heads": {} }),
            json!({ "entities": [] }),
        ] {
            let error = run_json(&library, names::GET, args.clone())
                .expect_err(&format!("must reject {args}"));
            assert_eq!(error.status, Some(400), "{args}: {error:?}");
        }
        assert!(library.log().is_empty());
    }

    #[test]
    fn window_query_builder_rejects_missing_window_and_moves_spec() {
        let mut args: QueryArgs = serde_json::from_value(json!({
            "projection": "mem/recent",
            "window": { "kind": "page", "limit": 2 },
            "draft": "d1",
        }))
        .expect("query args");
        args.window = None;
        let error = window_query(args).expect_err("window is required");
        assert_eq!(error.status, Some(400));

        let queries = window_query(
            serde_json::from_value(json!({
                "projection": "mem/recent",
                "window": { "kind": "page", "limit": 2, "after": "cursor" },
                "direction": "forward",
                "draft": "d1",
            }))
            .expect("query args"),
        )
        .expect("window queries");
        assert_eq!(
            queries,
            json!({ "q": {
                "projection": "mem/recent",
                "prefix": null,
                "direction": "forward",
                "window": { "kind": "page", "limit": 2, "after": "cursor" },
            } })
        );
        assert!(queries.to_string().find("draft").is_none());
    }

    #[test]
    fn window_result_projects_and_rejects_malformed_envelopes() {
        assert_eq!(
            window_result(json!({
                "snapshot": "snap",
                "results": { "q": {
                    "definition": "def",
                    "rows": [],
                    "next": null,
                } }
            }))
            .expect("valid envelope"),
            json!({
                "snapshot": "snap",
                "definition": "def",
                "rows": [],
                "next": null,
            })
        );
        for bad in [
            json!(null),
            json!({ "results": { "q": { "definition": "d", "rows": [], "next": null } } }),
            json!({ "snapshot": "s", "results": { "q": { "definition": "d", "rows": "x", "next": null } } }),
            json!({ "snapshot": "s", "results": { "q": { "definition": "d", "rows": [], "next": 3 } } }),
        ] {
            let error = window_result(bad.clone()).expect_err(&format!("must reject {bad}"));
            assert_eq!(error.status, Some(500), "{bad}: {error:?}");
        }
    }

    #[test]
    fn arguments_must_be_one_object() {
        for bad in [json!("not json"), json!(3), json!([1, 2])] {
            assert!(ToolCall::decode(names::GET, bad).is_err());
        }
        assert!(ToolCall::decode(names::GET, json!({ "entity": 3 })).is_err());
    }
}
