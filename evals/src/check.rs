//! `synap-eval check <task>`: judge a finished run by the vault's state, not
//! by the agent's transcript.
//!
//! The task directory supplies `task.toml` and `task.md`; the checker itself
//! is a Rust function registered in [`tasks`]. The command prints one JSON
//! line and exits non-zero when a check fails, matching the old checker
//! contract so a harness can treat both the same way.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use clap::Args;
use serde::{Deserialize, Serialize};
use synap_ai::HttpToolHost;

use crate::tasks;

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Task id: the directory name under `--tasks-dir`.
    pub task: String,
    /// Base URL of the node that ran the task.
    #[arg(long, env = "SYNAP_NODE_URL", default_value = "http://127.0.0.1:8790")]
    pub url: String,
    /// Directory holding the task directories.
    #[arg(long, default_value = "evals/tasks")]
    pub tasks_dir: PathBuf,
}

#[derive(Debug, Deserialize)]
struct TaskMeta {
    id: String,
}

#[derive(Debug, Serialize)]
struct Report {
    passed: bool,
    failed: Vec<String>,
}

pub async fn run(args: CheckArgs) -> anyhow::Result<()> {
    let dir = args.tasks_dir.join(&args.task);
    let meta =
        read_meta(&dir).with_context(|| format!("read task metadata in {}", dir.display()))?;
    if meta.id != args.task {
        return Err(anyhow!(
            "task directory `{}` declares id `{}`",
            args.task,
            meta.id
        ));
    }

    let host = HttpToolHost::new(args.url.clone())
        .map_err(|error| anyhow!("node url `{}`: {}", args.url, error.message))?;
    let failed = tasks::check(&meta.id, &host)
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let report = Report {
        passed: failed.is_empty(),
        failed,
    };
    println!("{}", serde_json::to_string(&report)?);
    if !report.passed {
        std::process::exit(1);
    }
    Ok(())
}

fn read_meta(dir: &Path) -> anyhow::Result<TaskMeta> {
    let path = dir.join("task.toml");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parse {}", path.display()))
}
