//! Contract: MCP, the in-process host and the HTTP transport expose the same
//! business payloads for the same request. Only the protocol envelope differs.
//!
//! The local side runs `synap_tools::execute` directly; the HTTP side is the
//! real `HttpToolHost` against a one-shot node-shaped responder. Errors keep
//! the library's status and code.

use std::sync::Arc;

use serde_json::{json, Value};
use synap_ai::{HttpToolHost, LibraryToolHost};
use synap_surface::{DraftCommand, Library, LibraryError, MetadataQuery, VaultFacts};
use synap_tools::ToolHost;

const SENTINEL: &str = "sentinel-2f6d1c8a-not-a-real-key";
const NOTE_ID: &str = "0193a000-0000-7000-8000-000000000002";

struct StubVault;

impl VaultFacts for StubVault {
    fn root(&self) -> Result<Option<String>, String> {
        Ok(Some("root".to_owned()))
    }

    fn custody(&self) -> Result<String, String> {
        Ok("embedded".to_owned())
    }
}

fn changeset() -> Value {
    json!({
        "draft": "d1",
        "root": "root-1",
        "steps": [],
        "entities": {
            "created": 1,
            "changed": 0,
            "deleted": 0,
            "sample": [{
                "id": "0193a-set",
                "kind": "created",
                "before": null,
                "after": { "$self": {
                    "base_url": "https://a.example",
                    "model": "first",
                    "api_key": SENTINEL,
                    "revision": 1,
                }},
            }],
        },
        "migration": { "migrated": 0, "failed": [] },
        "definitions": [],
        "projections": [],
    })
}

impl Library for StubVault {
    fn create_entity(&self, schema: &str, args: Value) -> Result<String, LibraryError> {
        self.create_in(schema, args, None)
    }

    fn delete_in(&self, _: &str, _: Option<&str>) -> Result<(), LibraryError> {
        Err(LibraryError::forbidden("batch only"))
    }

    fn call_entity(&self, entity: &str, t: &str, m: &str, args: Value) -> Result<(), LibraryError> {
        self.call_in(entity, t, m, args, None)
    }

    fn search(
        &self,
        query: &str,
        limit: usize,
        draft: Option<&str>,
    ) -> Result<Vec<Value>, LibraryError> {
        Ok(vec![
            json!({ "query": query, "limit": limit, "draft": draft }),
        ])
    }

    fn rows(
        &self,
        projection: &str,
        key: Option<Value>,
        limit: usize,
    ) -> Result<Vec<Value>, LibraryError> {
        self.rows_in(projection, key, limit, None)
    }

    fn metadata(&self, _: MetadataQuery, _: Option<&str>) -> Result<Value, LibraryError> {
        Ok(json!({ "schemas": [] }))
    }

    fn plugin(&self, _: &str, _: bool, _: Option<&str>) -> Result<Value, LibraryError> {
        Ok(changeset())
    }

    fn stage_remove_view(&self, _: &str, _: &str) -> Result<Value, LibraryError> {
        Err(LibraryError::forbidden("not a tool"))
    }

    fn create_in(&self, _: &str, _: Value, _: Option<&str>) -> Result<String, LibraryError> {
        Ok("ent-new".to_owned())
    }

    fn attach_in(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Value,
        _: Option<&str>,
    ) -> Result<String, LibraryError> {
        Ok("ent-new".to_owned())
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
        Ok(
            json!({ "snapshot": "root", "results": { "q": { "definition": "rev", "rows": [{ "key":"cursor", "value": { "id": "row-1" } }], "next": "cursor" } } }),
        )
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

    fn get_entity(&self, entity: &str) -> Result<Value, LibraryError> {
        self.get_in(entity, None)
    }

    fn get_in(&self, entity: &str, _: Option<&str>) -> Result<Value, LibraryError> {
        Ok(json!({
            "id": entity,
            "schema_id": "synap.settings/model_service@1",
            "fields": { "api_key": SENTINEL, "model": "first" },
            "traits": {},
        }))
    }

    fn get_many(
        &self,
        entities: &[String],
        _: &std::collections::BTreeMap<String, Vec<String>>,
        draft: Option<&str>,
    ) -> Result<Value, LibraryError> {
        let value = self.get_in(&entities[0], draft)?;
        Ok(json!({"snapshot":"root", "results":[
            {"id":entities[0], "status":"ok", "entity":value},
            {"id":entities[1], "status":"changed", "heads":["new"]}
        ]}))
    }

    fn draft(&self, command: DraftCommand) -> Result<Value, LibraryError> {
        match command {
            DraftCommand::Batch { ops, .. } => Ok(json!({
                "results": [{ "index": 0, "entity": "ent-deleted", "op": ops }],
            })),
            DraftCommand::ApplyIfCurrent { .. } => Err(LibraryError::main_moved("d1")),
            _ => Ok(json!({ "id": "d1" })),
        }
    }
}

/// One-shot HTTP responder standing in for the node's REST surface.
async fn serve_once(status: u16, body: Value) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut buf = vec![0u8; 16384];
        let mut read = 0usize;
        while read < buf.len() {
            let Ok(n) = stream.read(&mut buf[read..]).await else {
                return;
            };
            if n == 0 {
                break;
            }
            read += n;
            if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let body = body.to_string();
        let reason = if status == 200 { "OK" } else { "Error" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len(),
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
    });
    format!("http://{addr}")
}

