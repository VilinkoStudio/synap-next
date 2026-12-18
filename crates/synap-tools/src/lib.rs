//! The tool surface Synap exposes to agents.
//!
//! One catalog serves every caller: the node's MCP endpoint, the host's AI
//! panel (through FFI), and the evaluation agent in `synap-eval`. The catalog
//! is deliberately small and fixed; capabilities are discovered through
//! `describe`, not by adding tools.
//!
//! This crate has no runtime, storage or transport dependency. Implementations
//! map the trait onto the narrow waist (`get` / `range` / `dispatch`).

use async_trait::async_trait;
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use synap_surface::{DraftAction, DraftCommand, ErrorCode, LibraryError, DEFAULT_CHANGESET_LIMIT};

pub mod execute;
pub mod redact;

/// Tool names. Keep in sync with `specs()`.
pub mod names {
    pub const STATUS: &str = "status";
    pub const DESCRIBE: &str = "describe";
    pub const SEARCH: &str = "search";
    pub const QUERY: &str = "query";
    pub const GET: &str = "get";
    pub const CONSTRUCT: &str = "construct";
    pub const ATTACH: &str = "attach";
    pub const CALL: &str = "call";
    pub const PLUGIN: &str = "plugin";
    pub const DRAFT: &str = "draft";
}

/// Tool descriptions. One copy, used by the catalog and by the node's MCP
/// endpoint so external agents and `synap-eval` see the same wording.
pub mod descriptions {
    /// `describe`.
    pub const DESCRIBE: &str = "Start here. Everything the vault at one explicit target knows: plugins, schemas (fields, components, traits, constructor arguments, attach entry declarations under construct.entry such as provides/subject/requires, entity counts), traits (read shape, write methods), projections, current issues, and a short guide to writing plugins. Pass `draft` to read that draft; omit it for main.";
    /// `get`.
    pub const GET: &str =
        "One entity: schema, flat fields, the value of every trait it has, and recent history.";
    /// `search`.
    pub const SEARCH: &str = "Local search on main or a draft. All query terms must match the same entity, possibly in different passages. BM25 ranking with a title boost. No model calls.";
    /// Node-only MCP experiment, not part of the in-process agent's catalog.
    pub const RECALL: &str = "Find related evidence by query OR source UUID on one snapshot. Returns passages with version and discovery path, not an answer. Read only; re-read evidence in a draft before editing. Local unless decision=true explicitly permits sending the question, evidence and candidate text to the decision service on main or the node override. Drafts cannot change the destination.";
    /// `query`.
    pub const QUERY: &str = "Rows of a projection in key order, optionally restricted to a sort-key prefix. Each row is the projection's covering value.";
    /// `construct`.
    pub const CONSTRUCT: &str = "Create an entity of a schema. Returns its id. Call `describe` first to see the schema's constructor arguments. Use this for independent entities, including titled ones that may optionally reference a source.";
    /// `attach`.
    pub const ATTACH: &str = "Attach a new capability entity B to an existing source A through a declared provider trait. Creates an independent entity B whose trait points at A and returns B's id; A is not modified. Call `describe` first and find a schema whose `construct.entry.provides` names the trait; its `entry.subject` argument is bound by attach, so never pass the source in `args`. `entry.requires`, when present, is a trait A must expose. Pass `schema` to choose among multiple providers or whenever policy requires an explicit schema (restricted modes refuse an omitted schema). Do not use attach to add members to `std/Context@1`: call `std/Context@1.add_member` on the context entity instead.";
    /// `call`.
    pub const CALL: &str =
        "Change an entity through a trait's write method. The only way to edit data.";
    /// `plugin`.
    pub const PLUGIN: &str = "Check or install one plugin. Without install, check it in a throwaway draft and return the changeset; the draft you name is untouched. With install and a draft id, stage the definitions in that draft only, returning its changeset so you can apply later. With install and no draft, check, install and apply; main is unchanged if anything fails.";
    /// `draft`.
    pub const DRAFT: &str = "Draft lifecycle. `open` returns an id; `list` lists open ids. `changeset`, `undo`, `apply`, `discard` and `batch` act only on the `id` you name, never on a session current draft. `apply` always confirms a review: pass the `expected_root` returned by `changeset`; set `rebase` only when that changeset reported `main_moved`. An `applied: false` warning is not a publish. `batch` writes an ordered `construct`/`attach`/`call`/`delete` list atomically as one step, and a delete op is {\"op\":\"delete\",\"entity\":\"<id>\"}. An attach step is {\"op\":\"attach\",\"entity\":\"<id>\",\"trait\":\"ns/Trait@1\",\"schema\"?:\"ns/provider@1\",\"args\"?:{...}}; `schema` names the declared provider schema (required when policy restricts schemas), and the host binds `entry.subject`, so omit it from `args`. Later steps bind earlier results with `{\"$batch\": name}`.";
    /// `status`.
    pub const STATUS: &str = "Node status: server name, version, data dir, uptime, open vault.";
}

