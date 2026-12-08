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
         For changes, open a draft with `draft` action `open`. Then call `describe` with \
         that draft id to discover constructor arguments, trait methods and projections. \
         Pass the same `draft` on get, query, construct, call and plugin; leaving it out \
         targets main. Review `draft` action `changeset` before `apply`. If apply returns \
         a warning rather than `applied: true`, stop and review it. Read tool errors and \
         adjust rather than retrying unchanged.\n\n\
         Rules:\n\
         - Definitions come from `describe`, not from memory. Call it before assuming a schema.\n\
         - Prefer the smallest number of writes. One entity per construct.\n\
         - After creating or changing entities, read the relevant projection back to verify.\n\
         - Do not fabricate counts or row contents; query them.\n\
         - To try a plugin in your draft, pass its Lua source, `install: true` and your \
         `draft` id. Describe that draft again to discover the new capabilities. Without \
         install, plugin checks in a throwaway draft and does not stage anything.\n",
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
