//! `synap-eval batch`: run scenarios, several attempts each, and collect
//! everything into one directory for humans.
//!
//! One attempt = one vault, one node subprocess, one agent run. Attempts run
//! concurrently under a semaphore; any failure only affects its own attempt.
//! The harness itself exits 0 once the batch is done, no matter how many
//! tasks failed: only harness problems (bad flags, missing binary,
//! unwritable output) exit non-zero.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, Context};
use clap::Args;
use serde::Serialize;
use synap_ai::{
    agent::{AgentEvent, AgentOutcome, AgentRun},
    trace::Trace,
    Agent, AgentConfig, AiError, HttpToolHost, RigModel,
};
use synap_tools::{ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolHost};
use tokio::sync::{Mutex, Semaphore};

use crate::meta::{self, TaskMeta};
use crate::model::ModelArgs;
use crate::report::{self, Anomaly};
use crate::tasks;

/// The dev memory node lives here. Batch vaults must never touch these ports.
const FORBIDDEN_PORT_LO: u16 = 8790;
const FORBIDDEN_PORT_HI: u16 = 8793;
/// How long to wait for a freshly started node to answer `status`.
const READY_TIMEOUT: Duration = Duration::from_secs(15);
/// How long to wait for a node to exit after being asked to stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// `node.log` tail length in the report.
const LOG_TAIL_LINES: usize = 20;
/// Per-request deadline for harness tool calls (reopen checks, notes).
const HOST_TIMEOUT: Duration = Duration::from_secs(120);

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
    /// System prompt file for real agent runs.
    #[arg(long, default_value = "evals/agent.md")]
    pub system_prompt_file: PathBuf,
    /// First HTTP port; each attempt takes two (`p`, `p+1`).
    #[arg(long, default_value_t = 18800)]
    pub port_base: u16,
    /// Skip the model: boot a node, install `mem`, write one friction note,
    /// then run the normal teardown. Verifies the harness without a key.
    #[arg(long)]
    pub dry_agent: bool,
}

/// One line of `<out>/results.jsonl`.
#[derive(Debug, Clone, Serialize)]
pub struct RunRecord {
    pub task: String,
    pub attempt: usize,
    pub dir: String,
    pub outcome: String,
    pub agent_error: Option<String>,
    pub checked: bool,
    pub passed: bool,
    pub failed: Vec<String>,
    pub node_crashed: bool,
    pub reopen_ok: bool,
    pub export_ok: bool,
    pub issues: usize,
    pub frictions: usize,
    pub turns: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub repeated_errors: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub duration_ms: u64,
}