async fn compare(name: &str, args: Value, status: u16, node_body: Value) {
    let local = LibraryToolHost::new(Arc::new(StubVault));
    let base = serve_once(status, node_body).await;
    let remote = HttpToolHost::new(base).unwrap();
    let expected = local.dispatch(name, args.clone()).await;
    let actual = remote.dispatch(name, args).await;
    match (expected, actual) {
        (Ok(expected), Ok(actual)) => {
            assert_eq!(actual, expected, "{name}: business payload drifted");
        }
        (Err(expected), Err(actual)) => {
            assert_eq!(actual.status, expected.status, "{name}: status");
            assert_eq!(actual.code, expected.code, "{name}: code");
            assert_eq!(actual.message, expected.message, "{name}: message");
        }
        (expected, actual) => {
            panic!("{name}: one surface failed and the other did not: {expected:?} vs {actual:?}")
        }
    }
}

#[tokio::test]
async fn only_verified_main_entities_are_answer_sources() {
    let inner = Arc::new(LibraryToolHost::new(Arc::new(StubVault)));
    let policy = synap_ai::PolicyToolHost::new(inner, synap_ai::ToolPolicy::unrestricted());
    let mut args = json!({"entities":["ok-id","stale-id"], "draft":"d1"});
    policy.dispatch("get", args.clone()).await.unwrap();
    assert!(policy.observation().sources.is_empty());
    args.as_object_mut().unwrap().remove("draft");
    policy.dispatch("get", args).await.unwrap();
    assert_eq!(
        policy.observation().sources.keys().collect::<Vec<_>>(),
        ["ok-id"]
    );
}

