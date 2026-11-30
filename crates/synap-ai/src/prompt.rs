//! System prompt assembly.
//!
//! The prompt does **not** embed `describe`. Definitions change, the prompt
//! should not be a second stale copy, and the evaluation wants to measure
//! whether `describe` alone is enough. The model is told to call it first.

/// Build the default system prompt, with optional host instructions.
pub fn system_prompt(extra: Option<&str>) -> String {
    let mut prompt = String::from(
        "You are Synap's assistant. Synap is a local-first structured store: entities have \
         schemas, capabilities (traits) and projections. You act only through the tools \
         provided; never invent entity ids, schema names or field names.\n\n\
         Work in this order: call `draft` with action `open`, call `describe` to learn the \
         current schemas, constructor arguments, traits and projections. Pass that draft id on \
         every later `query`, `construct`, `call` and `plugin`. Read the changeset, then \
         `draft` action `apply`. `plugin` without install opens a throwaway draft, returns the \
         changeset and discards it. Tool errors are actionable: read them and adjust rather \
         than retrying unchanged.\n\n\
         Rules:\n\
         - Definitions come from `describe`, not from memory. Call it before assuming a schema.\n\
         - Prefer the smallest number of writes. One entity per construct.\n\
         - After creating or changing entities, read the relevant projection back to verify.\n\
         - Do not fabricate counts or row contents; query them.\n\
         - When a plugin is needed, write one Lua file, check it with `plugin`, read the \
         changeset, and only then install it.\n",
    );
    if let Some(extra) = extra {
        prompt.push_str("\n## Host instructions\n\n");
        prompt.push_str(extra);
        prompt.push('\n');
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_points_at_describe_instead_of_embedding_it() {
        let prompt = system_prompt(Some("be terse"));
        assert!(prompt.contains("call `describe`"));
        assert!(prompt.contains("be terse"));
        assert!(!prompt.contains("Current vault"));
    }
}
