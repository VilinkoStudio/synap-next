//! MCP 端到端：列工具、调 `status`、没开库时的错误，走真 HTTP + 真 rmcp 客户端。

use std::sync::Arc;

use rmcp::{
    model::{CallToolRequestParams, ClientConfig},
    transport::{
        streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
    },
    ServiceExt,
};
use serde_json::{json, Value};
use synap_mcp::build_router;
use synap_surface::NodeState;
use synap_surface::{DraftCommand, Library, LibraryError, MetadataQuery, VaultFacts};

#[tokio::test]
async fn mcp_status_tool_round_trip() {
    let state = Arc::new(NodeState::new(
        "mcp-test".to_string(),
        "/tmp/synap-mcp-test".to_string(),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state, None)).await;
    });

    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp")),
    );
    let client = ClientConfig::default().serve(transport).await.unwrap();

    let tools = client.list_tools(None).await.unwrap();
    for name in [
        "status",
        "describe",
        "get",
        "query",
        "construct",
        "attach",
        "call",
        "plugin",
        "draft",
    ] {
        assert!(
            tools.tools.iter().any(|t| t.name == name),
            "{name} tool listed"
        );
    }

    let draft = tools
        .tools
        .iter()
        .find(|t| t.name == "draft")
        .expect("draft tool listed");
    let action = &draft.input_schema["properties"]["action"];
    let allowed: Vec<&str> = action["enum"]
        .as_array()
        .expect("action enum")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(
        allowed,
        vec![
            "open",
            "list",
            "changeset",
            "undo",
            "apply",
            "discard",
            "batch"
        ],
        "the tool list publishes the canonical action vocabulary"
    );
    let attach = tools
        .tools
        .iter()
        .find(|t| t.name == "attach")
        .expect("attach tool listed");
    let properties = attach.input_schema["properties"]
        .as_object()
        .expect("attach properties");
    assert!(properties.contains_key("entity"));
    assert!(properties.contains_key("trait"), "{properties:?}");
    assert!(properties.contains_key("schema"));
    assert!(properties.contains_key("args"));

    let closed = client
        .call_tool(CallToolRequestParams::new("describe"))
        .await
        .unwrap();
    assert_eq!(
        closed.is_error,
        Some(true),
        "no vault is an error, not a crash"
    );

    let out = client
        .call_tool(CallToolRequestParams::new("status"))
        .await
        .unwrap();
    let texts: Vec<&str> = out
        .content
        .iter()
        .filter_map(|b| match b {
            rmcp::model::ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 1);
    let v: serde_json::Value = serde_json::from_str(texts[0]).unwrap();
    assert_eq!(v["service"], "synap-node");
    assert_eq!(v["server_name"], "mcp-test");
    assert_eq!(v["data_dir"], "/tmp/synap-mcp-test");

    server.abort();
}

// ---- tool results are projected at the MCP boundary -----------------------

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
        Err(LibraryError::forbidden("read-only stub"))
    }

    fn delete_in(&self, _: &str, _: Option<&str>) -> Result<(), LibraryError> {
        Err(LibraryError::forbidden("read-only stub"))
    }

    fn call_entity(&self, _: &str, _: &str, _: &str, _: Value) -> Result<(), LibraryError> {
        Err(LibraryError::forbidden("read-only stub"))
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
        Err(LibraryError::forbidden("read-only stub"))
    }

    fn create_in(
        &self,
        schema: &str,
        _: Value,
        draft: Option<&str>,
    ) -> Result<String, LibraryError> {
        Ok(format!("created-{schema}-{draft:?}"))
    }

    fn attach_in(
        &self,
        entity: &str,
        trait_name: &str,
        schema: Option<&str>,
        _: Value,
        draft: Option<&str>,
    ) -> Result<String, LibraryError> {
        Ok(format!(
            "attached-{entity}-{trait_name}-{schema:?}-{draft:?}"
        ))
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

    fn read_group_in(&self, queries: Value, _: Option<&str>) -> Result<Value, LibraryError> {
        Ok(json!({ "results": { "q": {
            "queries": queries,
            "rows": [{ "value": { "id": "row-1" } }],
        } } }))
    }

    fn rows_in(
        &self,
        projection: &str,
        _: Option<Value>,
        limit: usize,
        draft: Option<&str>,
    ) -> Result<Vec<Value>, LibraryError> {
        Ok(vec![json!({
            "projection": projection,
            "limit": limit,
            "draft": draft,
        })])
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
            DraftCommand::Batch { ops, .. } => Ok(json!({
                "results": [{ "index": 0, "entity": "ent-deleted", "op": ops }],
            })),
            DraftCommand::ApplyIfCurrent { id, .. } => Err(LibraryError::main_moved(&id)),
            _ => Ok(json!({ "draft": "d1" })),
        }
    }
}

