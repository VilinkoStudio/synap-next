//! What the model, the trace and the HTTP transport may see of entity data.
//!
//! These tests pin the projection at the tool boundary, not at the prompt:
//! every value that reaches a `ModelRequest`, an `AgentEvent`/trace line, or a
//! `ToolHost` result must already be free of the settings key.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use synap_surface::{DraftCommand, Library, LibraryError, MetadataQuery, VaultFacts};
use synap_tools::redact::REDACTED;
use synap_tools::ToolHost;

use crate::agent::{Agent, AgentConfig, AgentEvent};
use crate::http::HttpToolHost;
use crate::library::LibraryToolHost;
use crate::model::{ChatMessage, ChatModel, ModelError, ModelReply, ModelRequest, ModelToolCall};
use crate::trace::Trace;

const SENTINEL: &str = "sentinel-2f6d1c8a-not-a-real-key";
const SETTINGS_ID: &str = "0193a000-0000-7000-8000-000000000001";
const NOTE_ID: &str = "0193a000-0000-7000-8000-000000000002";

fn settings_entity() -> Value {
    json!({
        "id": SETTINGS_ID,
        "schema_id": "synap.settings/model_service@1",
        "deleted": false,
        "heads": 1,
        "history": [
            { "block": "aa11", "at_ms": 1, "deleted": false },
            { "block": "aa10", "at_ms": 0, "deleted": false },
        ],
        "schema": "synap.settings/model_service@1",
        "fields": {
            "base_url": "https://a.example",
            "model": "first",
            "api_key": SENTINEL,
            "revision": 1,
        },
        "traits": {
            "synap.settings/ModelService@1": {
                "base_url": "https://a.example",
                "model": "first",
                "revision": 1,
            },
        },
    })
}

/// An ordinary entity whose schema happens to have a field with the same name.
fn note_entity() -> Value {
    json!({
        "id": NOTE_ID,
        "schema_id": "me.vault/credential_note@1",
        "deleted": false,
        "heads": 1,
        "history": [{ "block": "bb01", "at_ms": 1, "deleted": false }],
        "schema": "me.vault/credential_note@1",
        "fields": { "title": "note", "api_key": "kept-value" },
        "traits": { "std/Titled@1": { "title": "note" } },
    })
}

fn changeset() -> Value {
    json!({
        "draft": "d1",
        "main_moved": false,
        "root": "cc01",
        "steps": [{
            "tool": "plugin",
            "ok": true,
            "migration": {
                "migrated": 0,
                "failed": [{
                    "entity": SETTINGS_ID,
                    "error": "api_key: expected text",
                    "record": { "$self": {
                        "base_url": "https://a.example",
                        "model": "first",
                        "api_key": SENTINEL,
                        "revision": 1,
                    }},
                }],
            },
        }],
        "definitions": [],
        "migration": { "migrated": 0, "failed": [] },
        "entities": {
            "created": 0,
            "changed": 1,
            "deleted": 0,
            "sample": [{
                "id": SETTINGS_ID,
                "kind": "changed",
                "before": { "$self": {
                    "base_url": "https://a.example",
                    "model": "first",
                    "api_key": SENTINEL,
                    "revision": 1,
                }},
                "after": { "$self": {
                    "base_url": "https://b.example",
                    "model": "first",
                    "api_key": SENTINEL,
                    "revision": 2,
                }},
            }],
        },
        "projections": [],
    })
}

struct StubVault;

impl VaultFacts for StubVault {
    fn root(&self) -> Result<Option<String>, String> {
        Ok(Some("root".to_owned()))
    }

    fn custody(&self) -> Result<String, String> {
        Ok("embedded".to_owned())
    }
}

impl Library for StubVault {
    fn create_entity(&self, _: &str, _: Value) -> Result<String, LibraryError> {
        unreachable!("writes go through the draft tool")
    }

    fn delete_in(&self, _: &str, _: Option<&str>) -> Result<(), LibraryError> {
        unreachable!("writes go through the draft tool")
    }

    fn call_entity(&self, _: &str, _: &str, _: &str, _: Value) -> Result<(), LibraryError> {
        self.call_in("", "", "", Value::Null, None)
    }

    fn search(&self, _: &str, _: usize, _: Option<&str>) -> Result<Vec<Value>, LibraryError> {
        Ok(Vec::new())
    }

    fn rows(&self, _: &str, _: Option<Value>, _: usize) -> Result<Vec<Value>, LibraryError> {
        Ok(Vec::new())
    }

    fn metadata(&self, _: MetadataQuery, _: Option<&str>) -> Result<Value, LibraryError> {
        Ok(json!({ "schemas": [] }))
    }

