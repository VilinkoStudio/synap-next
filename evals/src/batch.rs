//! `synap-eval batch`: run phase-based scenarios, several attempts each, and
//! collect everything into one directory for humans.
//!
//! One attempt = one temporary vault, one node subprocess at a time, and an
//! ordered list of phases. A `write` phase sees the full tool catalog; a
//! `read` phase sees [`RecallHost`]'s read-only surface plus the quiz's typed
//! submission tool. Graded phases are scored at the end of the phase, so a
//! later failure never erases an already-recorded score.
//!
//! Phases marked `control` are repeated after the main node is stopped, against
//! a freshly created empty vault on the same ports. Their score is reported
//! separately and never counted in pass/fail.
//!
//! Attempts run concurrently under a semaphore; any failure only affects its
//! own attempt. The harness itself exits 0 once the batch is done, no matter
//! how many phases failed: only harness problems (bad flags, missing binary,
//! unwritable output) exit non-zero. Nothing per-attempt survives on disk:
//! results go to `results.jsonl`, every phase's events to `traces.jsonl`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, Context};
use clap::Args;
use serde::Serialize;
use synap_ai::{agent::AgentEvent, Agent, AgentConfig, HttpToolHost, RigModel};
use synap_surface::DraftCommand;
use synap_tools::{GetArgs, PluginArgs, QueryArgs, ToolHost};
use tokio::sync::{Mutex, Semaphore};

use crate::meta::{self, Access, PhaseMeta, TaskMeta};
use crate::model::ModelArgs;
use crate::recall::{self, RecallScore};
use crate::report::{self, Anomaly};
use crate::session::{self, RecallHost, SessionRun};

/// The dev memory node lives here. Batch vaults must never touch these ports.
const FORBIDDEN_PORT_LO: u16 = 8790;
const FORBIDDEN_PORT_HI: u16 = 8793;
/// How long to wait for a freshly started node to answer `status`.
const READY_TIMEOUT: Duration = Duration::from_secs(15);
/// How long to wait for a node to exit after being asked to stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// `node.log` tail length in the report.
const LOG_TAIL_LINES: usize = 20;
/// Per-request deadline for harness tool calls (describe, notes).
const HOST_TIMEOUT: Duration = Duration::from_secs(120);
/// One flat trace for every phase in the batch, keyed by run + phase.
const TRACES: &str = "traces.jsonl";
/// Terse framing shared by read phases. It must not ask for drafts, writes or
/// friction notes: these phases are read-only.
const READ_SYSTEM: &str = "You answer questions about a project using the Synap vault. \
     You can only read committed main with status, describe, query and get. Submit typed \
     answers with submit_answers; do not guess, submit \"unknown\" for a field the vault \
     does not support. Do not describe your process, just answer.";

#[derive(Debug, Args)]
pub struct BatchArgs {
    /// Directory holding the task directories.
    #[arg(long, default_value = "evals/tasks")]
    pub tasks_dir: PathBuf,
    /// Only run these scenario ids. Default: every discovered scenario.
    #[arg(long = "task")]
    pub task: Vec<String>,
    /// Also run scenarios marked `holdout = true`.
    #[arg(long)]
    pub include_holdout: bool,
    /// Override every scenario's `runs`.
    #[arg(long)]
    pub runs: Option<usize>,
    /// How many attempts run at the same time.
    #[arg(long, default_value_t = 4)]
    pub concurrency: usize,
    /// Node binary. Must exist; the harness never builds it.
    #[arg(long, default_value = "target/release/synap-node")]
    pub node_bin: PathBuf,
    /// Output directory. Default `runs/<UTC>-<short-commit>`.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Model, credentials and sampling. See `ModelArgs`. Unneeded for `--dry-agent`.
    #[command(flatten)]
    pub model_opts: ModelArgs,
    /// System prompt file for write phases.
    #[arg(long, default_value = "evals/agent.md")]
    pub system_prompt_file: PathBuf,
    /// First HTTP port; each attempt takes two (`p`, `p+1`).
    #[arg(long, default_value_t = 18800)]
    pub port_base: u16,
    /// Skip the model: every phase is reported `skipped` and no node is started.
    /// Verifies the batch wiring without a key.
    #[arg(long)]
    pub dry_agent: bool,
}

/// One line of `<out>/results.jsonl`.
#[derive(Debug, Clone, Serialize)]
pub struct RunRecord {
    pub task: String,
    pub attempt: usize,
    /// Run label, e.g. `memory-recall-1`. Not a directory on disk.
    pub dir: String,
    pub outcome: String,
    pub agent_error: Option<String>,
    pub checked: bool,
    pub passed: bool,
    pub failed: Vec<String>,
    pub issues: usize,
    pub frictions: usize,
    pub turns: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub repeated_errors: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub duration_ms: u64,
    pub node_crashed: bool,
    /// Every main phase, in order. Control runs are nested in [`PhaseInfo::control`].
    pub phases: Vec<PhaseInfo>,
}

/// One phase of an attempt: what it cost and how it ended.
#[derive(Debug, Clone, Serialize)]
pub struct PhaseInfo {
    pub name: String,
    /// `write` or `read`.
    pub access: String,
    /// `done`, `timeout`, `agent_error`, `setup_failed` or `skipped`.
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub turns: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub duration_ms: u64,
    /// Present when a quiz graded this phase.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<QuizScore>,
    /// Present after this phase's empty-vault control run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<QuizScore>,
}

impl PhaseInfo {
    fn skipped(phase: &PhaseMeta) -> Self {
        Self {
            name: phase.name.clone(),
            access: phase.access.as_str().to_owned(),
            outcome: "skipped".to_owned(),
            error: None,
            turns: 0,
            tool_calls: 0,
            tool_errors: 0,
            input_tokens: 0,
            output_tokens: 0,
            duration_ms: 0,
            score: None,
            control: None,
        }
    }

    fn setup_failed(phase: &PhaseMeta, error: impl Into<String>) -> Self {
        Self {
            outcome: "setup_failed".to_owned(),
            error: Some(error.into()),
            ..Self::skipped(phase)
        }
    }

    fn from_run(phase: &PhaseMeta, run: &SessionRun, elapsed: Duration) -> Self {
        let outcome = if run.timed_out() {
            "timeout"
        } else if run.error.is_some() {
            "agent_error"
        } else {
            "done"
        };
        Self {
            name: phase.name.clone(),
            access: phase.access.as_str().to_owned(),
            outcome: outcome.to_owned(),
            error: run.error.clone(),
            turns: run.outcome.turns,
            tool_calls: run.outcome.tool_calls,
            tool_errors: run.tool_errors(),
            input_tokens: run.outcome.usage.input_tokens,
            output_tokens: run.outcome.usage.output_tokens,
            duration_ms: elapsed.as_millis() as u64,
            score: None,
            control: None,
        }
    }
}