fn arguments(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().cloned().expect("arguments object")
}

fn result_text(out: &rmcp::model::CallToolResult) -> String {
    out.content
        .iter()
        .filter_map(|block| match block {
            rmcp::model::ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

#[tokio::test]
async fn mcp_tool_results_project_the_settings_key() {
    let state = Arc::new(
        NodeState::new("mcp-test".to_string(), "/tmp/synap-mcp-test".to_string())
            .with_library(Arc::new(StubVault)),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state, None)).await;
    });
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp")),
    );
    let client = ClientConfig::default().serve(transport).await.unwrap();

    let out = client
        .call_tool(
            CallToolRequestParams::new("get")
                .with_arguments(arguments(json!({ "entity": SETTINGS_ID }))),
        )
        .await
        .unwrap();
    let text = result_text(&out);
    assert!(!text.contains(SENTINEL), "get leaked: {text}");
    let get: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(get["fields"]["api_key"], synap_tools::redact::REDACTED);
    assert_eq!(get["fields"]["base_url"], "https://a.example");
    assert_eq!(get["history"].as_array().unwrap().len(), 2);

    let out = client
        .call_tool(
            CallToolRequestParams::new("get")
                .with_arguments(arguments(json!({ "entity": NOTE_ID }))),
        )
        .await
        .unwrap();
    let text = result_text(&out);
    let note: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(note["fields"]["api_key"], "kept-value");

    let out = client
        .call_tool(
            CallToolRequestParams::new("plugin").with_arguments(arguments(json!({
                "source": "plugin \"x\" { api = 1 }",
                "install": false,
            }))),
        )
        .await
        .unwrap();
    let text = result_text(&out);
    assert!(!text.contains(SENTINEL), "plugin leaked: {text}");
    let plugin: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        plugin["entities"]["sample"][0]["before"]["$self"]["api_key"],
        synap_tools::redact::REDACTED
    );
    assert_eq!(
        plugin["steps"][0]["migration"]["failed"][0]["record"]["$self"]["api_key"],
        synap_tools::redact::REDACTED
    );

    let out = client
        .call_tool(
            CallToolRequestParams::new("draft")
                .with_arguments(arguments(json!({ "action": "changeset", "id": "d1" }))),
        )
        .await
        .unwrap();
    let text = result_text(&out);
    assert!(!text.contains(SENTINEL), "changeset leaked: {text}");

    // A failing call stays a failing call and its message is free of the key.
    let out = client
        .call_tool(CallToolRequestParams::new("get").with_arguments(arguments(
            json!({ "entity": "0193a000-0000-7000-8000-0000000000ff" }),
        )))
        .await
        .unwrap();
    assert_eq!(out.is_error, Some(true));
    let text = result_text(&out);
    assert!(!text.contains(SENTINEL), "error leaked: {text}");

    server.abort();
}

