//! Task checkers.
//!
//! Each checker looks only at the vault, through the same `ToolHost` surface
//! the agent used. Add a task by adding its directory and matching it here:
//! a function that returns the failed checks, empty when the run passed.

mod grades_basic;

use synap_tools::ToolHost;

pub async fn check(id: &str, host: &dyn ToolHost) -> Result<Vec<String>, String> {
    match id {
        "grades-basic" => grades_basic::check(host).await,
        other => Err(format!("task `{other}` has no Rust checker")),
    }
}
