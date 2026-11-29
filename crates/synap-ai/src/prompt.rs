//! System prompt assembly.
//!
//! The prompt is derived from `describe` instead of hard-coding schemas: the
//! definitions are the contract, and they change as plugins are installed.

use serde_json::Value;

/// Build the default system prompt from a `describe` result and an optional
/// host-specific instruction block.
pub fn system_prompt(describe: &Value, extra: Option<&str>) -> String {
    let definitions = serde_json::to_string(describe)
        .unwrap_or_else(|_| "{\"error\":\"unserializable\"}".to_owned());
    let mut prompt = String::new();
    prompt.push_str(
        "You are Synap's assistant. Synap is a local-first structured store: entities have \
         schemas, capabilities (traits) and projections. You act only through the tools provided; \
         never invent entity ids, schema names or field names.\n\n\
         Work in this order: call `describe` to learn the current schemas, constructor \
         arguments, traits and projections; call `query` to read rows; call `construct` to \
         create an entity and `call` to change one. `plugin` checks or installs Lua definitions \
         and may migrate existing entities. Tool errors are actionable: read them and adjust \
         rather than retrying unchanged.\n\n\
         Rules:\n\
         - Prefer the smallest number of writes. One entity per construct.\n\
         - After creating or changing entities, read the relevant projection back to verify.\n\
         - Do not fabricate counts or row contents; query them.\n\
         - When a plugin is needed, write one Lua file, check it with `plugin` and only then \
         install it.\n",
    );
    if let Some(extra) = extra {
        prompt.push_str("\n## Host instructions\n\n");
        prompt.push_str(extra);
        prompt.push('\n');
    }
    prompt.push_str("\n## Current vault\n\n```json\n");
    prompt.push_str(&definitions);
    prompt.push_str("\n```\n");
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_carries_the_describe_payload() {
        let describe = serde_json::json!({"schemas": [{"id": "mem/note@1"}]});
        let prompt = system_prompt(&describe, Some("be terse"));
        assert!(prompt.contains("Current vault"));
        assert!(prompt.contains("mem/note@1"));
        assert!(prompt.contains("be terse"));
    }
}