#[tokio::test]
async fn mcp_business_payloads_match_the_shared_execution() {
    // The MCP listener is a transport: every business payload below must equal
    // what the in-process host gets from `synap_tools::execute::run_json` on
    // the same vault. Only the protocol envelope differs.
    let state = Arc::new(
        NodeState::new("mcp-test".to_string(), "/tmp/synap-mcp-test".to_string())
            .with_library(Arc::new(StubVault)),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state, None)).await;
    });
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp")),
    );
    let client = ClientConfig::default().serve(transport).await.unwrap();

    let cases = [
        ("describe", json!({})),
        ("describe", json!({ "draft": "d1" })),
        ("search", json!({ "query": "x", "draft": "d1" })),
        ("get", json!({ "entity": NOTE_ID })),
        (
            "construct",
            json!({ "schema": "mem/note@1", "args": { "title": "x" }, "draft": "d1" }),
        ),
        (
            "attach",
            json!({
                "entity": NOTE_ID,
                "trait": "std/Checkable@1",
                "schema": "std/check@1",
                "draft": "d1",
            }),
        ),
        (
            "attach",
            json!({ "entity": NOTE_ID, "trait": "std/Attachable@1" }),
        ),
        (
            "call",
            json!({
                "entity": NOTE_ID,
                "trait": "std/Titled@1",
                "method": "set_title",
                "args": { "title": "y" },
                "draft": "d1",
            }),
        ),
        (
            "query",
            json!({ "projection": "mem/recent", "limit": 2, "key": ["fact"] }),
        ),
        (
            "query",
            json!({ "projection": "mem/recent", "limit": 2, "draft": "d1" }),
        ),
        (
            "draft",
            json!({
                "action": "batch",
                "id": "d1",
                "ops": [{ "op": "delete", "entity": "ent-1" }],
            }),
        ),
        (
            "plugin",
            json!({ "source": "plugin \"x\" { api = 1 }", "install": false }),
        ),
        (
            "plugin",
            json!({ "source": "plugin \"x\" { api = 1 }", "install": true, "draft": "d1" }),
        ),
    ];
    for (name, args) in cases {
        let expected = synap_tools::execute::run_json(&StubVault, name, args.clone())
            .unwrap_or_else(|error| panic!("{name} shared: {error}"));
        let out = client
            .call_tool(CallToolRequestParams::new(name).with_arguments(arguments(args)))
            .await
            .unwrap();
        assert_ne!(
            out.is_error,
            Some(true),
            "{name} failed: {}",
            result_text(&out)
        );
        let actual: Value = serde_json::from_str(&result_text(&out)).unwrap();
        assert_eq!(actual, expected, "{name} business payload drifted");
    }

    // limit: 0 on main is the one legacy empty page; out of range is an error
    // in every surface, never a silent clamp.
    let out = client
        .call_tool(
            CallToolRequestParams::new("query")
                .with_arguments(arguments(json!({ "projection": "p", "limit": 0 }))),
        )
        .await
        .unwrap();
    assert_ne!(out.is_error, Some(true));
    assert_eq!(result_text(&out), "[]");

    for (name, args) in [
        ("query", json!({ "projection": "p", "limit": 1001 })),
        ("search", json!({ "query": "x", "limit": 1001 })),
        ("search", json!({ "query": "x", "limit": 0 })),
    ] {
        let out = client
            .call_tool(CallToolRequestParams::new(name).with_arguments(arguments(args)))
            .await
            .unwrap();
        assert_eq!(out.is_error, Some(true), "{name} must reject the limit");
        assert!(result_text(&out).contains("limit must be"));
    }

    // Review conflict: the shared mapping keeps `main_moved`, MCP reports it as
    // a tool error instead of pretending the publish happened.
    let apply = json!({
        "action": "apply",
        "id": "d1",
        "expected_root": "root-old",
        "rebase": false,
    });
    let expected =
        synap_tools::execute::run_json(&StubVault, "draft", apply.clone()).expect_err("main moved");
    assert_eq!(expected.code, Some(synap_surface::ErrorCode::MainMoved));
    let out = client
        .call_tool(CallToolRequestParams::new("draft").with_arguments(arguments(apply)))
        .await
        .unwrap();
    assert_eq!(out.is_error, Some(true));
    assert!(result_text(&out).contains("main moved"));

    server.abort();
}