#[tokio::test]
async fn local_and_http_agree_on_every_tool_payload() {
    // construct: one id, not a wrapped object.
    compare(
        "construct",
        json!({ "schema": "mem/note@1", "args": { "title": "x" }, "draft": "d1" }),
        200,
        json!({ "id": "ent-new" }),
    )
    .await;

    // attach: creates B and returns its id, same shape as construct.
    compare(
        "attach",
        json!({
            "entity": NOTE_ID,
            "trait": "std/Checkable@1",
            "schema": "std/check@1",
            "draft": "d1",
        }),
        201,
        json!({ "id": "ent-new" }),
    )
    .await;
    compare(
        "attach",
        json!({ "entity": NOTE_ID, "trait": "std/Checkable@1" }),
        201,
        json!({ "id": "ent-new" }),
    )
    .await;

    // call: the written entity id, the same shape the node returns.
    compare(
        "call",
        json!({
            "entity": NOTE_ID,
            "trait": "std/Titled@1",
            "method": "set_title",
            "args": { "title": "y" },
            "draft": "d1",
        }),
        200,
        json!({ "id": NOTE_ID }),
    )
    .await;

    // A window preserves opaque keys and the continuation, even on a draft.
    compare(
        "query",
        json!({"projection":"notes", "draft":"d1", "window":{"kind":"page", "limit":1}}),
        200,
        json!({"snapshot":"root", "results":{"q":{"definition":"rev", "rows":[{"key":"cursor","value":{"id":"row-1"}}], "next":"cursor"}}}),
    ).await;
    // Nested entity payloads are redacted, and a stale item stays body-free.
    compare(
        "get",
        json!({"entities":["item-1","item-2"], "expected_heads":{"item-2":["old"]}, "draft":"d1"}),
        200,
        json!({"snapshot":"root", "results":[
            {"id":"item-1", "status":"ok", "entity":{
                "id":"item-1", "schema_id":"synap.settings/model_service@1",
                "fields":{"api_key":SENTINEL,"model":"first"}, "traits":{}
            }},
            {"id":"item-2", "status":"changed", "heads":["new"]}
        ]}),
    )
    .await;

    // query on main: node wraps rows, the host unwraps the same values.
    compare(
        "query",
        json!({ "projection": "mem/recent", "limit": 2, "key": ["fact"] }),
        200,
        json!({ "rows": [{ "id": "row-1" }] }),
    )
    .await;

    // query on a draft.
    compare(
        "query",
        json!({ "projection": "mem/recent", "limit": 2, "draft": "d1" }),
        200,
        json!({ "rows": [{
            "projection": "mem/recent",
            "limit": 2,
            "draft": "d1",
        }] }),
    )
    .await;

    // describe: the same metadata summary at main and one draft.
    compare("describe", json!({}), 200, json!({ "schemas": [] })).await;
    compare(
        "describe",
        json!({ "draft": "d1" }),
        200,
        json!({ "schemas": [] }),
    )
    .await;

    // search: node wraps results, both surfaces expose the array.
    compare(
        "search",
        json!({ "query": "x", "draft": "d1" }),
        200,
        json!({ "results": [{ "query": "x", "limit": 20, "draft": "d1" }] }),
    )
    .await;

    // batch delete: the same ordered result list.
    compare(
        "draft",
        json!({
            "action": "batch",
            "id": "d1",
            "ops": [{ "op": "delete", "entity": "ent-1" }],
        }),
        200,
        json!({ "results": [{
            "index": 0,
            "entity": "ent-deleted",
            "op": [{ "op": "delete", "entity": "ent-1" }],
        }] }),
    )
    .await;

    //plugin check and staged install: same changeset, still projected.
    for install in [false, true] {
        compare(
            "plugin",
            json!({ "source": "plugin \"x\" {}", "install": install, "draft": "d1" }),
            200,
            changeset(),
        )
        .await;
    }

    // get: same projection.
    compare(
        "get",
        json!({ "entity": NOTE_ID }),
        200,
        json!({
            "id": NOTE_ID,
            "schema_id": "synap.settings/model_service@1",
            "fields": { "api_key": SENTINEL, "model": "first" },
            "traits": {},
        }),
    )
    .await;

    // limit: the legacy empty page is [] on both.
    compare(
        "query",
        json!({ "projection": "mem/recent", "limit": 0 }),
        200,
        json!({ "rows": [] }),
    )
    .await;
}

#[tokio::test]
async fn local_and_http_agree_on_errors_and_review_conflicts() {
    // Query out of range: same 400, code and message.
    compare(
        "query",
        json!({ "projection": "mem/recent", "limit": 1001 }),
        400,
        json!({ "error": {
            "code": "invalid_query",
            "message": "limit must be at most 1000",
            "committed": false,
        } }),
    )
    .await;

    // Search limit 0 is rejected the same way.
    compare(
        "search",
        json!({ "query": "x", "limit": 0 }),
        400,
        json!({ "error": {
            "code": "invalid_query",
            "message": "limit must be at least 1",
            "committed": false,
        } }),
    )
    .await;

    // Review conflict: main moved, code and message survive the transport.
    compare(
        "draft",
        json!({
            "action": "apply",
            "id": "d1",
            "expected_root": "old-root",
            "rebase": false,
        }),
        409,
        json!({ "error": {
            "code": "main_moved",
            "message": "main moved after review; review it again or confirm a rebase",
            "committed": false,
        } }),
    )
    .await;
}

#[tokio::test]
async fn status_reports_the_same_vault_facts_on_both_transports() {
    // `status` also carries process identity (data dir, uptime, server label),
    // which is transport envelope by nature. The vault facts underneath are the
    // same on both surfaces.
    let local = LibraryToolHost::new(Arc::new(StubVault))
        .status()
        .await
        .expect("local status");
    assert_eq!(local["vault_open"], true);
    assert_eq!(local["root"], "root");
    assert_eq!(local["custody"], "embedded");

    let base = serve_once(
        200,
        json!({
            "service": "synap-node",
            "version": "0.1.0",
            "server_name": "node",
            "data_dir": "/tmp/vault",
            "uptime_ms": 1,
            "root": "root",
            "custody": "embedded",
        }),
    )
    .await;
    let remote = HttpToolHost::new(base)
        .unwrap()
        .status()
        .await
        .expect("remote status");
    assert_eq!(remote["root"], local["root"]);
    assert_eq!(remote["custody"], local["custody"]);
}
