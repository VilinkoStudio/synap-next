//! Task metadata: `tasks/<id>/task.toml`.
//!
//! One scenario is an ordered list of phases over one temporary vault. A
//! `write` phase sees the full tool catalog; a `read` phase is read-only and
//! may be graded by a quiz. A phase marked `control = true` is repeated
//! against an empty vault after the main vault is closed.
//!
//! Everything except `id` and `phases` has a default. A broken manifest is a
//! harness error: [`discover`] validates every scenario before any run starts.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use serde::Deserialize;

/// One phase of a scenario. The agent sees `prompt`, never this file.
#[derive(Debug, Clone, Deserialize)]
pub struct PhaseMeta {
    /// Unique within the scenario; also the trace label.
    pub name: String,
    /// Prompt file, relative to the task directory.
    pub prompt: String,
    /// `write` = full catalog, `read` = read-only tool surface.
    pub access: Access,
    /// Quiz id grading this phase's typed submission. `None` = not graded.
    #[serde(default)]
    pub quiz: Option<String>,
    /// Repeat this graded read phase against an empty vault. Never graded
    /// into pass/fail.
    #[serde(default)]
    pub control: bool,
}

/// What a phase may do to the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Write,
    Read,
}

impl Access {
    /// Stable lowercase label for records and the report.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Read => "read",
        }
    }
}

/// How many times a scenario runs, how long one phase may take, and which
/// phases it has. Read from `tasks/<id>/task.toml`; the agent never sees this.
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
    /// Wall-clock budget of one phase, in seconds.
    #[serde(default = "default_timeout_s")]
    pub timeout_s: u64,
    /// `true` = held out for acceptance runs, skipped by default.
    #[serde(default)]
    pub holdout: bool,
    /// Ordered phases over one vault. At least one must be graded.
    #[serde(default)]
    pub phases: Vec<PhaseMeta>,
    /// Overrides the runner's per-phase turn limit when set.
    #[serde(default)]
    pub max_turns: Option<usize>,
    /// Overrides the runner's per-phase tool-call limit when set.
    #[serde(default)]
    pub max_tool_calls: Option<usize>,
}

fn default_runs() -> usize {
    3
}

fn default_timeout_s() -> u64 {
    600
}

impl TaskMeta {
    /// Fail before any run: structural errors in the phase list, plus prompt
    /// files that do not exist under `dir`. Quiz ids are checked by the
    /// batch (it knows which quizzes exist).
    pub fn validate(&self, dir: &Path) -> anyhow::Result<()> {
        if self.phases.is_empty() {
            return Err(anyhow!("scenario `{}` has no phases", self.id));
        }
        for (index, phase) in self.phases.iter().enumerate() {
            if phase.name.trim().is_empty() {
                return Err(anyhow!(
                    "scenario `{}` phase {} has an empty name",
                    self.id,
                    index + 1
                ));
            }
            if self.phases[..index]
                .iter()
                .any(|earlier| earlier.name == phase.name)
            {
                return Err(anyhow!(
                    "scenario `{}` has duplicate phase `{}`",
                    self.id,
                    phase.name
                ));
            }
            if phase.access == Access::Write && phase.quiz.is_some() {
                return Err(anyhow!(
                    "scenario `{}` phase `{}` is write access but declares a quiz",
                    self.id,
                    phase.name
                ));
            }
            if phase.access == Access::Read && phase.quiz.is_none() {
                return Err(anyhow!(
                    "scenario `{}` phase `{}` is read access but has no quiz",
                    self.id,
                    phase.name
                ));
            }
            if phase.prompt.trim().is_empty() {
                return Err(anyhow!(
                    "scenario `{}` phase `{}` has an empty prompt",
                    self.id,
                    phase.name
                ));
            }
            if !dir.join(&phase.prompt).is_file() {
                return Err(anyhow!(
                    "scenario `{}` phase `{}` prompt `{}` not found in {}",
                    self.id,
                    phase.name,
                    phase.prompt,
                    dir.display()
                ));
            }
        }
        if !self.phases.iter().any(|phase| phase.quiz.is_some()) {
            return Err(anyhow!("scenario `{}` has no graded phase", self.id));
        }
        Ok(())
    }

    /// Effective turn limit: the task value, else the runner default.
    pub fn turns(&self, fallback: usize) -> usize {
        self.max_turns.filter(|n| *n > 0).unwrap_or(fallback)
    }