/// A tool failure. `status` is the transport status when one exists.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    /// HTTP-like status, when the failure came from a transport.
    pub status: Option<u16>,
    /// The stable code the library reported, when it had one.
    pub code: Option<ErrorCode>,
    /// The write reached the vault even though the call reports an error.
    pub committed: bool,
    /// What went wrong, in the caller's terms.
    pub message: String,
}

impl ToolError {
    /// A failure without a transport status.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            status: None,
            code: None,
            committed: false,
            message: message.into(),
        }
    }

    /// A failure with an HTTP status and its default code.
    pub fn status(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            code: Some(ErrorCode::from_status(status)),
            committed: false,
            message: message.into(),
        }
    }

    /// A failure produced by the library: keep its code and committed flag.
    pub fn from_library(err: LibraryError) -> Self {
        Self {
            status: Some(err.status),
            code: Some(err.code),
            committed: err.committed,
            message: err.message,
        }
    }
}

/// Arguments of `status`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct StatusArgs {}

/// Arguments of `describe`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DescribeArgs {
    /// Read this draft instead of main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

/// Arguments of `search`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SearchArgs {
    pub query: String,
    pub limit: Option<usize>,
    pub draft: Option<String>,
}

/// Arguments of the node's read-only MCP retrieval experiment.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecallArgs {
    /// A question, mutually exclusive with source.
    pub query: Option<String>,
    /// Use this entity's indexed passages as seeds; omit query.
    pub source: Option<String>,
    /// Read only this draft instead of main.
    pub draft: Option<String>,
    /// Entity UUIDs to exclude from seeds, paths, model inputs and results (at most 64).
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Return 1 to 20 passages. Defaults to 8.
    pub limit: Option<usize>,
    /// Permit sending this request's evidence to the saved decision service or node override.
    #[serde(default)]
    pub decision: bool,
}

/// Arguments of `query`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct QueryArgs {
    /// Projection name, as listed by `describe`.
    pub projection: String,
    /// Max rows. Defaults to 50; values above 1000 are an error, not a clamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Optional sort-key prefix: a JSON array of scalars, e.g. `["fact"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Value>,
    /// Operate on this draft instead of main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

/// Arguments of `get`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GetArgs {
    /// Entity id (UUIDv7).
    pub entity: String,
    /// Operate on this draft instead of main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// Arguments of `construct`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ConstructArgs {
    /// Schema id with major, e.g. `mem/note@1`.
    pub schema: String,
    /// Constructor arguments, validated by the schema's `args` declaration.
    #[serde(default = "empty_object")]
    pub args: Value,
    /// Operate on this draft instead of main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

/// Arguments of `attach`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AttachArgs {
    /// Existing source entity id (UUIDv7). It is not modified.
    pub entity: String,
    /// Trait id with major that the new entity provides, e.g. `std/Checkable@1`.
    #[serde(rename = "trait")]
    pub trait_id: String,
    /// Optional provider schema id with major, e.g. `std/check@1`, used only
    /// to disambiguate among eligible providers or when policy requires it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Constructor arguments, validated by the provider schema's `args`
    /// declaration. The host binds the declared `entry.subject` argument from
    /// `entity`, so omit it here.
    #[serde(default = "empty_object")]
    pub args: Value,
    /// Operate on this draft instead of main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

/// Arguments of `call`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CallArgs {
    /// Entity id (UUIDv7).
    pub entity: String,
    /// Trait id with major, e.g. `std/Titled@1`.
    #[serde(rename = "trait")]
    pub trait_id: String,
    /// Write method declared by the trait.
    pub method: String,
    /// Method arguments.
    #[serde(default = "empty_object")]
    pub args: Value,
    /// Operate on this draft instead of main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

