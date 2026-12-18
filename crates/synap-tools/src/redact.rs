//! Projection of secret-bearing entity fields out of tool results.
//!
//! The vault is the trusted boundary's owner: `synap_surface::Library` reads
//! keep the real values, because the settings UI has to use them. Everything
//! that leaves that boundary toward a model, an MCP client or a trace is a
//! projection instead of a copy: a field listed here is replaced by
//! [`REDACTED`] *before* the value is formatted, truncated or serialized.
//!
//! The rule is entity- and field-scoped, never a substring match:
//!
//! - an entity result identifies its schema with `schema_id`, so only the
//!   declared secret fields of that schema's record are replaced;
//! - a bare payload record (a changeset sample, a failed-migration record)
//!   carries no schema tag. It is recognised only when its `$self` partition
//!   is drawn entirely from that schema's declared fields and still carries
//!   the sensitive field, so an ordinary entity with a same-named field keeps
//!   its value;
//! - echoed tool arguments are recognised by the `schema` / `trait` the call
//!   names, not by inspecting values.
//!
//! Anything else passes through untouched.

use serde_json::{Map, Value};

/// Replacement text for a projected field.
pub const REDACTED: &str = "[redacted]";

/// Declared fields of one payload partition; also the shape used to recognise
/// an untagged record of that schema.
struct SensitiveRecord {
    /// Schema or trait identifier, as it appears in results and arguments.
    id: &'static str,
    /// Fields whose values never leave the trusted boundary.
    fields: &'static [&'static str],
    /// The complete declared field set of the record's `$self` partition. A
    /// bare record is recognised only when every key is in this set.
    shape: Option<&'static [&'static str]>,
    /// A declared field that no other record of this shape relies on; with
    /// `shape` it separates a settings record from an unrelated payload.
    anchor: &'static str,
}

/// The one table every host reads. Adding a secret field is a one-line change
/// here, not a new rule in each transport.
static SENSITIVE: &[SensitiveRecord] = &[
    SensitiveRecord {
        id: "synap.settings/model_service@1",
        fields: &["api_key"],
        shape: Some(&["base_url", "model", "api_key", "revision"]),
        anchor: "base_url",
    },
    SensitiveRecord {
        id: "synap.settings/ModelService@1",
        fields: &["api_key"],
        shape: None,
        anchor: "base_url",
    },
    SensitiveRecord {
        id: "synap.settings/decision_service@1",
        fields: &["api_key"],
        shape: Some(&["endpoint", "model", "api_key", "revision"]),
        anchor: "endpoint",
    },
    SensitiveRecord {
        id: "synap.settings/DecisionService@1",
        fields: &["api_key"],
        shape: None,
        anchor: "endpoint",
    },
];

/// Match the declared name, so a later major of the same schema or trait keeps
/// the projection instead of silently falling back to raw values.
fn policy_for(id: &str) -> Option<&'static SensitiveRecord> {
    fn name(id: &str) -> &str {
        id.split('@').next().unwrap_or(id)
    }
    SENSITIVE.iter().find(|record| name(record.id) == name(id))
}

fn set_redacted(slot: &mut Value) {
    if slot.as_str() != Some(REDACTED) {
        *slot = Value::String(REDACTED.to_owned());
    }
}

fn redact_fields(map: &mut Map<String, Value>, fields: &[&str]) {
    for name in fields {
        if let Some(slot) = map.get_mut(*name) {
            set_redacted(slot);
        }
    }
}

/// True when `map` is one record of `record`'s declared shape: every key is a
/// declared field, the anchor field is present, and the sensitive field is.
/// Older revisions of the same record stay covered even when a field was
/// dropped, while a record with any foreign key is left alone.
fn is_untagged_record(map: &Map<String, Value>, record: &SensitiveRecord) -> bool {
    let Some(shape) = record.shape else {
        return false;
    };
    map.len() <= shape.len()
        && map.contains_key(record.anchor)
        && record.fields.iter().any(|field| map.contains_key(*field))
        && map.keys().all(|key| shape.contains(&key.as_str()))
}

/// Project every secret-bearing record in one tool result, at any depth.
///
/// Counts, ids, schema names and history entries are unaffected; only the
/// declared field values change, so callers can still assess the shape.
pub fn redact_result(_tool: &str, value: &mut Value) {
    project_value(value);
}

