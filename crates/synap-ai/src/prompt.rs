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
         Pass the same `draft` on get, query, construct, attach, call and plugin; leaving \
         it out targets main. Review `draft` action `changeset` before `apply`. If apply \
         returns a warning rather than `applied: true`, stop and review it. Read tool \
         errors and adjust rather than retrying unchanged.\n\n\
         Rules:\n\
         - Definitions come from `describe`, not from memory. Call it before assuming a schema.\n\
         - When the user shares raw material or an observation, preserve it verbatim first \
         as `std/record@1` (`body` and optional `attributes`) without forcing an upfront \
         classification; add capabilities or links as separate entities when needed.\n\
         - Prefer the smallest number of writes. One entity per construct or attach.\n\
         - To attach a new capability entity B to an existing source A, use `attach` with \
         A's id and a trait named by a schema's `construct.entry.provides`. The host binds \
         the provider's `entry.subject` argument to A, so never include it in `args`; \
         `entry.requires`, when present, names a trait A must expose. The built-in \
         `std/check@1` provides `std/Checkable@1`; an independent titled \
         `synap.workspace/todo@1` is a normal `construct`, not an attach provider. Pass an \
         explicit provider `schema` to disambiguate providers and whenever policy requires \
         it (restricted modes refuse an omitted schema).\n\
         - Do not use `attach` to add members to `std/Context@1`; create the member entity \
         and call `std/Context@1.add_member` on the context entity instead.\n\
         - After creating or changing entities, read the relevant projection back to verify.\n\
         - Do not fabricate counts or row contents; query them.\n\
         - To try a plugin in your draft, pass its Lua source, `install: true` and your \
         `draft` id. Describe that draft again to discover the new capabilities. Without \
         install, plugin checks in a throwaway draft and does not stage anything. For a new \
         attachable capability, compose `std/Attachment@1` with your own component and \
         declare `entry = { label, subject, provides }` on the schema (shown under \
         `construct.entry` in `describe`), optionally with `requires`.\n",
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
        assert!(prompt.contains("std/record@1"));
        assert!(prompt.contains("entry.provides"));
        assert!(prompt.contains("std/check@1"));
        assert!(prompt.contains("std/Context@1.add_member"));
        assert!(prompt.contains("std/Attachment@1"));
    }
}