    /// Effective tool-call limit: the task value, else the runner default.
    pub fn tool_calls(&self, fallback: usize) -> usize {
        self.max_tool_calls.filter(|n| *n > 0).unwrap_or(fallback)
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
/// validated and sorted by id. A broken manifest is a harness error, not a
/// skip: failing fast beats silently running half the suite.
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
        meta.validate(&dir)
            .with_context(|| format!("invalid scenario `{}`", meta.id))?;
        scenarios.push((meta, dir));
    }
    if scenarios.is_empty() {
        return Err(anyhow!("no scenarios under {}", tasks_dir.display()));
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

    fn phase(name: &str, prompt: &str, access: Access) -> PhaseMeta {
        PhaseMeta {
            name: name.to_owned(),
            prompt: prompt.to_owned(),
            access,
            quiz: None,
            control: false,
        }
    }

    /// A task directory with the given prompt files, write and read.
    fn task_dir(prompts: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        for prompt in prompts {
            std::fs::write(dir.path().join(prompt), "prompt").expect("write prompt");
        }
        dir
    }

    #[test]
    fn full_toml_parses_every_field() {
        let dir = task_dir(&["task.md", "questions.md"]);
        let meta = parse(
            r#"
id = "memory-recall"
tags = ["recall"]
runs = 3
timeout_s = 600
holdout = false
max_turns = 40
max_tool_calls = 120

[[phases]]
name = "store"
prompt = "task.md"
access = "write"

[[phases]]
name = "recall"
prompt = "questions.md"
access = "read"
quiz = "memory-recall"
control = true
"#,
        );
        assert_eq!(meta.tags, ["recall"]);
        assert_eq!(meta.runs, 3);
        assert_eq!(meta.timeout_s, 600);
        assert!(!meta.holdout);
        assert_eq!(meta.turns(24), 40);
        assert_eq!(meta.tool_calls(64), 120);
        assert_eq!(meta.phases.len(), 2);
        assert_eq!(meta.phases[0].access, Access::Write);
        assert_eq!(meta.phases[1].access, Access::Read);
        assert_eq!(meta.phases[1].quiz.as_deref(), Some("memory-recall"));
        assert!(meta.phases[1].control);
        meta.validate(dir.path()).expect("valid manifest");
        assert_eq!(meta.phases[1].access.as_str(), "read");
        assert_eq!(meta.phases[0].access.as_str(), "write");
    }

    #[test]
    fn defaults_match_the_runner() {
        let meta = parse("id = \"x\"\nphases = []");
        assert_eq!(meta.runs, 3);
        assert_eq!(meta.timeout_s, 600);
        assert!(!meta.holdout);
        assert_eq!(meta.max_turns, None);
        assert_eq!(meta.turns(24), 24);
        assert_eq!(meta.tool_calls(64), 64);
    }

    #[test]
    fn no_phases_is_invalid() {
        let dir = task_dir(&[]);
        let error = parse("id = \"x\"")
            .validate(dir.path())
            .expect_err("no phases");
        assert!(error.to_string().contains("no phases"));
    }

    #[test]
    fn empty_phase_name_is_invalid() {
        let dir = task_dir(&["task.md"]);
        let mut meta = parse("id = \"x\"");
        let mut store = phase("", "task.md", Access::Write);
        store.quiz = Some("q".to_owned());
        meta.phases.push(store);
        let error = meta.validate(dir.path()).expect_err("empty name");
        assert!(error.to_string().contains("empty name"));
    }

    #[test]
    fn duplicate_phase_name_is_invalid() {
        let dir = task_dir(&["task.md", "questions.md"]);
        let mut meta = parse("id = \"x\"");
        meta.phases.push(phase("recall", "task.md", Access::Write));
        meta.phases
            .push(phase("recall", "questions.md", Access::Read));
        let error = meta.validate(dir.path()).expect_err("duplicate");
        assert!(error.to_string().contains("duplicate phase `recall`"));
    }

    #[test]
    fn quiz_on_write_phase_is_invalid() {
        let dir = task_dir(&["task.md"]);
        let mut meta = parse("id = \"x\"");
        let mut store = phase("store", "task.md", Access::Write);
        store.quiz = Some("memory-recall".to_owned());
        meta.phases.push(store);
        let error = meta.validate(dir.path()).expect_err("quiz on write");
        assert!(error
            .to_string()
            .contains("write access but declares a quiz"));
    }

    #[test]
    fn read_without_quiz_is_invalid() {
        let dir = task_dir(&["questions.md"]);
        let mut meta = parse("id = \"x\"");
        let mut read = phase("recall", "questions.md", Access::Read);
        read.control = true;
        meta.phases.push(read);
        let error = meta.validate(dir.path()).expect_err("read without quiz");
        assert!(error.to_string().contains("read access but has no quiz"));
    }

    #[test]
    fn missing_prompt_file_is_invalid() {
        let dir = task_dir(&[]);
        let mut meta = parse("id = \"x\"");
        let mut read = phase("recall", "questions.md", Access::Read);
        read.quiz = Some("memory-recall".to_owned());
        meta.phases.push(read);
        let error = meta.validate(dir.path()).expect_err("missing prompt");
        assert!(error.to_string().contains("questions.md"));
        assert!(error.to_string().contains("not found"));
    }

    #[test]
    fn scenario_without_a_graded_phase_is_invalid() {
        let dir = task_dir(&["task.md"]);
        let mut meta = parse("id = \"x\"");
        meta.phases.push(phase("store", "task.md", Access::Write));
        let error = meta.validate(dir.path()).expect_err("no graded phase");
        assert!(error.to_string().contains("no graded phase"));
    }

    #[test]
    fn quiz_ids_are_not_checked_by_meta() {
        // Unknown quiz ids belong to the batch, which knows the quiz set.
        let dir = task_dir(&["questions.md"]);
        let mut meta = parse("id = \"x\"");
        let mut read = phase("recall", "questions.md", Access::Read);
        read.quiz = Some("some-future-quiz".to_owned());
        meta.phases.push(read);
        meta.validate(dir.path())
            .expect("quiz id is batch's business");
    }

    #[test]
    fn zero_limits_fall_back_to_runner_defaults() {
        let meta = parse("id = \"x\"\nmax_turns = 0\nmax_tool_calls = 0");
        assert_eq!(meta.turns(24), 24);
        assert_eq!(meta.tool_calls(64), 64);
    }

    #[test]
    fn discover_validates_every_scenario() {
        let tasks = tempfile::tempdir().expect("tasks dir");
        let task = tasks.path().join("memory-recall");
        std::fs::create_dir_all(&task).expect("task dir");
        std::fs::write(task.join("task.md"), "prompt").expect("prompt");
        std::fs::write(
            task.join("task.toml"),
            r#"
id = "memory-recall"

[[phases]]
name = "store"
prompt = "task.md"
access = "write"
"#,
        )
        .expect("manifest");
        let error = discover(tasks.path()).expect_err("no graded phase");
        assert!(error
            .to_string()
            .contains("invalid scenario `memory-recall`"));
    }
}
