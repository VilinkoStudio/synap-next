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
    QueryArgs, SearchArgs, ToolError,
};

/// One decoded tool call, ready to run against a [`Library`].
#[derive(Debug)]
pub enum ToolCall {
    /// Read definitions at main or one draft.
    Describe { draft: Option<String> },
    /// Search indexed user text.
    Search(SearchArgs),
    /// Read one projection window.
    Query(QueryArgs),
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
        ToolCall::Query(args) => query(library, args).map(Value::Array),
        ToolCall::Get(args) => library
            .get_in(&args.entity, args.draft.as_deref())
            .map_err(ToolError::from_library),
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

/// One query window, read exactly the way the node's rows route reads it: a
/// draft uses `rows_in`; main goes through the shared `read_group` snapshot and
/// takes each row's covering value. `limit = 0` on main is the one legacy
/// empty-page request; every other limit goes through [`page_limit`].
fn query(library: &dyn Library, args: QueryArgs) -> Result<Vec<Value>, ToolError> {
    let QueryArgs {
        projection,
        limit,
        key,
        draft,
    } = args;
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

        fn read_group_in(&self, queries: Value, _: Option<&str>) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("read_group:{queries}"));
            Ok(json!({ "results": { "q": { "rows": [
                { "value": { "id": "row-1" } },
                { "value": { "id": "row-2" } },
            ] } } }))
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
    fn arguments_must_be_one_object() {
        for bad in [json!("not json"), json!(3), json!([1, 2])] {
            assert!(ToolCall::decode(names::GET, bad).is_err());
        }
        assert!(ToolCall::decode(names::GET, json!({ "entity": 3 })).is_err());
    }
}