    fn get_entity(&self, entity: &str) -> Result<Value, LibraryError> {
        self.get_in(entity, None)
    }

    fn plugin(&self, _: &str, _: bool, _: Option<&str>) -> Result<Value, LibraryError> {
        Ok(changeset())
    }

    fn stage_remove_view(&self, _: &str, _: &str) -> Result<Value, LibraryError> {
        unreachable!("the tool host does not remove views")
    }

    fn create_in(&self, _: &str, _: Value, _: Option<&str>) -> Result<String, LibraryError> {
        Ok("0193a000-0000-7000-8000-0000000000ff".to_owned())
    }

    fn attach_in(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Value,
        _: Option<&str>,
    ) -> Result<String, LibraryError> {
        Ok("0193a000-0000-7000-8000-0000000000aa".to_owned())
    }

    fn call_in(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Value,
        _: Option<&str>,
    ) -> Result<(), LibraryError> {
        Ok(())
    }

    fn read_group_in(&self, _: Value, _: Option<&str>) -> Result<Value, LibraryError> {
        Ok(json!({}))
    }

    fn rows_in(
        &self,
        _: &str,
        _: Option<Value>,
        _: usize,
        _: Option<&str>,
    ) -> Result<Vec<Value>, LibraryError> {
        Ok(Vec::new())
    }

    fn get_in(&self, entity: &str, _: Option<&str>) -> Result<Value, LibraryError> {
        match entity {
            SETTINGS_ID => Ok(settings_entity()),
            NOTE_ID => Ok(note_entity()),
            other => Err(LibraryError::not_found(format!("no entity `{other}`"))),
        }
    }

    fn draft(&self, command: DraftCommand) -> Result<Value, LibraryError> {
        match command {
            DraftCommand::Changeset { .. } => Ok(changeset()),
            _ => Ok(json!({ "draft": "d1" })),
        }
    }
}

struct Scripted {
    replies: Mutex<VecDeque<ModelReply>>,
    requests: Mutex<Vec<ModelRequest>>,
}

impl Scripted {
    fn new(replies: Vec<ModelReply>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ChatModel for Scripted {
    async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelError> {
        self.requests.lock().unwrap().push(request);
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| ModelError::new("script exhausted"))
    }

    fn name(&self) -> &str {
        "scripted"
    }
}

fn call(id: &str, name: &str, arguments: Value) -> ModelToolCall {
    ModelToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
    }
}

fn reply(text: Option<&str>, tool_calls: Vec<ModelToolCall>) -> ModelReply {
    ModelReply {
        text: text.map(str::to_owned),
        tool_calls,
        usage: Default::default(),
    }
}

fn agent_with(model: Arc<Scripted>, host: Arc<LibraryToolHost>, answer_only: bool) -> Agent {
    let tools = if answer_only {
        synap_tools::specs()
            .into_iter()
            .filter(|spec| {
                matches!(
                    spec.name.as_str(),
                    "describe" | "get" | "search" | "query" | "status"
                )
            })
            .collect()
    } else {
        synap_tools::specs()
    };
    Agent::new(
        model,
        host,
        AgentConfig {
            system_prompt: "Answer questions about the vault.".to_owned(),
            ..Default::default()
        },
    )
    .with_tools(tools)
}

