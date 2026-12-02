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

/// Tool names. Keep in sync with `specs()`.
pub mod names {
    pub const STATUS: &str = "status";
    pub const DESCRIBE: &str = "describe";
    pub const QUERY: &str = "query";
    pub const GET: &str = "get";
    pub const CONSTRUCT: &str = "construct";
    pub const CALL: &str = "call";
    pub const PLUGIN: &str = "plugin";
    pub const DRAFT: &str = "draft";
}

/// Tool descriptions. One copy, used by the catalog and by the node's MCP
/// endpoint so external agents and `synap-eval` see the same wording.
pub mod descriptions {
    /// `describe`.
    pub const DESCRIBE: &str = "Start here. Everything the vault knows: plugins, schemas (fields, components, traits, entity counts), traits (read shape, write methods), projections, current issues, and a short guide to writing plugins.";
    /// `get`.
    pub const GET: &str =
        "One entity: schema, flat fields, the value of every trait it has, and recent history.";
    /// `query`.
    pub const QUERY: &str = "Rows of a projection in key order, optionally restricted to a sort-key prefix. Each row is the projection's covering value.";
    /// `construct`.
    pub const CONSTRUCT: &str = "Create an entity of a schema. Returns its id. Call `describe` first to see the schema's constructor arguments.";
    /// `call`.
    pub const CALL: &str =
        "Change an entity through a trait's write method. The only way to edit data.";
    /// `plugin`.
    pub const PLUGIN: &str = "Install a plugin by opening a draft. Without install, return the changeset and discard the draft. With install, apply it; main is unchanged if that fails.";
    /// `draft`.
    pub const DRAFT: &str = "Open a draft, read its changeset, undo steps, apply (fast-forward, replay when main moved), discard, or list open drafts.";
    /// `status`.
    pub const STATUS: &str = "Node status: server name, version, data dir, uptime, open vault.";
}

/// A tool failure. `status` is the transport status when one exists.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    /// HTTP-like status, when the failure came from a transport.
    pub status: Option<u16>,
    /// What went wrong, in the caller's terms.
    pub message: String,
}

impl ToolError {
    /// A failure without a transport status.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
        }
    }

    /// A failure with an HTTP status.
    pub fn status(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            message: message.into(),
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

/// Arguments of `query`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct QueryArgs {
    /// Projection name, as listed by `describe`.
    pub projection: String,
    /// Max rows. The node caps this at 1000.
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
    /// `open`, `changeset`, `undo`, `apply`, `discard`, or `list`.
    pub action: String,
    /// Draft id. Not used by `open` and `list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Steps to undo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    /// When main moved, replay if true. False refuses.
    #[serde(default = "default_rebase")]
    pub rebase: bool,
    /// How many entity samples the changeset includes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

fn default_rebase() -> bool {
    true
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
        spec::<QueryArgs>(names::QUERY, descriptions::QUERY),
        spec::<GetArgs>(names::GET, descriptions::GET),
        spec::<ConstructArgs>(names::CONSTRUCT, descriptions::CONSTRUCT),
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
    /// Rows of a projection.
    async fn query(&self, args: QueryArgs) -> Result<Value, ToolError>;
    /// One entity.
    async fn get(&self, args: GetArgs) -> Result<Value, ToolError>;
    /// Construct an entity.
    async fn construct(&self, args: ConstructArgs) -> Result<Value, ToolError>;
    /// Call a trait's write method.
    async fn call(&self, args: CallArgs) -> Result<Value, ToolError>;
    /// Check or install a plugin.
    async fn plugin(&self, args: PluginArgs) -> Result<Value, ToolError>;
    /// Draft lifecycle.
    async fn draft(&self, args: DraftArgs) -> Result<Value, ToolError> {
        let _ = args;
        Err(ToolError::new("this host has no draft tool"))
    }

    /// Parse `args` for `name` and run it. Unknown names and bad arguments are
    /// reported as tool errors so the model can correct itself.
    async fn dispatch(&self, name: &str, args: Value) -> Result<Value, ToolError> {
        // Every tool takes a JSON object (or nothing). A string here means the
        // provider could not parse the model's arguments; say so with the raw
        // text instead of letting serde report an opaque type error.
        if let Value::String(raw) = &args {
            return Err(ToolError::new(format!(
                "arguments for `{name}` are not valid JSON: {raw}"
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
        fn no_args(args: &Value, name: &str) -> Result<(), ToolError> {
            if args.as_object().is_some_and(|map| !map.is_empty()) {
                return Err(ToolError::new(format!("`{name}` takes no arguments")));
            }
            Ok(())
        }
        match name {
            names::STATUS => {
                no_args(&args, name)?;
                self.status().await
            }
            names::DESCRIBE => {
                let parsed: DescribeArgs = if args.is_null() {
                    DescribeArgs { draft: None }
                } else {
                    parse(args, name)?
                };
                self.describe_in(parsed.draft.as_deref()).await
            }
            names::QUERY => {
                let mut parsed: QueryArgs = parse(args, name)?;
                parsed.key = decode_key_prefix(parsed.key);
                self.query(parsed).await
            }
            names::GET => self.get(parse(args, name)?).await,
            names::CONSTRUCT => self.construct(parse(args, name)?).await,
            names::CALL => self.call(parse(args, name)?).await,
            names::PLUGIN => self.plugin(parse(args, name)?).await,
            names::DRAFT => self.draft(parse(args, name)?).await,
            other => Err(ToolError::new(format!("unknown tool `{other}`"))),
        }
    }
}

/// A compact JSON view used in traces and tool messages.
pub fn value_preview(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| json!({"error": "unserializable"}).to_string())
}

/// Models sometimes send `key` as JSON text (`"[\"fact\"]"`) instead of an
/// array. A string that decodes to an array is unambiguous, so accept it
/// rather than failing with "prefix must be an array of scalars".
fn decode_key_prefix(key: Option<Value>) -> Option<Value> {
    match key {
        Some(Value::String(raw)) => match serde_json::from_str::<Value>(&raw) {
            Ok(inner @ Value::Array(_)) => Some(inner),
            _ => Some(Value::String(raw)),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_text_key_prefixes_are_decoded() {
        let decoded = decode_key_prefix(Some(json!("[\"fact\"]"))).expect("key");
        assert_eq!(decoded, json!(["fact"]));
        let passthrough = decode_key_prefix(Some(json!("friction"))).expect("key");
        assert_eq!(passthrough, json!("friction"));
        let array = decode_key_prefix(Some(json!(["fact", 1]))).expect("key");
        assert_eq!(array, json!(["fact", 1]));
        assert!(decode_key_prefix(None).is_none());
    }

    #[test]
    fn catalog_names_are_unique_and_complete() {
        let specs = specs();
        let names: Vec<_> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                names::STATUS,
                names::DESCRIBE,
                names::QUERY,
                names::GET,
                names::CONSTRUCT,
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