/// A quiz's verdict on one phase, including the quiz id that produced it.
#[derive(Debug, Clone, Serialize)]
pub struct QuizScore {
    pub quiz: String,
    #[serde(flatten)]
    pub score: RecallScore,
}

impl QuizScore {
    /// A submitted, fully correct score.
    fn full(&self) -> bool {
        self.score.submitted && self.score.correct == self.score.total
    }
}

/// One `mem/note` collected from a finished run.
#[derive(Debug, Clone)]
pub struct NoteEntry {
    pub title: String,
    pub tags: Vec<String>,
    pub text: String,
}

/// A friction or log note with the run it came from.
#[derive(Debug, Clone)]
pub struct CollectedNote {
    pub dir: String,
    pub kind: String,
    pub entry: NoteEntry,
}

/// One maximal run of consecutive failures of the same tool.
#[derive(Debug, Clone)]
pub struct ErrorSegment {
    pub tool: String,
    pub count: usize,
    pub first_error: String,
}

/// Everything one attempt produced, in memory for the report.
#[derive(Debug, Clone)]
pub struct AttemptOutput {
    pub record: RunRecord,
    pub notes: Vec<CollectedNote>,
    pub segments: Vec<ErrorSegment>,
    /// Tail of the temporary node log. The log itself dies with the `TempDir`.
    pub lifecycle_log: Option<String>,
    /// Control runs that never produced a score, each labeled `<phase>: <why>`.
    pub control_errors: Vec<String>,
}

/// Batch-level facts for `batch.json` and the report header.
#[derive(Debug, Clone)]
pub struct BatchSummary {
    pub commit: String,
    /// `（干净）` or `（有未提交改动）`.
    pub dirty: String,
    pub model: Option<String>,
    pub scenarios: Vec<String>,
    pub out_dir: String,
    pub elapsed_ms: u64,
}

struct Attempt {
    meta: TaskMeta,
    task_dir: PathBuf,
    /// Run label, never a path.
    name: String,
    attempt: usize,
    http_port: u16,
    mcp_port: u16,
}

struct Ctx {
    node_bin: PathBuf,
    mem_source: String,
    system_prompt: Option<String>,
    model: Option<Arc<RigModel>>,
    temperature: Option<f64>,
    results: Mutex<tokio::fs::File>,
    /// Flat trace for every phase in the batch.
    traces: Mutex<tokio::fs::File>,
    collected: Mutex<Vec<AttemptOutput>>,
}

