//! Reference Synap agent.
//!
//! Runs a prompt against a node through the same tool surface an external
//! agent sees. Used by the evaluation harness and for manual checks; the
//! host's AI panel links `synap-ai` directly instead of spawning this binary.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context};
use clap::Parser;
use synap_ai::{agent::AgentEvent, trace::Trace, Agent, AgentConfig, HttpToolHost, RigModel};
use synap_tools::ToolHost;
use tokio::sync::mpsc;

#[derive(Debug, Parser)]
#[command(name = "synap-agent", about = "Run a prompt against a Synap node")]
struct Cli {
    /// Node base URL.
    #[arg(long, env = "SYNAP_NODE_URL", default_value = "http://127.0.0.1:8790")]
    url: String,
    /// Model id, e.g. `gpt-4.1` or a gateway's model name.
    #[arg(long, env = "SYNAP_AI_MODEL")]
    model: Option<String>,
    /// OpenAI-compatible base URL. Defaults to the provider default.
    #[arg(long, env = "SYNAP_AI_BASE_URL")]
    base_url: Option<String>,
    /// API key. Prefer `SYNAP_AI_API_KEY` or `OPENAI_API_KEY`.
    #[arg(long, env = "SYNAP_AI_API_KEY", hide_env_values = true)]
    api_key: Option<String>,
    /// System prompt file. Defaults to the built-in one.
    #[arg(long)]
    system_prompt_file: Option<PathBuf>,
    /// The task for this run. Reads stdin when omitted.
    #[arg(long, short)]
    prompt: Option<String>,
    /// Maximum model turns.
    #[arg(long, default_value_t = 24)]
    max_turns: usize,
    /// Maximum tool calls.
    #[arg(long, default_value_t = 64)]
    max_tool_calls: usize,
    /// Deadline for one model turn, in seconds.
    #[arg(long, default_value_t = 120)]
    model_timeout_s: u64,
    /// Deadline for one tool call, in seconds.
    #[arg(long, default_value_t = 300)]
    tool_timeout_s: u64,
    /// Sampling temperature.
    #[arg(long)]
    temperature: Option<f64>,
    /// Write the JSONL event trace here.
    #[arg(long)]
    trace: Option<PathBuf>,
    /// Do not print tool traffic to stderr.
    #[arg(long)]
    quiet: bool,
    /// Only connect, call `describe`, print a summary and exit.
    #[arg(long)]
    check: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let host = HttpToolHost::with_timeout(
        cli.url.clone(),
        Duration::from_secs(cli.tool_timeout_s.max(1)),
    )
    .map_err(|error| anyhow!(error))?;

    if cli.check {
        let describe = host.describe().await.map_err(|error| {
            anyhow!(
                "cannot describe the vault at {}: {}",
                cli.url,
                error.message
            )
        })?;
        let schemas = count(&describe, "schemas");
        let projections = count(&describe, "projections");
        let issues = count(&describe, "issues");
        println!(
            "{}: {schemas} schemas, {projections} projections, {issues} issues",
            cli.url
        );
        return Ok(());
    }

    let model_id = cli
        .model
        .clone()
        .ok_or_else(|| anyhow!("no model: pass --model or set SYNAP_AI_MODEL"))?;
    let api_key = cli
        .api_key
        .or_else(|| std::env::var("OPENAI_API_KEY").ok())
        .ok_or_else(|| {
            anyhow!("no API key: pass --api-key or set SYNAP_AI_API_KEY/OPENAI_API_KEY")
        })?;
    let prompt = match cli.prompt {
        Some(prompt) => prompt,
        None => {
            use std::io::Read;
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .context("read prompt from stdin")?;
            text
        }
    };
    let system_prompt = match &cli.system_prompt_file {
        Some(path) => std::fs::read_to_string(path)
            .with_context(|| format!("read system prompt {}", path.display()))?,
        None => synap_ai::system_prompt(None),
    };

    let model = Arc::new(RigModel::openai_compatible(
        api_key,
        cli.base_url.clone(),
        model_id,
    ));
    let agent = Agent::new(
        model,
        Arc::new(host),
        AgentConfig {
            system_prompt,
            max_turns: cli.max_turns,
            max_tool_calls: cli.max_tool_calls,
            max_tool_output_bytes: 32 * 1024,
            temperature: cli.temperature,
            model_timeout: Duration::from_secs(cli.model_timeout_s.max(1)),
            tool_timeout: Duration::from_secs(cli.tool_timeout_s.max(1)),
        },
    );

    let (events_tx, mut events_rx) = mpsc::channel(64);
    let mut trace = match &cli.trace {
        Some(path) => Some(
            Trace::create(path)
                .await
                .with_context(|| format!("open trace {}", path.display()))?,
        ),
        None => None,
    };
    let quiet = cli.quiet;
    let printer = tokio::spawn(async move {
        let mut trace_failed = false;
        while let Some(event) = events_rx.recv().await {
            if let Some(trace) = trace.as_mut() {
                if let Err(error) = trace.event(&event).await {
                    if !trace_failed {
                        eprintln!("trace write failed: {error}");
                        trace_failed = true;
                    }
                }
            }
            if quiet {
                continue;
            }
            match &event {
                AgentEvent::Text { text } => println!("{text}"),
                AgentEvent::ToolCall {
                    name, arguments, ..
                } => {
                    eprintln!("→ {name} {}", compact(arguments));
                }
                AgentEvent::ToolResult {
                    name, ok, output, ..
                } => {
                    eprintln!(
                        "← {name} {} ({} bytes)",
                        if *ok { "ok" } else { "error" },
                        output.len()
                    );
                }
                AgentEvent::Done {
                    turns,
                    tool_calls,
                    input_tokens,
                    output_tokens,
                    ..
                } => eprintln!(
                    "done: {turns} turns, {tool_calls} tool calls, {input_tokens}+{output_tokens} tokens"
                ),
                AgentEvent::Error {
                    message,
                    turns,
                    tool_calls,
                    input_tokens,
                    output_tokens,
                } => eprintln!(
                    "failed: {message} ({turns} turns, {tool_calls} tool calls, {input_tokens}+{output_tokens} tokens)"
                ),
                AgentEvent::Turn { .. } => {}
            }
        }
    });

    let report = agent.run_with_events(prompt, Some(events_tx)).await;
    let _ = printer.await;
    if !cli.quiet {
        eprintln!(
            "run: {} turns, {} tool calls, {}+{} tokens",
            report.outcome.turns,
            report.outcome.tool_calls,
            report.outcome.usage.input_tokens,
            report.outcome.usage.output_tokens
        );
    }
    match report.error {
        Some(error) => Err(anyhow!(error.to_string())),
        None => Ok(()),
    }
}

fn count(describe: &serde_json::Value, key: &str) -> usize {
    describe
        .get(key)
        .and_then(|value| value.as_array())
        .map(Vec::len)
        .unwrap_or(0)
}

fn compact(value: &serde_json::Value) -> String {
    let text = serde_json::to_string(value).unwrap_or_default();
    if text.len() <= 160 {
        text
    } else {
        format!("{}…", &text[..text.floor_char_boundary(160)])
    }
}