/// Arguments of `plugin`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginArgs {
    /// Full Lua source of one plugin.
    pub source: String,
    /// `false` only checks the source; `true` installs it when the check passes.
    #[serde(default)]
    pub install: bool,
    /// Operate on this draft instead of main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

/// Arguments of `draft`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DraftArgs {
    /// The lifecycle action: `open`, `list`, `changeset`, `undo`, `apply`,
    /// `discard`, or `batch`. The allowed strings are published in this
    /// schema from [`DraftAction::ALL`].
    #[schemars(schema_with = "draft_action_schema")]
    pub action: DraftAction,
    /// Draft id. Not used by `open` and `list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Steps to undo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    /// When main moved, replay if true. False refuses. Only a caller that saw
    /// `main_moved` in the reviewed changeset may set this.
    #[serde(default = "default_rebase")]
    pub rebase: bool,
    /// The draft root returned by the review. Required by `apply`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_root: Option<String>,
    /// How many entity samples the changeset includes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Batch operations for action `batch`. `construct` and `attach` steps can
    /// `bind` a name; later steps reference it with `{"$batch": name}`, which
    /// resolves to the created entity's id string (use `synap.ref` in Lua to
    /// reference it). An attach step omits the bound `entry.subject` from
    /// `args`; `schema` selects the provider schema explicitly when needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ops: Option<Value>,
}

fn default_rebase() -> bool {
    true
}

/// The `action` property: one string out of the canonical lifecycle list.
fn draft_action_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let allowed: Vec<Value> = DraftAction::ALL
        .iter()
        .map(|action| Value::String(action.as_str().to_owned()))
        .collect();
    schemars::json_schema!({ "type": "string", "enum": allowed })
}

impl DraftArgs {
    /// Validate these arguments into the one lifecycle command every host runs.
    ///
    /// The action vocabulary and the id requirements live in
    /// [`DraftCommand::from_parts`], so this adds no second rule table.
    pub fn command(&self) -> Result<DraftCommand, ToolError> {
        DraftCommand::from_parts(
            self.action,
            self.id.as_deref(),
            self.n,
            self.rebase,
            self.limit.unwrap_or(DEFAULT_CHANGESET_LIMIT),
            self.expected_root.as_deref(),
            self.ops.clone(),
        )
        .map_err(ToolError::from_library)
    }
}

/// One tool as the model sees it.
#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    /// Tool name.
    pub name: String,
    /// What the tool does, for the model.
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

/// Every tool, in a stable order.
pub fn specs() -> Vec<ToolSpec> {
    fn spec<T: JsonSchema>(name: &str, description: &str) -> ToolSpec {
        let parameters =
            serde_json::to_value(schema_for!(T)).expect("argument schema serializes to JSON");
        ToolSpec {
            name: name.to_owned(),
            description: description.to_owned(),
            parameters,
        }
    }
    vec![
        spec::<StatusArgs>(names::STATUS, descriptions::STATUS),
        spec::<DescribeArgs>(names::DESCRIBE, descriptions::DESCRIBE),
        spec::<SearchArgs>(names::SEARCH, descriptions::SEARCH),
        spec::<QueryArgs>(names::QUERY, descriptions::QUERY),
        spec::<GetArgs>(names::GET, descriptions::GET),
        spec::<ConstructArgs>(names::CONSTRUCT, descriptions::CONSTRUCT),
        spec::<AttachArgs>(names::ATTACH, descriptions::ATTACH),
        spec::<CallArgs>(names::CALL, descriptions::CALL),
        spec::<PluginArgs>(names::PLUGIN, descriptions::PLUGIN),
        spec::<DraftArgs>(names::DRAFT, descriptions::DRAFT),
    ]
}

