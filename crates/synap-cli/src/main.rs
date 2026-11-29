//! `synap-cli`: stdio ↔ MCP HTTP bridge.
//!
//! Reads newline-delimited JSON-RPC from stdin, forwards each message to the
//! node's AI listener, and writes the responses back to stdout. It holds the
//! `Mcp-Session-Id` and negotiated protocol version for the life of the
//! process, so an MCP client that only speaks stdio can use a node that only
//! serves HTTP.

use std::io::{BufRead, Write};
use std::time::Duration;

use anyhow::{anyhow, Context};
use clap::Parser;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::Value;

#[derive(Debug, Parser)]
#[command(
    name = "synap-cli",
    version,
    about = "Forward MCP JSON-RPC from stdin to a Synap node over HTTP"
)]
struct Cli {
    /// MCP endpoint on the node's AI listener.
    #[arg(
        long,
        env = "SYNAP_MCP_URL",
        default_value = "http://127.0.0.1:8791/mcp"
    )]
    url: String,
    /// Deadline for one HTTP round trip, in seconds.
    #[arg(long, default_value_t = 300)]
    timeout_s: u64,
}

#[derive(Default)]
struct Session {
    id: Option<String>,
    protocol: Option<String>,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let client = Client::builder()
        .timeout(Duration::from_secs(cli.timeout_s.max(1)))
        .build()
        .context("build http client")?;
    let mut session = Session::default();
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();

    for line in stdin.lock().lines() {
        let line = line.context("read stdin")?;
        if line.trim().is_empty() {
            continue;
        }
        let id = request_id(&line);
        match forward(&client, &cli.url, &line, &mut session) {
            Ok(messages) => {
                for message in messages {
                    writeln!(stdout, "{message}").context("write stdout")?;
                }
                stdout.flush().context("flush stdout")?;
            }
            Err(error) => {
                eprintln!("synap-cli: {error:#}");
                if let Some(id) = id {
                    let body = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": error.to_string() },
                    });
                    writeln!(stdout, "{body}").context("write stdout")?;
                    stdout.flush().context("flush stdout")?;
                }
            }
        }
    }
    Ok(())
}

fn request_id(line: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(line).ok()?;
    match value {
        Value::Object(object) => object.get("id").cloned(),
        _ => None,
    }
}

fn forward(
    client: &Client,
    url: &str,
    body: &str,
    session: &mut Session,
) -> anyhow::Result<Vec<String>> {
    let mut request = client
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .body(body.to_owned());
    if let Some(id) = &session.id {
        request = request.header("Mcp-Session-Id", id);
    }
    if let Some(protocol) = &session.protocol {
        request = request.header("MCP-Protocol-Version", protocol);
    }

    let response = request.send().context("post to MCP endpoint")?;
    let status = response.status();
    remember_session(response.headers(), session);

    if status == reqwest::StatusCode::ACCEPTED || status == reqwest::StatusCode::NO_CONTENT {
        return Ok(Vec::new());
    }
    let is_event_stream = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    let text = response.text().context("read MCP response")?;
    if !status.is_success() {
        return Err(anyhow!("MCP HTTP {status}: {text}"));
    }
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }

    let messages = if is_event_stream {
        sse_data(&text)
    } else {
        vec![text.trim().to_owned()]
    };
    for message in &messages {
        remember_protocol(message, session);
    }
    Ok(messages)
}

fn remember_session(headers: &HeaderMap, session: &mut Session) {
    let value = headers
        .get("mcp-session-id")
        .and_then(|value| HeaderValue::to_str(value).ok());
    if let Some(value) = value {
        session.id = Some(value.to_owned());
    }
}

fn remember_protocol(message: &str, session: &mut Session) {
    let Some(result) = serde_json::from_str::<Value>(message)
        .ok()
        .and_then(|value| value.get("result").cloned())
    else {
        return;
    };
    if let Some(protocol) = result.get("protocolVersion").and_then(Value::as_str) {
        session.protocol = Some(protocol.to_owned());
    }
}

/// Payloads of the `data:` lines in an SSE body, one per event.
fn sse_data(body: &str) -> Vec<String> {
    let normalized = body.replace("\r\n", "\n");
    let mut messages = Vec::new();
    let mut event = Vec::new();
    for line in normalized.split('\n') {
        if line.is_empty() {
            flush_event(&mut event, &mut messages);
        } else if let Some(data) = line.strip_prefix("data:") {
            event.push(data.strip_prefix(' ').unwrap_or(data));
        }
    }
    flush_event(&mut event, &mut messages);
    messages
}

fn flush_event(event: &mut Vec<&str>, messages: &mut Vec<String>) {
    if event.is_empty() {
        return;
    }
    let data = event.join("\n");
    event.clear();
    if !data.trim().is_empty() {
        messages.push(data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_events_become_one_message_each() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1}\n\n\
                    id: 2\nretry: 1000\ndata: {\"jsonrpc\":\"2.0\",\"id\":2}\n\n";
        assert_eq!(
            sse_data(body),
            vec![
                "{\"jsonrpc\":\"2.0\",\"id\":1}".to_owned(),
                "{\"jsonrpc\":\"2.0\",\"id\":2}".to_owned()
            ]
        );
    }

    #[test]
    fn request_id_is_read_from_requests_only() {
        assert_eq!(
            request_id(r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#),
            Some(serde_json::json!(7))
        );
        assert_eq!(
            request_id(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            None
        );
    }
}
