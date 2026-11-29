//! Reference Synap agent.
//!
//! Runs a prompt against a node through the same tool surface an external
//! agent sees. Used by the evaluation harness and for manual checks; the
//! host's AI panel links `synap-ai` directly instead of spawning this binary.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context};
use clap::Parser;
use synap_ai::{agent::AgentEvent, system_prompt, Agent, AgentConfig, HttpToolHost, RigModel};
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
    /// System prompt file. Defaults to one built from `describe`.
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
    let host = HttpToolHost::new(cli.url.clone()).map_err(|error| anyhow!(error))?;
    let describe = host.describe().await.map_err(|error| {
        anyhow!(
            "cannot describe the vault at {}: {}",
            cli.url,
            error.message
        )
    })?;
    if cli.check {
        let schemas = describe
            .get("schemas")
            .and_then(|value| value.as_array())
            .map(Vec::len)
            .unwrap_or(0);
        let projections = describe
            .get("projections")
            .and_then(|value| value.as_array())
            .map(Vec::len)
            .unwrap_or(0);
        let issues = describe
            .get("issues")
            .and_then(|value| value.as_array())
            .map(Vec::len)
            .unwrap_or(0);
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
        None => system_prompt(&describe, None),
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
        },
    );

    let (events_tx, mut events_rx) = mpsc::channel(64);
    let trace = cli.trace.clone();
    let quiet = cli.quiet;
    let printer = tokio::spawn(async move {
        while let Some(event) = events_rx.recv().await {
            if let Some(path) = &trace {
                let _ = synap_ai::trace::append(path, &event).await;
            }
            if quiet {
                continue;
            }
            match &event {
                AgentEvent::Text { text } => println!("{text}"),
                AgentEvent::ToolCall { name, arguments, .. } => {
                    eprintln!("→ {name} {}", compact(arguments));
                }
                AgentEvent::ToolResult { name, ok, output, .. } => {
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
                AgentEvent::Turn { .. } | AgentEvent::Error { .. } => {}
            }
        }
    });

    let result = agent.run_with_events(prompt, Some(events_tx)).await;
    let _ = printer.await;
    let outcome = result.map_err(|error| anyhow!(error.to_string()))?;
    if !quiet {
        eprintln!("final: {} chars", outcome.text.len());
    }
    Ok(())
}

fn compact(value: &serde_json::Value) -> String {
    let text = serde_json::to_string(value).unwrap_or_default();
    if text.len() <= 160 {
        text
    } else {
        format!("{}…", &text[..text.floor_char_boundary(160)])
    }
}