pub async fn run(args: BatchArgs) -> anyhow::Result<()> {
    if args.concurrency < 1 {
        return Err(anyhow!("--concurrency must be at least 1"));
    }
    if !args.node_bin.is_file() {
        return Err(anyhow!(
            "node binary not found at {}: build it first (cargo build --release -p synap-node)",
            args.node_bin.display()
        ));
    }
    let node_version = node_version(&args.node_bin).await?;

    let mut scenarios = meta::discover(&args.tasks_dir)?;
    if !args.include_holdout {
        scenarios.retain(|(meta, _)| !meta.holdout);
    }
    if !args.task.is_empty() {
        scenarios.retain(|(meta, _)| args.task.contains(&meta.id));
        let missing: Vec<&str> = args
            .task
            .iter()
            .filter(|id| !scenarios.iter().any(|(meta, _)| meta.id == **id))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Err(anyhow!("unknown task(s): {}", missing.join(", ")));
        }
    }
    if scenarios.is_empty() {
        return Err(anyhow!(
            "no scenarios selected under {}",
            args.tasks_dir.display()
        ));
    }
    // Quiz ids are the batch's business: `meta` does not know the quiz set.
    for (meta, _) in &scenarios {
        for phase in &meta.phases {
            if let Some(quiz) = &phase.quiz {
                if recall::quiz(quiz).is_none() {
                    return Err(anyhow!(
                        "scenario `{}` phase `{}` uses unknown quiz id `{}`",
                        meta.id,
                        phase.name,
                        quiz
                    ));
                }
            }
        }
    }
    let mut attempts: Vec<(TaskMeta, PathBuf, usize)> = Vec::new();
    for (meta, dir) in &scenarios {
        let runs = args.runs.unwrap_or(meta.runs);
        if runs < 1 {
            return Err(anyhow!("scenario `{}` requests {runs} runs", meta.id));
        }
        for attempt in 1..=runs {
            attempts.push((meta.clone(), dir.clone(), attempt));
        }
    }

    let mem_path = args.tasks_dir.join("../plugins/mem.lua");
    let mem_source = std::fs::read_to_string(&mem_path)
        .with_context(|| format!("read plugin {}", mem_path.display()))?;
    let system_prompt = if args.dry_agent {
        None
    } else {
        Some(
            std::fs::read_to_string(&args.system_prompt_file).with_context(|| {
                format!("read system prompt {}", args.system_prompt_file.display())
            })?,
        )
    };
    let (model, model_name) = if args.dry_agent {
        (None, None)
    } else {
        let model_id = args
            .model_opts
            .model
            .clone()
            .ok_or_else(|| anyhow!("no model: pass --model or set SYNAP_AI_MODEL"))?;
        let api_key = args.model_opts.resolve_api_key().ok_or_else(|| {
            anyhow!("no API key: pass --api-key or set SYNAP_AI_API_KEY/OPENAI_API_KEY")
        })?;
        let rig = RigModel::openai_compatible(api_key, args.model_opts.base_url.clone(), &model_id);
        (Some(Arc::new(rig)), Some(model_id))
    };

    let ports = allocate_ports(args.port_base, attempts.len())?;
    let out = match args.out.clone() {
        Some(out) => out,
        None => {
            let (commit, _) = git_state().await;
            let stamp = utc_stamp(SystemTime::now());
            let short = commit.chars().take(12).collect::<String>();
            PathBuf::from(format!("runs/{stamp}-{short}"))
        }
    };
    std::fs::create_dir_all(&out)
        .with_context(|| format!("create output dir {}", out.display()))?;
    let results_file = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(out.join("results.jsonl"))
        .await
        .with_context(|| format!("open {}/results.jsonl", out.display()))?;
    let traces_file = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(out.join(TRACES))
        .await
        .with_context(|| format!("open {}/{TRACES}", out.display()))?;

    let (commit, dirty) = git_state().await;
    let summary = BatchSummary {
        commit: commit.clone(),
        dirty: if dirty {
            "（有未提交改动）"
        } else {
            "（干净）"
        }
        .to_owned(),
        model: model_name.clone(),
        scenarios: scenarios.iter().map(|(meta, _)| meta.id.clone()).collect(),
        out_dir: out.display().to_string(),
        elapsed_ms: 0,
    };
    let batch_info = serde_json::json!({
        "commit": commit,
        "dirty": dirty,
        "node_bin": args.node_bin.display().to_string(),
        "node_version": node_version,
        "model": model_name,
        "dry_agent": args.dry_agent,
        "concurrency": args.concurrency,
        "port_base": args.port_base,
        "timeout_policy": "per phase",
        "scenarios": scenarios.iter().map(|(meta, _)| serde_json::json!({
            "id": meta.id,
            "tags": meta.tags,
            "runs": args.runs.unwrap_or(meta.runs),
            "phases": meta.phases.iter().map(|phase| serde_json::json!({
                "name": phase.name,
                "access": phase.access.as_str(),
                "quiz": phase.quiz,
                "control": phase.control,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "started_at": utc_stamp(SystemTime::now()),
    });
    std::fs::write(
        out.join("batch.json"),
        serde_json::to_string_pretty(&batch_info)?,
    )
    .with_context(|| format!("write {}/batch.json", out.display()))?;

    let ctx = Arc::new(Ctx {
        node_bin: args.node_bin.clone(),
        mem_source,
        system_prompt,
        model,
        temperature: args.model_opts.temperature,
        results: Mutex::new(results_file),
        traces: Mutex::new(traces_file),
        collected: Mutex::new(Vec::new()),
    });

    let batch_started = Instant::now();
    let semaphore = Arc::new(Semaphore::new(args.concurrency));
    let mut pending = tokio::task::JoinSet::new();
    for ((meta, task_dir, attempt), (http_port, mcp_port)) in attempts.into_iter().zip(ports) {
        let permit_owner = semaphore.clone();
        let ctx = ctx.clone();
        pending.spawn(async move {
            let _permit = permit_owner.acquire_owned().await;
            run_one(
                &ctx,
                Attempt {
                    meta,
                    task_dir,
                    name: String::new(),
                    attempt,
                    http_port,
                    mcp_port,
                },
            )
            .await;
        });
    }

    let interrupted = tokio::select! {
        _ = drain(&mut pending) => false,
        _ = tokio::signal::ctrl_c() => {
            eprintln!("batch: interrupted, stopping nodes");
            pending.abort_all();
            drain(&mut pending).await;
            true
        }
    };
    let elapsed_ms = batch_started.elapsed().as_millis() as u64;

    let outputs = ctx.collected.lock().await.clone();
    let anomalies = collect_anomalies(&outputs);
    let summary = BatchSummary {
        elapsed_ms,
        ..summary
    };
    let text = report::render(&summary, &outputs, &anomalies);
    std::fs::write(out.join("report.md"), &text)
        .with_context(|| format!("write {}/report.md", out.display()))?;

    if interrupted {
        std::process::exit(130);
    }
    Ok(())
}

async fn drain(pending: &mut tokio::task::JoinSet<()>) {
    while pending.join_next().await.is_some() {}
}

async fn run_one(ctx: &Ctx, mut attempt: Attempt) {
    attempt.name = format!("{}-{}", attempt.meta.id, attempt.attempt);
    eprintln!("batch: start {}", attempt.name);
    let started = Instant::now();
    let output = run_attempt(ctx, &attempt).await;
    let mut record = output.record;
    record.duration_ms = started.elapsed().as_millis() as u64;
    eprintln!(
        "batch: done {}: {} ({} turns, {} calls)",
        record.dir, record.outcome, record.turns, record.tool_calls,
    );
    let line = serde_json::to_string(&record).unwrap_or_else(|_| "{}".to_owned());
    {
        let mut results = ctx.results.lock().await;
        use tokio::io::AsyncWriteExt;
        let _ = results.write_all(line.as_bytes()).await;
        let _ = results.write_all(b"\n").await;
    }
    ctx.collected
        .lock()
        .await
        .push(AttemptOutput { record, ..output });
}

#[allow(clippy::too_many_lines)]
async fn run_attempt(ctx: &Ctx, attempt: &Attempt) -> AttemptOutput {
    if ctx.model.is_none() {
        // Honest dry-agent: every phase skipped, no node, no score.
        return AttemptOutput {
            record: dry_record(attempt),
            notes: Vec::new(),
            segments: Vec::new(),
            lifecycle_log: None,
            control_errors: Vec::new(),
        };
    }
    let temp = match tempfile::tempdir() {
        Ok(temp) => temp,
        Err(error) => {
            return setup_failure(attempt, format!("create temp dir: {error}"), None);
        }
    };
    let root = temp.path();
    let vault = root.join("vault");
    let log_path = root.join("node.log");

    let mut node = match start_node(
        &ctx.node_bin,
        &vault,
        attempt.http_port,
        attempt.mcp_port,
        &log_path,
    )
    .await
    {
        Ok(node) => node,
        Err(error) => {
            let tail = lifecycle_tail(&[("node", &log_path)]).await;
            return setup_failure(attempt, format!("start node: {error}"), tail);
        }
    };
    let url = format!("http://127.0.0.1:{}", attempt.http_port);
    let http = match HttpToolHost::with_timeout(url, HOST_TIMEOUT) {
        Ok(host) => Arc::new(host),
        Err(error) => {
            stop_node(&mut node).await;
            return setup_failure(attempt, format!("bad node url: {}", error.message), None);
        }
    };
    if let Err(message) = install_mem(&http, &ctx.mem_source).await {
        stop_node(&mut node).await;
        return setup_failure(attempt, message, None);
    }
    let host: Arc<dyn ToolHost> = http;

    let timeout = Duration::from_secs(attempt.meta.timeout_s.max(1));
    let mut phases = Vec::with_capacity(attempt.meta.phases.len());
    let mut segments = Vec::new();
    for phase in &attempt.meta.phases {
        let prompt = match std::fs::read_to_string(attempt.task_dir.join(&phase.prompt)) {
            Ok(prompt) => prompt,
            Err(error) => {
                phases.push(PhaseInfo::setup_failed(
                    phase,
                    format!("read {}: {error}", phase.prompt),
                ));
                continue;
            }
        };
        match phase.access {
            Access::Write => {
                let agent = Agent::new(
                    ctx.model.clone().expect("real run has a model"),
                    host.clone(),
                    agent_config(
                        &attempt.meta,
                        ctx,
                        ctx.system_prompt.clone().unwrap_or_default(),
                    ),
                );
                let started = Instant::now();
                let run = session::run_session(&agent, prompt, timeout).await;
                let elapsed = started.elapsed();
                write_trace(ctx, &attempt.name, &phase.name, &run.events).await;
                segments.extend(phase_segments(&phase.name, &run.events));
                phases.push(PhaseInfo::from_run(phase, &run, elapsed));
            }
            Access::Read => {
                let (info, phase_segments) =
                    run_read_phase(ctx, attempt, phase, host.clone(), prompt, timeout).await;
                segments.extend(phase_segments);
                phases.push(info);
            }
        }
    }

    // Main vault is still up: collect what the write phases left behind.
    let notes = collect_notes(host.as_ref(), attempt).await;
    let issues = match host.describe().await {
        Ok(describe) => describe
            .get("issues")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len)
            .unwrap_or(0),
        Err(_) => 0,
    };
    let node_crashed = matches!(node.try_wait(), Ok(Some(_)));
    stop_node(&mut node).await;
    let lifecycle_log = lifecycle_tail(&[("node", &log_path)]).await;

    // Controls: one fresh empty vault per control phase, same ports, sequentially.
    let mut control_errors = Vec::new();
    for (index, phase) in attempt.meta.phases.iter().enumerate() {
        if !phase.control {
            continue;
        }
        let control_vault = root.join(format!("control-{index}"));
        let control_log = root.join(format!("control-{index}.log"));
        match run_control(ctx, attempt, phase, &control_vault, &control_log, timeout).await {
            Ok(score) => phases[index].control = Some(score),
            Err(message) => control_errors.push(format!("{}: {message}", phase.name)),
        }
    }

    let mut record = assemble_record(attempt, phases, &notes, issues, node_crashed);
    record.repeated_errors = segments.len();
    AttemptOutput {
        record,
        notes,
        segments,
        lifecycle_log,
        control_errors,
    }
}

/// One graded read phase against the main vault: fresh agent, fresh submission
/// server, committed main only. The score is graded even when the session
/// later fails, and returned alongside the phase record in both cases.
async fn run_read_phase(
    ctx: &Ctx,
    attempt: &Attempt,
    phase: &PhaseMeta,
    host: Arc<dyn ToolHost>,
    prompt: String,
    timeout: Duration,
) -> (PhaseInfo, Vec<ErrorSegment>) {
    let Some(quiz) = phase.quiz.as_deref().and_then(recall::quiz) else {
        let message = match &phase.quiz {
            Some(id) => format!("unknown quiz id `{id}`"),
            None => "read phase has no quiz id".to_owned(),
        };
        return (PhaseInfo::setup_failed(phase, message), Vec::new());
    };
    let submission = match recall::Submission::start(quiz).await {
        Ok(submission) => submission,
        Err(error) => {
            return (
                PhaseInfo::setup_failed(phase, format!("start submission server: {error}")),
                Vec::new(),
            )
        }
    };
    let recall_host = Arc::new(RecallHost::new(host, submission.client()));
    let tools = recall_host.tools();
    let read_host: Arc<dyn ToolHost> = recall_host;
    let agent = Agent::new(
        ctx.model.clone().expect("read phase needs a model"),
        read_host,
        agent_config(&attempt.meta, ctx, READ_SYSTEM.to_owned()),
    )
    .with_tools(tools);
    let started = Instant::now();
    let run = session::run_session(&agent, prompt, timeout).await;
    let elapsed = started.elapsed();
    write_trace(ctx, &attempt.name, &phase.name, &run.events).await;
    let segments = phase_segments(&phase.name, &run.events);
    let mut info = PhaseInfo::from_run(phase, &run, elapsed);
    // Grade the phase's own submission, even when the session later failed:
    // the first valid submission is authoritative and must not be erased by a
    // model error or timeout.
    info.score = Some(QuizScore {
        quiz: quiz.id().to_owned(),
        score: submission.grade(),
    });
    (info, segments)
}

/// The empty-vault control: same questions and model config as a graded read
/// phase, one read-only session against a vault that never saw the materials.
async fn run_control(
    ctx: &Ctx,
    attempt: &Attempt,
    phase: &PhaseMeta,
    vault: &Path,
    log: &Path,
    timeout: Duration,
) -> Result<QuizScore, String> {
    let prompt = std::fs::read_to_string(attempt.task_dir.join(&phase.prompt))
        .map_err(|error| format!("read {}: {error}", phase.prompt))?;
    let mut node = start_node(
        &ctx.node_bin,
        vault,
        attempt.http_port,
        attempt.mcp_port,
        log,
    )
    .await
    .map_err(|error| format!("start node: {error}"))?;
    let url = format!("http://127.0.0.1:{}", attempt.http_port);
    let http = match HttpToolHost::with_timeout(url, HOST_TIMEOUT) {
        Ok(host) => Arc::new(host),
        Err(error) => {
            stop_node(&mut node).await;
            return Err(format!("bad node url: {}", error.message));
        }
    };
    if let Err(message) = install_mem(&http, &ctx.mem_source).await {
        stop_node(&mut node).await;
        return Err(message);
    }
    let result = run_control_session(ctx, attempt, phase, http, prompt, timeout).await;
    stop_node(&mut node).await;
    result
}

async fn run_control_session(
    ctx: &Ctx,
    attempt: &Attempt,
    phase: &PhaseMeta,
    host: Arc<HttpToolHost>,
    prompt: String,
    timeout: Duration,
) -> Result<QuizScore, String> {
    let Some(quiz) = phase.quiz.as_deref().and_then(recall::quiz) else {
        return Err("control phase has no quiz".to_owned());
    };
    let submission = recall::Submission::start(quiz)
        .await
        .map_err(|error| format!("start submission server: {error}"))?;
    let inner: Arc<dyn ToolHost> = host;
    let recall_host = Arc::new(RecallHost::new(inner, submission.client()));
    let tools = recall_host.tools();
    let read_host: Arc<dyn ToolHost> = recall_host;
    let agent = Agent::new(
        ctx.model.clone().expect("control needs a model"),
        read_host,
        agent_config(&attempt.meta, ctx, READ_SYSTEM.to_owned()),
    )
    .with_tools(tools);
    let run = session::run_session(&agent, prompt, timeout).await;
    write_trace(
        ctx,
        &attempt.name,
        &format!("{}:control", phase.name),
        &run.events,
    )
    .await;
    Ok(QuizScore {
        quiz: quiz.id().to_owned(),
        score: submission.grade(),
    })
}

fn agent_config(meta: &TaskMeta, ctx: &Ctx, system_prompt: String) -> AgentConfig {
    AgentConfig {
        system_prompt,
        max_turns: meta.turns(24),
        max_tool_calls: meta.tool_calls(64),
        max_tool_output_bytes: 32 * 1024,
        temperature: ctx.temperature,
        // A slow gateway routinely takes tens of seconds per turn; 120s turns
        // ordinary hiccups into `model: timed out` failures.
        model_timeout: Duration::from_secs(300),
        tool_timeout: Duration::from_secs(300),
    }
}

/// Aggregate phase records into the attempt's results row. Pass/fail looks
/// only at non-control graded phases; a phase error after a submission keeps
/// the score it already produced.
fn assemble_record(
    attempt: &Attempt,
    phases: Vec<PhaseInfo>,
    notes: &[CollectedNote],
    issues: usize,
    node_crashed: bool,
) -> RunRecord {
    let mut checked = false;
    let mut passed = true;
    let mut failed = Vec::new();
    for info in &phases {
        // Only the phase's own score counts. An empty-vault control is nested
        // in `control` and never reaches this loop.
        let Some(score) = &info.score else {
            continue;
        };
        checked = true;
        if !score.full() {
            passed = false;
        }
        for item in &score.score.items {
            if item.status != "correct" {
                failed.push(format!("{}/{}: {}", info.name, item.id, item.status));
            }
        }
    }
    if !checked {
        passed = false;
    }
    let failing = phases.iter().find(|phase| phase.outcome != "done");
    let outcome = failing
        .map(|phase| phase.outcome.clone())
        .unwrap_or_else(|| "done".to_owned());
    let agent_error = failing.and_then(|phase| {
        phase
            .error
            .clone()
            .map(|error| format!("{}: {error}", phase.name))
    });
    RunRecord {
        task: attempt.meta.id.clone(),
        attempt: attempt.attempt,
        dir: attempt.name.clone(),
        outcome,
        agent_error,
        checked,
        passed,
        failed,
        issues,
        frictions: notes.iter().filter(|note| note.kind == "friction").count(),
        turns: phases.iter().map(|phase| phase.turns).sum(),
        tool_calls: phases.iter().map(|phase| phase.tool_calls).sum(),
        tool_errors: phases.iter().map(|phase| phase.tool_errors).sum(),
        repeated_errors: 0,
        input_tokens: phases.iter().map(|phase| phase.input_tokens).sum(),
        output_tokens: phases.iter().map(|phase| phase.output_tokens).sum(),
        duration_ms: 0,
        node_crashed,
        phases,
    }
}

/// Every phase skipped, nothing graded: what `--dry-agent` reports.
fn dry_record(attempt: &Attempt) -> RunRecord {
    RunRecord {
        task: attempt.meta.id.clone(),
        attempt: attempt.attempt,
        dir: attempt.name.clone(),
        outcome: "dry_agent".to_owned(),
        agent_error: None,
        checked: false,
        passed: false,
        failed: Vec::new(),
        issues: 0,
        frictions: 0,
        turns: 0,
        tool_calls: 0,
        tool_errors: 0,
        repeated_errors: 0,
        input_tokens: 0,
        output_tokens: 0,
        duration_ms: 0,
        node_crashed: false,
        phases: attempt.meta.phases.iter().map(PhaseInfo::skipped).collect(),
    }
}

/// Nothing could start: mark every phase `setup_failed` with the same reason.
fn setup_failure(
    attempt: &Attempt,
    message: String,
    lifecycle_log: Option<String>,
) -> AttemptOutput {
    let phases: Vec<PhaseInfo> = attempt
        .meta
        .phases
        .iter()
        .map(|phase| PhaseInfo::setup_failed(phase, message.clone()))
        .collect();
    let mut record = assemble_record(attempt, phases, &[], 0, false);
    record.outcome = "setup_failed".to_owned();
    AttemptOutput {
        record,
        notes: Vec::new(),
        segments: Vec::new(),
        lifecycle_log,
        control_errors: Vec::new(),
    }
}

/// Append one phase's events to the batch's flat trace, under one mutex.
async fn write_trace(ctx: &Ctx, run: &str, phase: &str, events: &[AgentEvent]) {
    use tokio::io::AsyncWriteExt;
    let mut file = ctx.traces.lock().await;
    for event in events {
        let line = serde_json::json!({
            "run": run,
            "phase": phase,
            "event": event,
        });
        let Ok(line) = serde_json::to_string(&line) else {
            continue;
        };
        let _ = file.write_all(line.as_bytes()).await;
        let _ = file.write_all(b"\n").await;
    }
    let _ = file.flush().await;
}

fn phase_segments(phase: &str, events: &[AgentEvent]) -> Vec<ErrorSegment> {
    Metrics::from_events(events)
        .segments
        .into_iter()
        .map(|mut segment| {
            segment.tool = format!("{phase}/{}", segment.tool);
            segment
        })
        .collect()
}

async fn lifecycle_tail(logs: &[(&str, &Path)]) -> Option<String> {
    let mut parts = Vec::new();
    for (label, path) in logs {
        let tail = read_tail(path).await;
        if tail.trim().is_empty() {
            continue;
        }
        parts.push(format!("[{label}]\n{}", tail.trim_end()));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

struct Metrics {
    segments: Vec<ErrorSegment>,
}

impl Metrics {
    fn from_events(events: &[AgentEvent]) -> Self {
        let mut segments = Vec::new();
        let mut streak: Option<(String, usize, String)> = None;
        let flush = |streak: &mut Option<(String, usize, String)>,
                     segments: &mut Vec<ErrorSegment>| {
            if let Some((tool, count, first_error)) = streak.take() {
                if count >= 2 {
                    segments.push(ErrorSegment {
                        tool,
                        count,
                        first_error,
                    });
                }
            }
        };
        for event in events {
            if let AgentEvent::ToolResult {
                name, ok, output, ..
            } = event
            {
                if *ok {
                    flush(&mut streak, &mut segments);
                } else {
                    match streak.as_mut() {
                        Some((tool, count, _)) if tool == name => *count += 1,
                        _ => {
                            flush(&mut streak, &mut segments);
                            streak = Some((name.clone(), 1, output.clone()));
                        }
                    }
                }
            }
        }
        flush(&mut streak, &mut segments);
        Self { segments }
    }
}

async fn install_mem(host: &Arc<HttpToolHost>, source: &str) -> Result<(), String> {
    let reply = host
        .plugin(PluginArgs {
            source: source.to_owned(),
            install: true,
            draft: None,
        })
        .await
        .map_err(|error| format!("install mem plugin: {}", error.message))?;
    if reply.get("ok") == Some(&serde_json::Value::Bool(false)) {
        return Err(format!("install mem plugin: {}", compact(&reply)));
    }
    Ok(())
}

/// Read `mem/by_kind` for `friction` and `log`, fetching full bodies with `get`.
async fn collect_notes(host: &dyn ToolHost, attempt: &Attempt) -> Vec<CollectedNote> {
    let mut notes = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    // An agent that works in a draft keeps its friction notes there; read main
    // first, then every open draft, and dedupe by entity id.
    let mut scopes: Vec<Option<String>> = vec![None];
    if let Ok(list) = host.draft(DraftCommand::List).await {
        if let Some(drafts) = list.get("drafts").and_then(serde_json::Value::as_array) {
            scopes.extend(
                drafts
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|id| Some(id.to_owned())),
            );
        }
    }
    for kind in ["friction", "log"] {
        for scope in &scopes {
            let rows = match host
                .query(QueryArgs {
                    projection: "mem/by_kind".to_owned(),
                    limit: Some(1000),
                    key: Some(serde_json::json!([kind])),
                    window: None,
                    direction: None,
                    range: None,
                    text_prefix: None,
                    draft: scope.clone(),
                })
                .await
            {
                Ok(rows) => rows_of(rows),
                Err(_) => continue,
            };
            for row in rows {
                let Some(id) = row_id(&row) else {
                    continue;
                };
                if !seen.insert(format!("{kind}:{id}")) {
                    continue;
                }
                let title = row
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let tags = row
                    .get("tags")
                    .and_then(serde_json::Value::as_array)
                    .map(|tags| {
                        tags.iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let excerpt = row
                    .get("excerpt")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let text = match host
                    .get(GetArgs {
                        entity: Some(id.to_owned()),
                        entities: None,
                        expected_heads: None,
                        draft: scope.clone(),
                    })
                    .await
                {
                    Ok(entity) => note_text(&entity).unwrap_or(excerpt),
                    Err(_) => excerpt,
                };
                notes.push(CollectedNote {
                    dir: attempt.name.clone(),
                    kind: kind.to_owned(),
                    entry: NoteEntry { title, tags, text },
                });
            }
        }
    }
    notes
}

/// Projection rows, tolerating the node's `{ "rows": [...] }` envelope.
fn rows_of(value: serde_json::Value) -> Vec<serde_json::Value> {
    match value {
        serde_json::Value::Array(rows) => rows,
        serde_json::Value::Object(mut map) => map.remove("rows").map(rows_of).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Entity id from a projection row: a plain string, or `{"ref": "<id>"}`.
fn row_id(row: &serde_json::Value) -> Option<String> {
    match row.get("id") {
        Some(serde_json::Value::String(id)) => Some(id.clone()),
        // The node wraps a reference as `{"$ref": "<id>"}`; older shapes used
        // `{"ref": ...}`. Accept both, or every row is silently dropped.
        Some(serde_json::Value::Object(map)) => map
            .get("$ref")
            .or_else(|| map.get("ref"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        _ => None,
    }
}

fn note_text(entity: &serde_json::Value) -> Option<String> {
    if let Some(text) = entity
        .get("fields")
        .and_then(|fields| fields.get("body"))
        .and_then(serde_json::Value::as_str)
    {
        return Some(text.to_owned());
    }
    entity
        .get("traits")
        .and_then(serde_json::Value::as_object)
        .and_then(|traits| {
            traits
                .values()
                .find_map(|component| component.get("body").and_then(serde_json::Value::as_str))
        })
        .map(str::to_owned)
}

async fn start_node(
    node_bin: &Path,
    vault: &Path,
    http_port: u16,
    mcp_port: u16,
    log_path: &Path,
) -> anyhow::Result<tokio::process::Child> {
    let _ = std::fs::create_dir_all(vault);
    let log = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(log_path)
        .await
        .with_context(|| format!("open {}", log_path.display()))?;
    let stdout = log.into_std().await.try_clone()?;
    let stderr = stdout.try_clone()?;
    let mut child = tokio::process::Command::new(node_bin)
        .arg("serve")
        .arg("--data-dir")
        .arg(vault)
        .arg("--listen")
        .arg(format!("127.0.0.1:{http_port}"))
        .arg("--mcp-listen")
        .arg(format!("127.0.0.1:{mcp_port}"))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("spawn {} serve", node_bin.display()))?;
    let host = HttpToolHost::with_timeout(
        format!("http://127.0.0.1:{http_port}"),
        Duration::from_secs(2),
    )
    .map_err(|error| anyhow!("bad node url: {}", error.message))?;
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if host.status().await.is_ok() {
            return Ok(child);
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            return Err(anyhow!("node exited before becoming ready"));
        }
        if Instant::now() >= deadline {
            stop_node(&mut child).await;
            return Err(anyhow!("node did not answer status within 15s"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn stop_node(child: &mut tokio::process::Child) {
    // SIGKILL, not SIGINT: the vault is crash-safe per write, and every vault
    // here is temporary anyway. A graceful signal would need a platform
    // dependency for one shutdown that behaves the same.
    let _ = child.start_kill();
    let _ = tokio::time::timeout(STOP_TIMEOUT, child.wait()).await;
}

async fn node_version(node_bin: &Path) -> anyhow::Result<String> {
    let output = tokio::process::Command::new(node_bin)
        .arg("--version")
        .output()
        .await
        .with_context(|| format!("run {} --version", node_bin.display()))?;
    if !output.status.success() {
        return Err(anyhow!("{} --version failed", node_bin.display()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

async fn git_state() -> (String, bool) {
    let commit = tokio::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .await
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_else(|| "unknown".to_owned());
    let dirty = tokio::process::Command::new("git")
        .args(["status", "--porcelain"])
        .output()
        .await
        .ok()
        .filter(|output| output.status.success())
        .map(|output| !output.stdout.is_empty())
        .unwrap_or(false);
    (commit, dirty)
}

/// Reserve two ports per attempt, refusing the dev-memory range outright and
/// bind-checking the rest. Pure validation; the bind check happens in `run`.
fn allocate_ports(base: u16, attempts: usize) -> anyhow::Result<Vec<(u16, u16)>> {
    let mut ports = Vec::with_capacity(attempts);
    for index in 0..attempts {
        let http = check_port(base, index * 2)?;
        let mcp = check_port(base, index * 2 + 1)?;
        ports.push((http, mcp));
    }
    for (http, mcp) in &ports {
        for port in [*http, *mcp] {
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
                return Err(anyhow!(
                    "port {port} is already in use; pick another --port-base"
                ));
            }
        }
    }
    Ok(ports)
}

fn check_port(base: u16, offset: usize) -> anyhow::Result<u16> {
    let port = (base as usize)
        .checked_add(offset)
        .filter(|port| *port <= u16::MAX as usize)
        .ok_or_else(|| anyhow!("port range overflows u16 from base {base}"))? as u16;
    if (FORBIDDEN_PORT_LO..=FORBIDDEN_PORT_HI).contains(&port) {
        return Err(anyhow!(
            "port {port} is reserved for the dev memory node (8790-8793); pick another --port-base"
        ));
    }
    Ok(port)
}

/// `20261129T080000Z`. No chrono in the workspace; the date math below is the
/// standard civil-from-days algorithm, unit-tested at the epoch.
fn utc_stamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|delta| delta.as_secs())
        .unwrap_or(0);
    let (year, month, day) = civil_from_days((secs / 86400) as i64);
    let clock = secs % 86400;
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        year,
        month,
        day,
        clock / 3600,
        clock % 3600 / 60,
        clock % 60,
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146096
    } / 146097;
    let day_of_era = (shifted - era * 146097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Runs that need a human: any phase that did not finish, a crashed node, open
/// issues, or a control run that never produced a score.
fn collect_anomalies(outputs: &[AttemptOutput]) -> Vec<Anomaly> {
    let mut anomalies = Vec::new();
    for output in outputs {
        let record = &output.record;
        let mut reasons = Vec::new();
        for phase in &record.phases {
            if matches!(
                phase.outcome.as_str(),
                "timeout" | "agent_error" | "setup_failed"
            ) {
                reasons.push(format!("`{}` = {}", phase.name, phase.outcome));
            }
        }
        reasons.extend(output.control_errors.iter().cloned());
        if record.node_crashed {
            reasons.push("node_crashed".to_owned());
        }
        if record.issues > 0 {
            reasons.push(format!("issues = {}", record.issues));
        }
        if reasons.is_empty() {
            continue;
        }
        if let Some(message) = &record.agent_error {
            reasons.push(format!("detail: {message}"));
        }
        anomalies.push(Anomaly {
            dir: record.dir.clone(),
            reasons,
            log_tail: output.lifecycle_log.clone().unwrap_or_default(),
        });
    }
    anomalies
}

async fn read_tail(path: &Path) -> String {
    let Ok(text) = tokio::fs::read_to_string(path).await else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(LOG_TAIL_LINES);
    lines[start..].join("\n")
}

fn compact(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "(unserializable)".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_result(name: &str, ok: bool, output: &str) -> AgentEvent {
        AgentEvent::ToolResult {
            id: "call".to_owned(),
            name: name.to_owned(),
            ok,
            output: output.to_owned(),
        }
    }

    #[test]
    fn row_id_accepts_every_reference_shape() {
        let plain = serde_json::json!({"id": "abc", "title": "t"});
        assert_eq!(row_id(&plain).as_deref(), Some("abc"));
        let reference = serde_json::json!({"id": {"$ref": "abc"}, "title": "t"});
        assert_eq!(row_id(&reference).as_deref(), Some("abc"));
        let legacy = serde_json::json!({"id": {"ref": "abc"}, "title": "t"});
        assert_eq!(row_id(&legacy).as_deref(), Some("abc"));
        let missing = serde_json::json!({"title": "t"});
        assert_eq!(row_id(&missing), None);
    }

    #[test]
    fn rows_of_unwraps_the_envelope() {
        let rows = serde_json::json!({"rows": [{"id": "a"}, {"id": "b"}]});
        assert_eq!(rows_of(rows).len(), 2);
        assert_eq!(rows_of(serde_json::json!([{"id": "a"}])).len(), 1);
        assert!(rows_of(serde_json::json!(null)).is_empty());
    }

    #[test]
    fn repeated_errors_counts_segments_not_failures() {
        let events = vec![
            tool_result("plugin", false, "first boom"),
            tool_result("plugin", false, "second boom"),
            tool_result("query", false, "lonely"),
            tool_result("plugin", true, "ok"),
            tool_result("call", false, "a"),
            tool_result("call", false, "b"),
            tool_result("call", false, "c"),
        ];
        let metrics = Metrics::from_events(&events);
        assert_eq!(metrics.segments.len(), 2);
        assert_eq!(metrics.segments[0].tool, "plugin");
        assert_eq!(metrics.segments[0].count, 2);
        assert_eq!(metrics.segments[0].first_error, "first boom");
        assert_eq!(metrics.segments[1].tool, "call");
        assert_eq!(metrics.segments[1].count, 3);
    }

    #[test]
    fn success_breaks_a_streak() {
        let events = vec![
            tool_result("plugin", false, "x"),
            tool_result("plugin", true, "ok"),
            tool_result("plugin", false, "y"),
        ];
        let metrics = Metrics::from_events(&events);
        assert!(metrics.segments.is_empty());
    }

    #[test]
    fn other_tool_breaks_a_streak() {
        let events = vec![
            tool_result("plugin", false, "x"),
            tool_result("query", false, "y"),
        ];
        let metrics = Metrics::from_events(&events);
        assert!(metrics.segments.is_empty());
    }

    #[test]
    fn phase_prefixes_stay_on_segments() {
        let events = vec![
            tool_result("plugin", false, "x"),
            tool_result("plugin", false, "y"),
        ];
        let segments = phase_segments("store", &events);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].tool, "store/plugin");
    }

    #[test]
    fn port_base_in_reserved_range_is_refused() {
        assert!(allocate_ports(8790, 1).is_err());
        assert!(allocate_ports(8793, 1).is_err());
        // 8789 + 1 = 8790: allocation past the base still refuses.
        assert!(allocate_ports(8789, 1).is_err());
    }

    #[test]
    fn port_allocation_pairs_up_from_base() {
        // Derive the base from an OS-assigned port so the test does not depend
        // on 18800 being free while a real batch is running.
        let base = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("ephemeral port");
            listener.local_addr().expect("addr").port()
        };
        let ports = allocate_ports(base, 2).expect("free high ports");
        assert_eq!(ports, vec![(base, base + 1), (base + 2, base + 3)]);
    }

    #[test]
    fn utc_stamp_at_epoch() {
        assert_eq!(utc_stamp(SystemTime::UNIX_EPOCH), "19700101T000000Z");
    }

    fn meta_with_phases() -> TaskMeta {
        TaskMeta {
            id: "memory-recall".to_owned(),
            tags: vec!["recall".to_owned()],
            runs: 1,
            timeout_s: 1,
            holdout: false,
            phases: vec![
                PhaseMeta {
                    name: "store".to_owned(),
                    prompt: "task.md".to_owned(),
                    access: Access::Write,
                    quiz: None,
                    control: false,
                },
                PhaseMeta {
                    name: "recall".to_owned(),
                    prompt: "questions.md".to_owned(),
                    access: Access::Read,
                    quiz: Some("memory-recall".to_owned()),
                    control: true,
                },
            ],
            max_turns: None,
            max_tool_calls: None,
        }
    }

    fn sample_attempt() -> Attempt {
        Attempt {
            meta: meta_with_phases(),
            task_dir: PathBuf::from("tasks/memory-recall"),
            name: "memory-recall-1".to_owned(),
            attempt: 1,
            http_port: 18800,
            mcp_port: 18801,
        }
    }

    fn info(name: &str, access: Access, outcome: &str) -> PhaseInfo {
        PhaseInfo {
            name: name.to_owned(),
            access: access.as_str().to_owned(),
            outcome: outcome.to_owned(),
            error: None,
            turns: 1,
            tool_calls: 2,
            tool_errors: 0,
            input_tokens: 10,
            output_tokens: 5,
            duration_ms: 100,
            score: None,
            control: None,
        }
    }

    fn score(submitted: bool, correct: usize, total: usize) -> QuizScore {
        QuizScore {
            quiz: "memory-recall".to_owned(),
            score: RecallScore {
                submitted,
                correct,
                total,
                items: Vec::new(),
                answers: None,
            },
        }
    }

    fn scored(mut phase: PhaseInfo, correct: usize, total: usize) -> PhaseInfo {
        phase.score = Some(score(true, correct, total));
        phase
    }

    #[test]
    fn control_never_changes_pass_fail() {
        let attempt = sample_attempt();
        let mut recall = scored(info("recall", Access::Read, "done"), 3, 3);
        recall.control = Some(score(true, 0, 3));
        let phases = vec![info("store", Access::Write, "done"), recall];
        let record = assemble_record(&attempt, phases, &[], 0, false);
        assert!(record.checked);
        assert!(record.passed);
        assert!(record.failed.is_empty());
        let control = record.phases[1].control.as_ref().expect("control score");
        assert_eq!(control.score.correct, 0);
        // Control costs stay out of the sums.
        assert_eq!(record.turns, 2);
        assert_eq!(record.tool_calls, 4);
    }

    #[test]
    fn phase_error_after_submit_keeps_score() {
        let attempt = sample_attempt();
        let mut recall = scored(info("recall", Access::Read, "timeout"), 3, 3);
        recall.error = Some("run timed out after 1s (timeout_s)".to_owned());
        let phases = vec![info("store", Access::Write, "done"), recall];
        let record = assemble_record(&attempt, phases, &[], 0, false);
        assert_eq!(record.outcome, "timeout");
        assert_eq!(
            record.agent_error.as_deref(),
            Some("recall: run timed out after 1s (timeout_s)")
        );
        // The already-recorded score still counts.
        assert!(record.checked);
        assert!(record.passed);
        assert_eq!(
            record.phases[1]
                .score
                .as_ref()
                .expect("score")
                .score
                .correct,
            3
        );
    }

    #[test]
    fn failures_list_phase_and_item() {
        let attempt = sample_attempt();
        let mut recall = info("recall", Access::Read, "done");
        recall.score = Some(QuizScore {
            quiz: "memory-recall".to_owned(),
            score: RecallScore {
                submitted: true,
                correct: 1,
                total: 4,
                items: vec![
                    recall::RecallItem {
                        id: "q1".to_owned(),
                        status: "correct".to_owned(),
                    },
                    recall::RecallItem {
                        id: "q2".to_owned(),
                        status: "incorrect".to_owned(),
                    },
                    recall::RecallItem {
                        id: "q3".to_owned(),
                        status: "unknown".to_owned(),
                    },
                    recall::RecallItem {
                        id: "q4".to_owned(),
                        status: "missing".to_owned(),
                    },
                ],
                answers: None,
            },
        });
        let phases = vec![info("store", Access::Write, "done"), recall];
        let record = assemble_record(&attempt, phases, &[], 0, false);
        assert!(record.checked);
        assert!(!record.passed);
        assert_eq!(
            record.failed,
            vec![
                "recall/q2: incorrect",
                "recall/q3: unknown",
                "recall/q4: missing"
            ]
        );
    }

    #[test]
    fn unsubmitted_score_is_checked_but_not_passed() {
        let attempt = sample_attempt();
        let mut recall = info("recall", Access::Read, "done");
        recall.score = Some(score(false, 0, 3));
        let phases = vec![info("store", Access::Write, "done"), recall];
        let record = assemble_record(&attempt, phases, &[], 0, false);
        assert!(record.checked);
        assert!(!record.passed);
    }

    #[test]
    fn setup_failure_marks_every_phase_and_carries_the_reason() {
        let output = setup_failure(
            &sample_attempt(),
            "start node: boom".to_owned(),
            Some("log".to_owned()),
        );
        assert_eq!(output.record.outcome, "setup_failed");
        assert_eq!(
            output.record.agent_error.as_deref(),
            Some("store: start node: boom")
        );
        assert!(output
            .record
            .phases
            .iter()
            .all(|phase| phase.outcome == "setup_failed"));
        assert!(!output.record.checked);
    }

    #[test]
    fn dry_agent_is_skipped_and_honest() {
        let record = dry_record(&sample_attempt());
        assert_eq!(record.outcome, "dry_agent");
        assert!(!record.checked);
        assert!(!record.passed);
        assert!(record.failed.is_empty());
        assert_eq!(record.turns, 0);
        assert!(record
            .phases
            .iter()
            .all(|phase| phase.outcome == "skipped" && phase.score.is_none()));
        let value = serde_json::to_value(&record).expect("serializes");
        assert_eq!(value["outcome"], "dry_agent");
        assert_eq!(value["phases"][0]["outcome"], "skipped");
        assert!(value["phases"][0].get("score").is_none());
    }

    #[test]
    fn result_row_serializes_with_spec_fields() {
        let attempt = sample_attempt();
        let mut recall = scored(info("recall", Access::Read, "done"), 1, 2);
        recall.control = Some(score(true, 0, 2));
        let phases = vec![info("store", Access::Write, "done"), recall];
        let record = assemble_record(&attempt, phases, &[], 0, false);
        let value = serde_json::to_value(&record).expect("serializes");
        for field in [
            "task",
            "attempt",
            "dir",
            "outcome",
            "agent_error",
            "checked",
            "passed",
            "failed",
            "issues",
            "frictions",
            "turns",
            "tool_calls",
            "tool_errors",
            "repeated_errors",
            "input_tokens",
            "output_tokens",
            "duration_ms",
            "node_crashed",
            "phases",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        for legacy in ["reopen_ok", "export_ok", "recall"] {
            assert!(value.get(legacy).is_none(), "legacy field {legacy}");
        }
        let phase = &value["phases"][1];
        assert_eq!(phase["name"], "recall");
        assert_eq!(phase["access"], "read");
        assert_eq!(phase["score"]["quiz"], "memory-recall");
        assert_eq!(phase["score"]["correct"], 1);
        assert_eq!(phase["control"]["correct"], 0);
    }
}
