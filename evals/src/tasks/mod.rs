//! Task checkers.
//!
//! Each checker looks only at the vault, through the same `ToolHost` surface
//! the agent used. Add a task by adding its directory and matching it here:
//! a function that returns the failed checks, empty when the run passed.
//!
//! Open-ended scenarios (`checker = false` in `task.toml`) are not registered
//! here at all: there is nothing to judge them against.

mod grades_basic;

use serde_json::Value;
use synap_tools::ToolHost;

pub async fn check(id: &str, host: &dyn ToolHost) -> Result<Vec<String>, String> {
    match id {
        "grades-basic" => grades_basic::check(host).await,
        other => Err(format!("task `{other}` has no Rust checker")),
    }
}

/// Projection rows, tolerating the node's `{ "rows": [...] }` envelope.
pub(crate) fn rows_of(value: Value) -> Vec<Value> {
    match value {
        Value::Array(rows) => rows,
        Value::Object(mut map) => map.remove("rows").map(rows_of).unwrap_or_default(),
        _ => Vec::new(),
    }
}