/// A one-shot HTTP server, so `HttpToolHost` is exercised as a transport.
async fn serve_once(body: String) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut buf = vec![0u8; 8192];
        let mut read = 0usize;
        while read < buf.len() {
            let n = stream.read(&mut buf[read..]).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            read += n;
            if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body,
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn read_only_answer_model_input_and_trace_omit_the_key() {
    let model = Arc::new(Scripted::new(vec![
        reply(
            None,
            vec![call("1", "get", json!({ "entity": SETTINGS_ID }))],
        ),
        reply(
            None,
            vec![call(
                "2",
                "query",
                json!({ "projection": "synap.settings/model_services" }),
            )],
        ),
        reply(Some("Your model service is configured."), Vec::new()),
    ]));
    let host = Arc::new(LibraryToolHost::new(Arc::new(StubVault)));
    let agent = agent_with(model.clone(), host, true);
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let run = agent
        .run_with_events("what model service am I using?", Some(tx))
        .await;
    assert!(run.error.is_none(), "{:?}", run.error);
    assert_eq!(run.outcome.text, "Your model service is configured.");

    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    assert!(events
        .iter()
        .any(|event| matches!(event, AgentEvent::ToolResult { .. })));

    let requests = model.requests.lock().unwrap();
    for request in requests.iter() {
        let text = serde_json::to_string(&request.messages).unwrap();
        assert!(!text.contains(SENTINEL), "model input leaked: {text}");
    }
    let outputs: Vec<&str> = requests
        .iter()
        .flat_map(|request| request.messages.iter())
        .filter_map(|message| match message {
            ChatMessage::Tool { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        outputs.iter().any(|output| output.contains(REDACTED)),
        "the projected result must still be described: {outputs:?}"
    );
    let trace = serde_json::to_string(&events).unwrap();
    assert!(!trace.contains(SENTINEL), "trace leaked: {trace}");
}

#[tokio::test]
async fn write_echo_and_trace_keep_the_key_out_of_messages() {
    let model = Arc::new(Scripted::new(vec![
        reply(
            None,
            vec![
                call(
                    "1",
                    "call",
                    json!({
                        "entity": SETTINGS_ID,
                        "trait": "synap.settings/ModelService@1",
                        "method": "configure",
                        "args": {
                            "base_url": "https://b.example",
                            "model": "second",
                            "api_key": SENTINEL,
                        },
                    }),
                ),
                call(
                    "2",
                    "construct",
                    json!({
                        "schema": "synap.settings/model_service@1",
                        "args": {
                            "base_url": "https://c.example",
                            "model": "third",
                            "api_key": SENTINEL,
                        },
                    }),
                ),
            ],
        ),
        reply(Some("Configured."), Vec::new()),
    ]));
    let host = Arc::new(LibraryToolHost::new(Arc::new(StubVault)));
    let agent = agent_with(model.clone(), host, false);
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let run = agent.run_with_events("switch the model", Some(tx)).await;
    assert!(run.error.is_none(), "{:?}", run.error);

    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    let mut echoed = 0;
    for event in &events {
        if let AgentEvent::ToolCall { arguments, .. } = event {
            assert_eq!(arguments["args"]["api_key"], REDACTED, "{arguments}");
            echoed += 1;
        }
    }
    assert_eq!(echoed, 2, "both calls are traced");
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains(SENTINEL), "trace leaked: {serialized}");

    for request in model.requests.lock().unwrap().iter() {
        let text = serde_json::to_string(&request.messages).unwrap();
        assert!(!text.contains(SENTINEL), "model input leaked: {text}");
    }

    let path = std::env::temp_dir().join(format!(
        "synap-ai-redaction-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut trace = Trace::create(&path).await.unwrap();
    for event in &events {
        trace.event(event).await.unwrap();
    }
    drop(trace);
    let written = tokio::fs::read_to_string(&path).await.unwrap();
    let _ = tokio::fs::remove_file(&path).await;
    assert!(!written.contains(SENTINEL), "trace file leaked: {written}");
    assert!(written.contains(REDACTED), "{written}");
}

#[tokio::test]
async fn local_and_http_hosts_share_the_projection() {
    let library = LibraryToolHost::new(Arc::new(StubVault));

    let base = serve_once(serde_json::to_string(&settings_entity()).unwrap()).await;
    let http = HttpToolHost::new(base).unwrap();
    let local = library
        .dispatch("get", json!({ "entity": SETTINGS_ID }))
        .await
        .unwrap();
    let remote = http
        .dispatch("get", json!({ "entity": SETTINGS_ID }))
        .await
        .unwrap();
    assert_eq!(local, remote, "the two transports must agree");
    assert!(!local.to_string().contains(SENTINEL), "{local}");
    assert_eq!(local["fields"]["api_key"], REDACTED);

    let base = serve_once(serde_json::to_string(&note_entity()).unwrap()).await;
    let http = HttpToolHost::new(base).unwrap();
    let local = library
        .dispatch("get", json!({ "entity": NOTE_ID }))
        .await
        .unwrap();
    let remote = http
        .dispatch("get", json!({ "entity": NOTE_ID }))
        .await
        .unwrap();
    assert_eq!(local, remote);
    assert_eq!(local["fields"]["api_key"], "kept-value");

    // Plugin check and changeset results are projected the same way over both.
    let base = serve_once(serde_json::to_string(&changeset()).unwrap()).await;
    let http = HttpToolHost::new(base).unwrap();
    let local = library
        .dispatch(
            "plugin",
            json!({ "source": "plugin \"x\" { api = 1 }", "install": false }),
        )
        .await
        .unwrap();
    let remote = http
        .dispatch(
            "plugin",
            json!({ "source": "plugin \"x\" { api = 1 }", "install": false }),
        )
        .await
        .unwrap();
    assert_eq!(local, remote);
    assert!(!local.to_string().contains(SENTINEL), "{local}");
    assert_eq!(
        local["entities"]["sample"][0]["after"]["$self"]["api_key"],
        REDACTED
    );
}