/// The narrow waist an agent talks to. Implementations live where the kernel
/// does: in-process for a host, over HTTP for the node and the reference agent.
#[async_trait]
pub trait ToolHost: Send + Sync {
    /// Node status.
    async fn status(&self) -> Result<Value, ToolError>;
    /// The vault's definitions and counts.
    async fn describe(&self) -> Result<Value, ToolError>;
    /// The same summary, read from `draft`'s root. `None` is main.
    ///
    /// Hosts that cannot see drafts keep the default: main works, a draft is
    /// a tool error rather than a silent fallback to main.
    async fn describe_in(&self, draft: Option<&str>) -> Result<Value, ToolError> {
        match draft {
            None => self.describe().await,
            Some(_) => Err(ToolError::new("this host cannot describe a draft")),
        }
    }
    /// Search indexed user text.
    async fn search(&self, _args: SearchArgs) -> Result<Value, ToolError> {
        Err(ToolError::new("search is unavailable on this host"))
    }
    /// Read a projection.
    async fn query(&self, args: QueryArgs) -> Result<Value, ToolError>;
    /// One entity.
    async fn get(&self, args: GetArgs) -> Result<Value, ToolError>;
    /// Construct an entity.
    async fn construct(&self, args: ConstructArgs) -> Result<Value, ToolError>;
    /// Attach a new provider entity to an existing source entity.
    async fn attach(&self, args: AttachArgs) -> Result<Value, ToolError>;
    /// Call a trait's write method.
    async fn call(&self, args: CallArgs) -> Result<Value, ToolError>;
    /// Check or install a plugin.
    async fn plugin(&self, args: PluginArgs) -> Result<Value, ToolError>;
    /// Draft lifecycle: open, list, changeset, undo, apply, discard, batch.
    async fn draft(&self, command: DraftCommand) -> Result<Value, ToolError> {
        let _ = command;
        Err(ToolError::new("this host has no draft tool"))
    }

    /// Parse `args` for `name` and run it. Unknown names and bad arguments are
    /// reported as tool errors so the model can correct itself.
    ///
    /// Argument decoding lives in [`execute::ToolCall::decode`], the same entry
    /// the in-process and MCP hosts use. This method only routes a decoded call
    /// to the overridable per-tool hooks (which is where policy decorators
    /// hook in).
    async fn dispatch(&self, name: &str, args: Value) -> Result<Value, ToolError> {
        fn no_args(args: &Value, name: &str) -> Result<(), ToolError> {
            if args.as_object().is_some_and(|map| !map.is_empty()) {
                return Err(ToolError::new(format!("`{name}` takes no arguments")));
            }
            Ok(())
        }
        let result = match name {
            names::STATUS => {
                no_args(&args, name)?;
                self.status().await
            }
            other => match execute::ToolCall::decode(other, args)? {
                execute::ToolCall::Describe { draft } => self.describe_in(draft.as_deref()).await,
                execute::ToolCall::Search(parsed) => self.search(parsed).await,
                execute::ToolCall::Query(parsed) => self.query(parsed).await,
                execute::ToolCall::Get(parsed) => self.get(parsed).await,
                execute::ToolCall::Construct(parsed) => self.construct(parsed).await,
                execute::ToolCall::Attach(parsed) => self.attach(parsed).await,
                execute::ToolCall::Call(parsed) => self.call(parsed).await,
                execute::ToolCall::Plugin(parsed) => self.plugin(parsed).await,
                execute::ToolCall::Draft(command) => self.draft(command).await,
            },
        };
        // One gate for every transport: project the value while it is still
        // structured, before any host serializes, previews or truncates it.
        let mut value = result?;
        redact::redact_result(name, &mut value);
        Ok(value)
    }
}

