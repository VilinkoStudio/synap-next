//! Task metadata: `tasks/<id>/task.toml`.
//!
//! Every field except `id` is optional. Missing fields fall back to the
//! current single-run behaviour, so old task directories keep working.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use serde::Deserialize;

/// How many times a scenario runs, how long one run may take, and whether it
/// has a Rust checker. Read from `tasks/<id>/task.toml`; the agent never sees
/// this file.
#[derive(Debug, Clone, Deserialize)]
pub struct TaskMeta {
    /// Directory name and task id. Must match.
    pub id: String,
    /// Free-form labels, e.g. `["plugin", "projection"]`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Runs per batch for this scenario.
    #[serde(default = "default_runs")]
    pub runs: usize,
    /// Wall-clock budget of one run, in seconds.
    #[serde(default = "default_timeout_s")]
    pub timeout_s: u64,
    /// `true` = held out for acceptance runs, skipped by default.
    #[serde(default)]
    pub holdout: bool,
    /// Seed export directory, relative to the task directory. Empty = blank vault.
    #[serde(default)]
    pub seed: String,
    /// `false` = open-ended scenario with no Rust checker; judgement is skipped.
    #[serde(default = "default_checker")]
    pub checker: bool,
    /// Overrides the runner's default when set.
    #[serde(default)]
    pub max_turns: Option<usize>,
    /// Overrides the runner's default when set.
    #[serde(default)]
    pub max_tool_calls: Option<usize>,
}

fn default_runs() -> usize {
    3
}

fn default_timeout_s() -> u64 {
    600
}

fn default_checker() -> bool {
    true
}

impl TaskMeta {
    /// Effective turn limit: the task value, else the runner default.
    pub fn turns(&self, fallback: usize) -> usize {
        self.max_turns.filter(|n| *n > 0).unwrap_or(fallback)
    }

    /// Effective tool-call limit: the task value, else the runner default.
    pub fn tool_calls(&self, fallback: usize) -> usize {
        self.max_tool_calls.filter(|n| *n > 0).unwrap_or(fallback)
    }

    /// Seed directory resolved against the task directory. `None` when empty.
    pub fn seed_dir(&self, task_dir: &Path) -> Option<PathBuf> {
        if self.seed.is_empty() {
            return None;
        }
        let path = PathBuf::from(&self.seed);
        if path.is_absolute() {
            return Some(path);
        }
        Some(task_dir.join(path))
    }
}

/// Read and parse `dir/task.toml`.
pub fn load(dir: &Path) -> anyhow::Result<TaskMeta> {
    let path = dir.join("task.toml");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

/// Every scenario under `tasks_dir`: each subdirectory holding a `task.toml`,
/// sorted by id. A broken `task.toml` is a harness error, not a skip: failing
/// fast beats silently running half the suite.
pub fn discover(tasks_dir: &Path) -> anyhow::Result<Vec<(TaskMeta, PathBuf)>> {
    let mut scenarios = Vec::new();
    let entries = std::fs::read_dir(tasks_dir)
        .with_context(|| format!("read tasks dir {}", tasks_dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("list {}", tasks_dir.display()))?;
        let dir = entry.path();
        if !dir.is_dir() || !dir.join("task.toml").is_file() {
            continue;
        }
        let meta = load(&dir)?;
        let name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if meta.id != name {
            return Err(anyhow!(
                "task directory `{}` declares id `{}`",
                dir.display(),
                meta.id
            ));
        }
        scenarios.push((meta, dir));
    }
    scenarios.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    Ok(scenarios)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(toml: &str) -> TaskMeta {
        toml::from_str(toml).expect("test toml parses")
    }

    #[test]
    fn minimal_toml_keeps_current_behaviour() {
        let meta = parse(r#"id = "grades-basic""#);
        assert_eq!(meta.id, "grades-basic");
        assert!(meta.tags.is_empty());
        assert_eq!(meta.runs, 3);
        assert_eq!(meta.timeout_s, 600);
        assert!(!meta.holdout);
        assert!(meta.seed.is_empty());
        assert!(meta.checker);
        assert_eq!(meta.max_turns, None);
        assert_eq!(meta.max_tool_calls, None);
        assert_eq!(meta.turns(24), 24);
        assert_eq!(meta.tool_calls(64), 64);
        assert_eq!(meta.seed_dir(Path::new("evals/tasks/grades-basic")), None);
    }

    #[test]
    fn full_toml_overrides_everything() {
        let meta = parse(
            r#"
id = "plugin-upgrade"
tags = ["plugin", "upgrade"]
runs = 5
timeout_s = 900
holdout = true
seed = "seed"
checker = false
max_turns = 40
max_tool_calls = 120
"#,
        );
        assert_eq!(meta.tags, ["plugin", "upgrade"]);
        assert_eq!(meta.runs, 5);
        assert_eq!(meta.timeout_s, 900);
        assert!(meta.holdout);
        assert!(!meta.checker);
        assert_eq!(meta.turns(24), 40);
        assert_eq!(meta.tool_calls(64), 120);
        assert_eq!(
            meta.seed_dir(Path::new("evals/tasks/plugin-upgrade")),
            Some(PathBuf::from("evals/tasks/plugin-upgrade/seed"))
        );
    }

    #[test]
    fn zero_limits_fall_back_to_runner_defaults() {
        let meta = parse("id = \"x\"\nmax_turns = 0\nmax_tool_calls = 0");
        assert_eq!(meta.turns(24), 24);
        assert_eq!(meta.tool_calls(64), 64);
    }

    #[test]
    fn absolute_seed_dir_passes_through() {
        let meta = parse("id = \"x\"\nseed = \"/tmp/seed\"");
        assert_eq!(
            meta.seed_dir(Path::new("evals/tasks/x")),
            Some(PathBuf::from("/tmp/seed"))
        );
    }
}