/// Project secret fields out of an echoed tool call's arguments.
///
/// The call names its schema (`construct` / `attach`) or trait (`call` /
/// `attach`), including inside `draft.batch` ops; that name selects the fields
/// to replace, so a write that carries a real key still reaches the host with
/// it, while the trace and the model's own view of the call never contain it.
pub fn redact_arguments(_tool: &str, arguments: &mut Value) {
    let Value::Object(map) = arguments else {
        return;
    };
    for key in ["schema", "trait"] {
        let Some(id) = map.get(key).and_then(Value::as_str) else {
            continue;
        };
        let Some(record) = policy_for(id) else {
            continue;
        };
        if let Some(Value::Object(args)) = map.get_mut("args") {
            redact_fields(args, record.fields);
        }
    }
    if let Some(Value::Array(ops)) = map.get_mut("ops") {
        for op in ops {
            redact_arguments(_tool, op);
        }
    }
}

fn project_value(value: &mut Value) {
    match value {
        Value::Array(items) => {
            for item in items {
                project_value(item);
            }
        }
        Value::Object(map) => {
            // A changeset sample or failed-migration record: a bare payload
            // partition with no schema tag of its own.
            if let Some(Value::Object(part)) = map.get_mut("$self") {
                for record in SENSITIVE {
                    if is_untagged_record(part, record) {
                        redact_fields(part, record.fields);
                        break;
                    }
                }
            }
            // A schema-tagged record, e.g. `get`.
            if let Some(id) = map.get("schema_id").and_then(Value::as_str) {
                if let Some(record) = policy_for(id) {
                    if let Some(Value::Object(fields)) = map.get_mut("fields") {
                        redact_fields(fields, record.fields);
                    }
                    if let Some(Value::Object(traits)) = map.get_mut("traits") {
                        for trait_value in traits.values_mut() {
                            if let Value::Object(trait_map) = trait_value {
                                redact_fields(trait_map, record.fields);
                            }
                        }
                    }
                }
            }
            for child in map.values_mut() {
                project_value(child);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SENTINEL: &str = "sentinel-2f6d1c8a-not-a-real-key";

    fn settings_get() -> Value {
        json!({
            "id": "0193a-set",
            "schema_id": "synap.settings/model_service@1",
            "deleted": false,
            "heads": 1,
            "history": [{ "block": "aa", "at_ms": 1, "deleted": false }],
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
                }
            },
        })
    }

    fn changeset() -> Value {
        json!({
            "draft": "d1",
            "main_moved": false,
            "steps": [
                { "tool": "call", "ok": true },
                { "tool": "plugin", "ok": true, "migration": {
                    "migrated": 0,
                    "failed": [{
                        "entity": "0193a-set",
                        "error": "api_key: expected text",
                        "record": { "$self": {
                            "base_url": "https://a.example",
                            "model": "first",
                            "api_key": SENTINEL,
                            "revision": 1,
                        }},
                    }],
                }},
            ],
            "migration": { "migrated": 0, "failed": [] },
            "entities": {
                "created": 0,
                "changed": 1,
                "deleted": 0,
                "sample": [{
                    "id": "0193a-set",
                    "kind": "changed",
                    "before": { "$self": {
                        "base_url": "https://a.example",
                        "model": "first",
                        "api_key": SENTINEL,
                        "revision": 1,
                    }},
                    "after": { "$self": {
                        "base_url": "https://a.example",
                        "model": "second",
                        "api_key": SENTINEL,
                        "revision": 2,
                    }},
                }],
            },
            "projections": [],
        })
    }

    #[test]
    fn schema_tagged_record_loses_only_the_declared_field() {
        let mut value = settings_get();
        redact_result("get", &mut value);
        assert_eq!(value["fields"]["api_key"], REDACTED);
        assert_eq!(value["fields"]["base_url"], "https://a.example");
        assert_eq!(value["fields"]["model"], "first");
        assert_eq!(value["fields"]["revision"], 1);
        assert_eq!(value["schema_id"], "synap.settings/model_service@1");
        assert_eq!(value["history"].as_array().unwrap().len(), 1);
        assert!(!value.to_string().contains(SENTINEL));
    }

    #[test]
    fn untagged_records_are_redacted_at_any_depth() {
        let mut value = changeset();
        redact_result("draft", &mut value);
        let text = value.to_string();
        assert!(!text.contains(SENTINEL), "{text}");
        assert_eq!(
            value["entities"]["sample"][0]["after"]["$self"]["model"],
            "second"
        );
        assert_eq!(
            value["entities"]["sample"][0]["after"]["$self"]["api_key"],
            REDACTED
        );
        assert_eq!(
            value["steps"][1]["migration"]["failed"][0]["record"]["$self"]["api_key"],
            REDACTED
        );
        assert_eq!(value["entities"]["changed"], 1, "counts survive");

        // An older revision of the same record (a field dropped) stays covered.
        let mut partial = json!({
            "record": { "$self": { "base_url": "https://a.example", "api_key": SENTINEL } },
        });
        redact_result("draft", &mut partial);
        assert_eq!(partial["record"]["$self"]["api_key"], REDACTED);
    }

    #[test]
    fn schema_definitions_are_not_field_values() {
        // `describe` maps field names to type names; the type of `api_key` is
        // documentation, not a secret, and must stay readable.
        let mut value = json!({
            "schemas": [{
                "id": "synap.settings/model_service@1",
                "fields": {
                    "base_url": "text",
                    "model": "text",
                    "api_key": "text",
                    "revision": "i64",
                },
            }],
        });
        redact_result("describe", &mut value);
        assert_eq!(value["schemas"][0]["fields"]["api_key"], "text");
    }

    #[test]
    fn an_ordinary_entity_keeps_a_same_named_field() {
        let mut value = json!({
            "id": "0193a-note",
            "schema_id": "me.vault/credential_note@1",
            "fields": { "title": "note", "api_key": "kept" },
            "traits": { "std/Titled@1": { "title": "note" } },
        });
        redact_result("get", &mut value);
        assert_eq!(value["fields"]["api_key"], "kept");

        // A bare record of another shape is untouched even with the same key.
        let mut bare = json!({
            "before": null,
            "after": { "$self": { "title": "note", "api_key": "kept" } },
        });
        redact_result("draft", &mut bare);
        assert_eq!(bare["after"]["$self"]["api_key"], "kept");
    }

    #[test]
    fn echoed_arguments_are_projected_by_schema_and_trait() {
        let mut construct = json!({
            "schema": "synap.settings/model_service@1",
            "args": { "base_url": "https://a.example", "model": "m", "api_key": SENTINEL },
        });
        redact_arguments("construct", &mut construct);
        assert_eq!(construct["args"]["api_key"], REDACTED);
        assert_eq!(construct["args"]["base_url"], "https://a.example");

        let mut call = json!({
            "entity": "0193a-set",
            "trait": "synap.settings/ModelService@1",
            "method": "configure",
            "args": { "base_url": "https://b.example", "model": "m", "api_key": SENTINEL },
            "draft": "d1",
        });
        redact_arguments("call", &mut call);
        assert!(!call.to_string().contains(SENTINEL), "{call}");
        assert_eq!(call["args"]["api_key"], REDACTED);

        let mut batch = json!({
            "action": "batch",
            "id": "d1",
            "ops": [
                { "op": "construct", "schema": "synap.settings/model_service@1",
                  "args": { "base_url": "https://a.example", "model": "m", "api_key": SENTINEL } },
                { "op": "call", "entity": "0193a-set", "trait": "synap.settings/ModelService@1",
                  "method": "configure", "args": { "api_key": SENTINEL } },
            ],
        });
        redact_arguments("draft", &mut batch);
        assert!(!batch.to_string().contains(SENTINEL), "{batch}");

        // A different schema keeps its same-named argument.
        let mut other =
            json!({ "schema": "me.vault/credential_note@1", "args": { "api_key": "kept" } });
        redact_arguments("construct", &mut other);
        assert_eq!(other["args"]["api_key"], "kept");
    }

    #[test]
    fn attach_arguments_are_projected_by_trait_schema_and_batch_op() {
        let mut attach = json!({
            "entity": "0193a-set",
            "trait": "synap.settings/ModelService@1",
            "schema": "synap.settings/model_service@1",
            "args": { "base_url": "https://a.example", "api_key": SENTINEL },
            "draft": "d1",
        });
        redact_arguments("attach", &mut attach);
        assert!(!attach.to_string().contains(SENTINEL), "{attach}");
        assert_eq!(attach["args"]["api_key"], REDACTED);
        assert_eq!(attach["args"]["base_url"], "https://a.example");

        let mut batch = json!({
            "action": "batch",
            "id": "d1",
            "ops": [{
                "op": "attach",
                "entity": "0193a-set",
                "trait": "synap.settings/ModelService@1",
                "args": { "api_key": SENTINEL },
            }],
        });
        redact_arguments("draft", &mut batch);
        assert!(!batch.to_string().contains(SENTINEL), "{batch}");
        assert_eq!(batch["ops"][0]["args"]["api_key"], REDACTED);
    }

    #[test]
    fn decision_service_key_is_projected_and_ordinary_fields_stay() {
        let mut value = json!({
            "id": "0193a-dec",
            "schema_id": "synap.settings/decision_service@1",
            "deleted": false,
            "fields": {
                "endpoint": "https://system-one.example/v1",
                "model": "planner",
                "api_key": SENTINEL,
                "revision": 3,
            },
            "traits": {
                "synap.settings/DecisionService@1": {
                    "endpoint": "https://system-one.example/v1",
                    "model": "planner",
                    "api_key": SENTINEL,
                    "revision": 3,
                }
            },
        });
        redact_result("get", &mut value);
        assert_eq!(value["fields"]["api_key"], REDACTED);
        assert_eq!(value["fields"]["endpoint"], "https://system-one.example/v1");
        assert_eq!(value["fields"]["model"], "planner");
        assert_eq!(value["fields"]["revision"], 3);
        assert_eq!(
            value["traits"]["synap.settings/DecisionService@1"]["api_key"],
            REDACTED
        );
        assert_eq!(
            value["traits"]["synap.settings/DecisionService@1"]["model"],
            "planner"
        );
        assert!(!value.to_string().contains(SENTINEL));

        let mut sample = json!({
            "entities": { "sample": [{
                "after": { "$self": {
                    "endpoint": "https://system-one.example/v1",
                    "model": "planner",
                    "api_key": SENTINEL,
                    "revision": 3,
                }},
            }]},
            "steps": [{ "migration": { "failed": [{
                "error": "api_key: expected text",
                "record": { "$self": {
                    "endpoint": "https://system-one.example/v1",
                    "model": "planner",
                    "api_key": SENTINEL,
                    "revision": 1,
                }},
            }]}}],
        });
        redact_result("draft", &mut sample);
        assert!(!sample.to_string().contains(SENTINEL), "{sample}");
        assert_eq!(
            sample["entities"]["sample"][0]["after"]["$self"]["api_key"],
            REDACTED
        );
        assert_eq!(
            sample["entities"]["sample"][0]["after"]["$self"]["endpoint"],
            "https://system-one.example/v1"
        );
        assert_eq!(
            sample["entities"]["sample"][0]["after"]["$self"]["model"],
            "planner"
        );
        assert_eq!(
            sample["steps"][0]["migration"]["failed"][0]["record"]["$self"]["api_key"],
            REDACTED
        );
        assert_eq!(
            sample["steps"][0]["migration"]["failed"][0]["record"]["$self"]["revision"],
            1
        );
        assert_eq!(
            sample["steps"][0]["migration"]["failed"][0]["error"],
            "api_key: expected text"
        );

        // A dropped non-anchor field is still this record; a foreign key is not.
        let mut partial = json!({
            "record": { "$self": {
                "endpoint": "https://system-one.example/v1",
                "api_key": SENTINEL,
            }},
        });
        redact_result("draft", &mut partial);
        assert_eq!(partial["record"]["$self"]["api_key"], REDACTED);
        assert_eq!(
            partial["record"]["$self"]["endpoint"],
            "https://system-one.example/v1"
        );

        let mut unrelated = json!({
            "schema_id": "me.vault/credential_note@1",
            "fields": { "title": "note", "endpoint": "https://x.example", "api_key": "kept" },
            "after": { "$self": {
                "title": "note",
                "endpoint": "https://x.example",
                "api_key": "kept",
            }},
        });
        redact_result("get", &mut unrelated);
        assert_eq!(unrelated["fields"]["api_key"], "kept");
        assert_eq!(unrelated["after"]["$self"]["api_key"], "kept");

        let mut construct = json!({
            "schema": "synap.settings/decision_service@1",
            "args": {
                "endpoint": "https://system-one.example/v1",
                "model": "planner",
                "api_key": SENTINEL,
            },
        });
        redact_arguments("construct", &mut construct);
        assert_eq!(construct["args"]["api_key"], REDACTED);
        assert_eq!(
            construct["args"]["endpoint"],
            "https://system-one.example/v1"
        );
        assert_eq!(construct["args"]["model"], "planner");

        let mut batch = json!({
            "action": "batch",
            "ops": [{
                "op": "batch",
                "ops": [
                    { "op": "construct", "schema": "synap.settings/decision_service@1",
                      "args": {
                          "endpoint": "https://system-one.example/v1",
                          "model": "planner",
                          "api_key": SENTINEL,
                      } },
                    { "op": "call", "trait": "synap.settings/DecisionService@1",
                      "method": "configure",
                      "args": {
                          "endpoint": "https://system-one.example/v1",
                          "model": "planner",
                          "api_key": SENTINEL,
                      } },
                    { "op": "call", "trait": "synap.settings/DecisionService@1",
                      "method": "configure",
                      "args": {
                          "endpoint": "https://system-one.example/v1",
                          "model": "planner",
                      } },
                    { "op": "construct", "schema": "me.vault/credential_note@1",
                      "args": { "api_key": "kept", "endpoint": "https://x.example" } },
                ],
            }],
        });
        redact_arguments("draft", &mut batch);
        let nested = &batch["ops"][0]["ops"];
        assert!(!batch.to_string().contains(SENTINEL), "{batch}");
        assert_eq!(nested[0]["args"]["api_key"], REDACTED);
        assert_eq!(nested[0]["args"]["model"], "planner");
        assert_eq!(nested[1]["args"]["api_key"], REDACTED);
        assert_eq!(
            nested[1]["args"]["endpoint"],
            "https://system-one.example/v1"
        );
        assert_eq!(
            nested[2]["args"]["endpoint"],
            "https://system-one.example/v1"
        );
        assert_eq!(nested[2]["args"]["model"], "planner");
        assert!(nested[2]["args"].get("api_key").is_none());
        assert_eq!(nested[3]["args"]["api_key"], "kept");
    }

    #[test]
    fn nested_batch_and_window_responses_are_projected() {
        let mut batch = json!({
            "snapshot": "snap-1",
            "results": [
                {
                    "id": "0193a-set",
                    "status": "ok",
                    "entity": settings_get(),
                },
                {
                    "id": "0193a-missing",
                    "status": "missing",
                },
            ],
        });
        redact_result("get", &mut batch);
        assert!(!batch.to_string().contains(SENTINEL), "{batch}");
        assert_eq!(batch["results"][0]["entity"]["fields"]["api_key"], REDACTED);
        assert_eq!(
            batch["results"][0]["entity"]["fields"]["base_url"],
            "https://a.example"
        );
        assert_eq!(batch["results"][1]["status"], "missing");

        let mut window = json!({
            "snapshot": "snap-1",
            "definition": "def-1",
            "rows": [{
                "key": "cursor-1",
                "value": {
                    "id": "0193a-set",
                    "schema_id": "synap.settings/model_service@1",
                    "fields": { "api_key": SENTINEL, "model": "first" },
                    "traits": { "synap.settings/ModelService@1": { "api_key": SENTINEL } },
                },
            }, {
                "key": "cursor-2",
                "value": { "$self": {
                    "base_url": "https://a.example",
                    "model": "first",
                    "api_key": SENTINEL,
                    "revision": 1,
                }},
            }],
            "next": "cursor-2",
        });
        redact_result("query", &mut window);
        assert!(!window.to_string().contains(SENTINEL), "{window}");
        assert_eq!(window["rows"][0]["value"]["fields"]["api_key"], REDACTED);
        assert_eq!(window["rows"][1]["value"]["$self"]["api_key"], REDACTED);
        assert_eq!(window["rows"][1]["value"]["$self"]["model"], "first");
        assert_eq!(window["next"], "cursor-2");
    }
}