/// A compact JSON view used in traces and tool messages.
pub fn value_preview(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| json!({"error": "unserializable"}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_names_are_unique_and_complete() {
        let specs = specs();
        let names: Vec<_> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                names::STATUS,
                names::DESCRIBE,
                names::SEARCH,
                names::QUERY,
                names::GET,
                names::CONSTRUCT,
                names::ATTACH,
                names::CALL,
                names::PLUGIN,
                names::DRAFT,
            ]
        );
        for spec in &specs {
            assert!(!spec.description.is_empty());
            assert_eq!(spec.parameters["type"], "object", "{}", spec.name);
        }
    }

    #[test]
    fn call_arguments_keep_the_wire_name() {
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == names::CALL)
            .expect("call spec");
        let properties = spec.parameters["properties"]
            .as_object()
            .expect("properties object");
        assert!(properties.contains_key("trait"), "{properties:?}");
        assert!(!properties.contains_key("trait_id"));
    }

    #[test]
    fn attach_arguments_keep_the_wire_name_and_optional_schema() {
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == names::ATTACH)
            .expect("attach spec");
        let properties = spec.parameters["properties"]
            .as_object()
            .expect("properties object");
        assert!(properties.contains_key("entity"));
        assert!(properties.contains_key("trait"), "{properties:?}");
        assert!(properties.contains_key("schema"));
        assert!(properties.contains_key("args"));
        assert!(!properties.contains_key("trait_id"));

        let args = serde_json::from_value::<AttachArgs>(json!({
            "entity": "0193a-source",
            "trait": "std/Checkable@1",
        }))
        .expect("omit optional fields");
        assert_eq!(args.schema, None);
        assert_eq!(args.args, json!({}));
        let wire = serde_json::to_value(&args).expect("serializes");
        assert_eq!(wire.get("schema"), None, "absent schema stays absent");
        assert_eq!(wire.get("draft"), None, "absent draft stays absent");
    }

    #[test]
    fn draft_schema_publishes_the_canonical_actions() {
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == names::DRAFT)
            .expect("draft spec");
        assert_eq!(spec.parameters["type"], "object", "{spec:?}");
        let action = &spec.parameters["properties"]["action"];
        assert_eq!(action["type"], "string");
        let allowed: Vec<&str> = action["enum"]
            .as_array()
            .expect("enum")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let canonical: Vec<&str> = DraftAction::ALL.iter().map(|a| a.as_str()).collect();
        assert_eq!(allowed, canonical);
    }

    #[test]
    fn draft_arguments_validate_before_any_host_sees_them() {
        let parse = |value: Value| serde_json::from_value::<DraftArgs>(value);
        assert!(
            parse(json!({ "action": "open" }))
                .unwrap()
                .command()
                .is_ok(),
            "open needs no id"
        );
        let error = parse(json!({ "action": "changeset" }))
            .unwrap()
            .command()
            .expect_err("changeset needs an id");
        assert_eq!(error.status, Some(400));
        let error = parse(json!({ "action": "apply", "id": "" }))
            .unwrap()
            .command()
            .expect_err("an empty id is not main");
        assert_eq!(error.status, Some(400));
        let error = parse(json!({ "action": "batch", "id": "d1" }))
            .unwrap()
            .command()
            .expect_err("batch needs ops");
        assert_eq!(error.status, Some(400));
        assert!(
            parse(json!({ "action": "rewind" })).is_err(),
            "the action vocabulary is closed"
        );
    }

    #[test]
    fn draft_arguments_keep_their_wire_shape() {
        let args = DraftArgs {
            action: DraftAction::Apply,
            id: Some("d1".to_owned()),
            n: None,
            rebase: false,
            expected_root: None,
            limit: None,
            ops: None,
        };
        let wire = serde_json::to_value(&args).expect("serializes");
        assert_eq!(wire["action"], "apply");
        assert_eq!(wire["id"], "d1");
        assert_eq!(wire["rebase"], false);
        assert_eq!(wire.get("ops"), None, "absent options stay absent");
        assert_eq!(
            wire.get("expected_root"),
            None,
            "a missing review token stays absent"
        );

        // Apply without the reviewed root is rejected by the shared rule.
        let error = args.command().expect_err("apply needs the review root");
        assert_eq!(error.status, Some(400));
        assert_eq!(error.code, Some(ErrorCode::InvalidQuery));
        let args = DraftArgs {
            action: DraftAction::Apply,
            id: Some("d1".to_owned()),
            n: None,
            rebase: false,
            expected_root: Some("abc123".to_owned()),
            limit: None,
            ops: None,
        };
        let command = args.command().expect("reviewed apply");
        assert_eq!(
            command,
            DraftCommand::ApplyIfCurrent {
                id: "d1".to_owned(),
                rebase: false,
                root: "abc123".to_owned(),
            }
        );
        assert_eq!(
            serde_json::from_value::<DraftAction>(json!("discard")).unwrap(),
            DraftAction::Discard
        );
    }

    #[test]
    fn query_schema_accepts_a_sort_key_prefix() {
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == names::QUERY)
            .expect("query spec");
        let properties = spec.parameters["properties"]
            .as_object()
            .expect("properties object");
        assert!(properties.contains_key("key"));
        assert!(properties.contains_key("projection"));
    }
}