/// One `mem/note` collected from a finished run.
#[derive(Debug, Clone, Serialize)]
pub struct NoteEntry {
    pub id: String,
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
    dir: PathBuf,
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
    out: PathBuf,
    results: Mutex<tokio::fs::File>,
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
    let mut attempts: Vec<(TaskMeta, PathBuf, usize)> = Vec::new();
    for (meta, dir) in &scenarios {
        // Every mode needs the prompt (dry-agent included): fail here, not
        // halfway through the batch.
        if !dir.join("task.md").is_file() {
            return Err(anyhow!(
                "scenario `{}` has no task.md in {}",
                meta.id,
                dir.display()
            ));
        }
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
        "scenarios": scenarios.iter().map(|(meta, _)| serde_json::json!({
            "id": meta.id,
            "tags": meta.tags,
            "runs": args.runs.unwrap_or(meta.runs),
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
        out: out.clone(),
        results: Mutex::new(results_file),
        collected: Mutex::new(Vec::new()),
    });

    let batch_started = Instant::now();
    let semaphore = Arc::new(Semaphore::new(args.concurrency));
    let mut pending = tokio::task::JoinSet::new();
    for ((meta, task_dir, attempt), (http_port, mcp_port)) in attempts.into_iter().zip(ports) {
        let dir = out.join(format!("{}-{attempt}", meta.id));
        let permit_owner = semaphore.clone();
        let ctx = ctx.clone();
        pending.spawn(async move {
            let _permit = permit_owner.acquire_owned().await;
            run_one(
                &ctx,
                Attempt {
                    meta,
                    task_dir,
                    dir,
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
    let anomalies = collect_anomalies(&ctx.out, &outputs).await;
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
    let _ = std::fs::create_dir_all(&attempt.dir);
    let vault = attempt.dir.join("vault");

    // Seed, then start the node.
    if let Some(seed) = attempt.meta.seed_dir(&attempt.task_dir) {
        if let Err(error) = import_seed(&ctx.node_bin, &vault, &seed).await {
            return failed_attempt(
                attempt,
                "setup_failed",
                format!("seed import failed: {error}"),
            );
        }
    }
    let url = format!("http://127.0.0.1:{}", attempt.http_port);
    let mut node = match start_node(
        &ctx.node_bin,
        &vault,
        attempt.http_port,
        attempt.mcp_port,
        &attempt.dir.join("node.log"),
    )
    .await
    {
        Ok(node) => node,
        Err(error) => {
            return failed_attempt(attempt, "node_start_failed", format!("{error}"));
        }
    };
    let host = match HttpToolHost::with_timeout(url, HOST_TIMEOUT) {
        Ok(host) => Arc::new(host),
        Err(error) => {
            stop_node(&mut node).await;
            return failed_attempt(
                attempt,
                "setup_failed",
                format!("bad node url: {}", error.message),
            );
        }
    };

    // Install `mem`.
    if let Err(message) = install_mem(&host, &ctx.mem_source).await {
        stop_node(&mut node).await;
        return failed_attempt(attempt, "setup_failed", message);
    }

    // The agent run, bounded by `timeout_s`.
    let trace_path = attempt.dir.join("trace.jsonl");
    let timeout = Duration::from_secs(attempt.meta.timeout_s.max(1));
    let mut events: Vec<AgentEvent> = Vec::new();
    let (outcome, agent_error) = if ctx.model.is_some() {
        run_agent(ctx, attempt, &host, &trace_path, timeout, &mut events).await
    } else {
        let run = dry_agent(&host, &trace_path).await;
        let error = run.error.as_ref().map(ToString::to_string);
        (run.outcome, error)
    };
    let metrics = Metrics::from_events(&events);

    // Teardown. Each step records its result but never stops the rest.
    let (checked, passed, failed) = if attempt.meta.checker {
        match tasks::check(&attempt.meta.id, host.as_ref()).await {
            Ok(failed) => {
                let passed = failed.is_empty();
                (true, passed, failed)
            }
            Err(message) => (true, false, vec![format!("checker error: {message}")]),
        }
    } else {
        (false, false, Vec::new())
    };

    let (issues_count, issues_value) = match host.describe().await {
        Ok(describe) => {
            let count = describe
                .get("issues")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            (count, describe.get("issues").cloned().unwrap_or_default())
        }
        Err(error) => (0, serde_json::json!({"error": error.message})),
    };
    let _ = std::fs::write(
        attempt.dir.join("issues.json"),
        serde_json::to_string_pretty(&issues_value).unwrap_or_default(),
    );

    let notes = collect_notes(host.as_ref(), attempt).await;
    let notes_value = serde_json::json!({
        "friction": notes.iter().filter(|note| note.kind == "friction").map(|note| &note.entry).collect::<Vec<_>>(),
        "log": notes.iter().filter(|note| note.kind == "log").map(|note| &note.entry).collect::<Vec<_>>(),
    });
    let _ = std::fs::write(
        attempt.dir.join("notes.json"),
        serde_json::to_string_pretty(&notes_value).unwrap_or_default(),
    );
    let frictions = notes.iter().filter(|note| note.kind == "friction").count();

    let node_crashed = matches!(node.try_wait(), Ok(Some(_)));
    stop_node(&mut node).await;

    let reopen_ok = reopen(
        &ctx.node_bin,
        &vault,
        attempt.http_port,
        attempt.mcp_port,
        &attempt.dir.join("reopen.log"),
    )
    .await;
    // A failed export keeps its stderr in `export.log`; the report's anomaly
    // section points at the run directory, the reason stays next to it.
    let export_ok = match export(&ctx.node_bin, &vault, &attempt.dir.join("export")).await {
        Ok(()) => true,
        Err(error) => {
            let _ = std::fs::write(attempt.dir.join("export.log"), format!("{error}\n"));
            false
        }
    };

    let outcome_name = match &agent_error {
        // Only the harness's own `timeout_s` message carries this suffix; a
        // model-level "timed out after Ns" stays `agent_error`.
        Some(message) if message.contains("(timeout_s)") => "timeout",
        Some(_) => "agent_error",
        None => "done",
    };

    AttemptOutput {
        record: RunRecord {
            task: attempt.meta.id.clone(),
            attempt: attempt.attempt,
            dir: attempt.name.clone(),
            outcome: outcome_name.to_owned(),
            agent_error,
            checked,
            passed,
            failed,
            node_crashed,
            reopen_ok,
            export_ok,
            issues: issues_count,
            frictions,
            turns: outcome.turns,
            tool_calls: outcome.tool_calls,
            tool_errors: metrics.tool_errors,
            repeated_errors: metrics.segments.len(),
            input_tokens: outcome.usage.input_tokens,
            output_tokens: outcome.usage.output_tokens,
            duration_ms: 0,
        },
        notes,
        segments: metrics.segments,
    }
}

fn failed_attempt(attempt: &Attempt, outcome: &str, message: String) -> AttemptOutput {
    AttemptOutput {
        record: RunRecord {
            task: attempt.meta.id.clone(),
            attempt: attempt.attempt,
            dir: attempt.name.clone(),
            outcome: outcome.to_owned(),
            agent_error: Some(message),
            checked: false,
            passed: false,
            failed: Vec::new(),
            node_crashed: false,
            reopen_ok: false,
            export_ok: false,
            issues: 0,
            frictions: 0,
            turns: 0,
            tool_calls: 0,
            tool_errors: 0,
            repeated_errors: 0,
            input_tokens: 0,
            output_tokens: 0,
            duration_ms: 0,
        },
        notes: Vec::new(),
        segments: Vec::new(),
    }
}

/// A real model run. Events go to `trace.jsonl` and into `events` for metrics.
async fn run_agent(
    ctx: &Ctx,
    attempt: &Attempt,
    host: &Arc<HttpToolHost>,
    trace_path: &Path,
    timeout: Duration,
    events: &mut Vec<AgentEvent>,
) -> (AgentOutcome, Option<String>) {
    let prompt = match std::fs::read_to_string(attempt.task_dir.join("task.md")) {
        Ok(prompt) => prompt,
        Err(error) => {
            return (
                AgentOutcome {
                    text: String::new(),
                    turns: 0,
                    tool_calls: 0,
                    usage: synap_ai::model::Usage::default(),
                },
                Some(format!("read task.md: {error}")),
            );
        }
    };
    let agent = Agent::new(
        ctx.model.clone().expect("real run has a model"),
        host.clone(),
        AgentConfig {
            system_prompt: ctx.system_prompt.clone().unwrap_or_default(),
            max_turns: attempt.meta.turns(24),
            max_tool_calls: attempt.meta.tool_calls(64),
            max_tool_output_bytes: 32 * 1024,
            temperature: ctx.temperature,
            model_timeout: Duration::from_secs(120),
            tool_timeout: Duration::from_secs(300),
        },
    );
    let (events_tx, mut events_rx) = tokio::sync::mpsc::channel(64);
    let mut trace = match Trace::create(trace_path).await {
        Ok(trace) => Some(trace),
        Err(error) => {
            eprintln!("batch: {}: cannot open trace: {error}", attempt.name);
            None
        }
    };
    let collector = tokio::spawn(async move {
        let mut collected = Vec::new();
        while let Some(event) = events_rx.recv().await {
            if let Some(trace) = trace.as_mut() {
                let _ = trace.event(&event).await;
            }
            collected.push(event);
        }
        collected
    });
    let outcome =
        tokio::time::timeout(timeout, agent.run_with_events(prompt, Some(events_tx))).await;
    let collected = collector.await.unwrap_or_default();
    events.extend(collected);
    match outcome {
        Ok(run) => {
            let error = run.error.as_ref().map(ToString::to_string);
            (run.outcome, error)
        }
        Err(_) => {
            // The trace survived the timeout: count what actually happened
            // instead of reporting zeros that contradict `trace.jsonl`.
            let (turns, tool_calls) = count_progress(events);
            (
                AgentOutcome {
                    text: String::new(),
                    turns,
                    tool_calls,
                    usage: synap_ai::model::Usage::default(),
                },
                Some(format!(
                    "run timed out after {}s (timeout_s)",
                    timeout.as_secs()
                )),
            )
        }
    }
}

/// Turns and tool calls visible in the trace so far. Used when a timeout
/// drops the run before `AgentOutcome` exists.
fn count_progress(events: &[AgentEvent]) -> (usize, usize) {
    let turns = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::Turn { .. }))
        .count();
    let tool_calls = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::ToolCall { .. }))
        .count();
    (turns, tool_calls)
}

/// The `--dry-agent` stand-in: one friction note, no model.
async fn dry_agent(host: &Arc<HttpToolHost>, trace_path: &Path) -> AgentRun {
    let _ = Trace::create(trace_path).await;
    let outcome = AgentOutcome {
        text: "dry-agent".to_owned(),
        turns: 0,
        tool_calls: 1,
        usage: synap_ai::model::Usage::default(),
    };
    let error = match host
        .construct(ConstructArgs {
            schema: "mem/note@1".to_owned(),
            args: serde_json::json!({
                "kind": "friction",
                "title": "dry-agent 自检：harness 通路",
                "text": "现象：dry-agent 只验证 harness 通路，不调模型\n期望：起节点、装 mem、写摩擦、收尾全走通\n代价：无",
                "tags": ["dry-run"],
            }),
        })
        .await
    {
        Ok(_) => None,
        Err(error) => Some(AiError::Stopped(format!("dry-agent note: {}", error.message))),
    };
    AgentRun { outcome, error }
}

struct Metrics {
    tool_errors: usize,
    segments: Vec<ErrorSegment>,
}

impl Metrics {
    fn from_events(events: &[AgentEvent]) -> Self {
        let mut tool_errors = 0;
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
                    tool_errors += 1;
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
        Self {
            tool_errors,
            segments,
        }
    }
}

async fn install_mem(host: &Arc<HttpToolHost>, source: &str) -> Result<(), String> {
    let reply = host
        .plugin(PluginArgs {
            source: source.to_owned(),
            install: true,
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
    for kind in ["friction", "log"] {
        let rows = match host
            .query(QueryArgs {
                projection: "mem/by_kind".to_owned(),
                limit: Some(1000),
                key: Some(serde_json::json!([kind])),
            })
            .await
        {
            Ok(rows) => crate::tasks::rows_of(rows),
            Err(_) => continue,
        };
        for row in rows {
            let Some(id) = row_id(&row) else {
                continue;
            };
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
                    entity: id.to_owned(),
                })
                .await
            {
                Ok(entity) => note_text(&entity).unwrap_or(excerpt),
                Err(_) => excerpt,
            };
            notes.push(CollectedNote {
                dir: attempt.name.clone(),
                kind: kind.to_owned(),
                entry: NoteEntry {
                    id: id.to_owned(),
                    title,
                    tags,
                    text,
                },
            });
        }
    }
    notes
}

/// Entity id from a projection row: a plain string, or `{"ref": "<id>"}`.
fn row_id(row: &serde_json::Value) -> Option<String> {
    match row.get("id") {
        Some(serde_json::Value::String(id)) => Some(id.clone()),
        Some(serde_json::Value::Object(map)) => map
            .get("ref")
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

async fn import_seed(node_bin: &Path, vault: &Path, seed: &Path) -> anyhow::Result<()> {
    let output = tokio::process::Command::new(node_bin)
        .arg("import")
        .arg("--data-dir")
        .arg(vault)
        .arg("--from")
        .arg(seed)
        .output()
        .await
        .with_context(|| format!("run {} import", node_bin.display()))?;
    if !output.status.success() {
        return Err(anyhow!(
            "{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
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
    // SIGKILL, not SIGINT: the vault is crash-safe per write, and `reopen`
    // below proves it. A graceful signal would need a platform dependency
    // for one shutdown that behaves the same.
    let _ = child.start_kill();
    let _ = tokio::time::timeout(STOP_TIMEOUT, child.wait()).await;
}

/// Restart the same vault, check `status` and `describe` once. `true` only
/// when the vault reopens cleanly. A failed reopen keeps `reopen.log` so the
/// reason stays in the run directory next to `node.log`.
async fn reopen(
    node_bin: &Path,
    vault: &Path,
    http_port: u16,
    mcp_port: u16,
    log_path: &Path,
) -> bool {
    let mut node = match start_node(node_bin, vault, http_port, mcp_port, log_path).await {
        Ok(node) => node,
        Err(error) => {
            // Append: the log already holds whatever the node printed before dying.
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_path)
            {
                let _ = writeln!(file, "reopen failed to start: {error}");
            }
            return false;
        }
    };
    let ok = match HttpToolHost::with_timeout(format!("http://127.0.0.1:{http_port}"), HOST_TIMEOUT)
    {
        Ok(host) => host.status().await.is_ok() && host.describe().await.is_ok(),
        Err(_) => false,
    };
    stop_node(&mut node).await;
    if ok {
        let _ = std::fs::remove_file(log_path);
    }
    ok
}

async fn export(node_bin: &Path, vault: &Path, out: &Path) -> anyhow::Result<()> {
    let output = tokio::process::Command::new(node_bin)
        .arg("export")
        .arg("--data-dir")
        .arg(vault)
        .arg("--out")
        .arg(out)
        .output()
        .await
        .with_context(|| format!("run {} export", node_bin.display()))?;
    if !output.status.success() {
        return Err(anyhow!(
            "{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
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

async fn collect_anomalies(out: &Path, outputs: &[AttemptOutput]) -> Vec<Anomaly> {
    let mut anomalies = Vec::new();
    for output in outputs {
        let record = &output.record;
        let mut reasons = Vec::new();
        if record.outcome == "node_start_failed" {
            reasons.push("node_start_failed".to_owned());
        }
        if record.outcome == "setup_failed" {
            reasons.push("setup_failed".to_owned());
        }
        if record.node_crashed {
            reasons.push("node_crashed".to_owned());
        }
        if !record.reopen_ok {
            reasons.push("reopen_ok = false".to_owned());
        }
        if !record.export_ok {
            reasons.push("export_ok = false".to_owned());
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
        let log_tail = read_tail(&out.join(&record.dir).join("node.log")).await;
        anomalies.push(Anomaly {
            dir: record.dir.clone(),
            reasons,
            log_tail,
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
    fn row_id_accepts_both_shapes() {
        let plain = serde_json::json!({"id": "abc", "title": "t"});
        assert_eq!(row_id(&plain).as_deref(), Some("abc"));
        let reference = serde_json::json!({"id": {"ref": "abc"}, "title": "t"});
        assert_eq!(row_id(&reference).as_deref(), Some("abc"));
        let missing = serde_json::json!({"title": "t"});
        assert_eq!(row_id(&missing), None);
    }

    #[test]
    fn timeout_counts_progress_from_trace() {
        let events = vec![
            AgentEvent::Turn { turn: 1 },
            AgentEvent::ToolCall {
                id: "call".to_owned(),
                name: "plugin".to_owned(),
                arguments: serde_json::json!({}),
            },
            tool_result("plugin", false, "boom"),
            AgentEvent::Turn { turn: 2 },
        ];
        assert_eq!(count_progress(&events), (2, 1));
        assert_eq!(count_progress(&[]), (0, 0));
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
        assert_eq!(metrics.tool_errors, 6);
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
        assert_eq!(metrics.tool_errors, 2);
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
    fn port_base_in_reserved_range_is_refused() {
        assert!(allocate_ports(8790, 1).is_err());
        assert!(allocate_ports(8793, 1).is_err());
        // 8789 + 1 = 8790: allocation past the base still refuses.
        assert!(allocate_ports(8789, 1).is_err());
    }

    #[test]
    fn port_allocation_pairs_up_from_base() {
        let ports = allocate_ports(18800, 3).expect("free high ports");
        assert_eq!(ports, vec![(18800, 18801), (18802, 18803), (18804, 18805)]);
    }

    #[test]
    fn utc_stamp_at_epoch() {
        assert_eq!(utc_stamp(SystemTime::UNIX_EPOCH), "19700101T000000Z");
    }

    #[test]
    fn result_row_serializes_with_spec_fields() {
        let record = RunRecord {
            task: "grades-basic".to_owned(),
            attempt: 1,
            dir: "grades-basic-1".to_owned(),
            outcome: "done".to_owned(),
            agent_error: None,
            checked: true,
            passed: false,
            failed: vec!["x".to_owned()],
            node_crashed: false,
            reopen_ok: true,
            export_ok: true,
            issues: 0,
            frictions: 2,
            turns: 18,
            tool_calls: 41,
            tool_errors: 7,
            repeated_errors: 2,
            input_tokens: 0,
            output_tokens: 0,
            duration_ms: 0,
        };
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
            "node_crashed",
            "reopen_ok",
            "export_ok",
            "issues",
            "frictions",
            "turns",
            "tool_calls",
            "tool_errors",
            "repeated_errors",
            "input_tokens",
            "output_tokens",
            "duration_ms",
        ] {
            assert!(value.get(field).is_some(), "missing {field}");
        }
        assert_eq!(value["outcome"], "done");
        assert_eq!(value["repeated_errors"], 2);
    }
}
