//! Scene-specialized harness profiles and context warmup (docs/013 §三.2).
//!
//! All harnesses share the same [`crate::Agent`] loop and fixed tool
//! catalog. What changes between modes is the prompt framing, pre-warmed scene
//! context, and [`ToolPolicy`] enforced at the tool boundary.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::policy::ToolPolicy;

/// Default auto-apply entity threshold for low-risk ingest drafts.
pub const DEFAULT_INGEST_AUTO_APPLY_LIMIT: usize = 2;

/// Operating mode for a scene-terminal harness run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessProfile {
    /// Answer a question using read-only tools.
    Answer,
    /// Default terminal path: capture raw material without upfront
    /// classification, add capabilities or links when needed, auto-apply small
    /// pure additions, hold risky changes.
    Ingest,
    /// Schema / projection / view creation: stage definitions and a sample
    /// entity inside one draft, verify via `query`, and hand off for review.
    Create,
    /// Schema upgrade (`@2` + `upgrade`) or bulk reorganization: stage in a
    /// draft, inspect migration failures, and hand off for review.
    Migrate,
}

impl HarnessProfile {
    /// Default [`ToolPolicy`] for this harness mode.
    #[must_use]
    pub fn default_policy(self, pinned_draft: Option<String>) -> ToolPolicy {
        match self {
            Self::Ingest => {
                let mut policy = ToolPolicy::ingest(DEFAULT_INGEST_AUTO_APPLY_LIMIT);
                if let Some(draft) = pinned_draft {
                    policy = policy.with_pinned_draft(draft);
                }
                policy
            }
            Self::Answer => ToolPolicy::answer(),
            Self::Create | Self::Migrate => ToolPolicy::review_required(pinned_draft),
        }
    }

    /// Assemble the mode-specific system prompt with pre-warmed [`SceneContext`].
    #[must_use]
    pub fn system_prompt(self, ctx: &SceneContext, extra: Option<&str>) -> String {
        let mut out = String::from(
            "You are Synap's scene-terminal assistant. Synap is a local-first structured store: \
             entities have schemas, capabilities (traits) and projections. Act only through the \
             provided tools; never invent entity ids, schema names or field names. Respond in the user's language.\n\n",
        );
        match self {
            Self::Answer => out.push_str("Answer the question in the user's language. Use read-only tools to verify data. Refer to source records by title and distinguish pending notes from confirmed records. Answer directly with readable paragraphs.\n"),
            Self::Ingest => {
                out.push_str(
                    "## Mode: Scene Ingest\n\
                     - Capture the user's raw material verbatim first with `std/record@1` \
                       (`body` and optional `attributes`) inside a draft instead of forcing an \
                       upfront classification; add capabilities or links as separate entities \
                       when needed. Use `draft` action `open`, then `construct` / `attach` / \
                       `call` or `draft` action `batch`.\n\
                     - When the scene context already includes a catalog summary with constructor \
                       arguments and attach entries (`entry.provides` / `subject` / `requires`), \
                       skip calling `describe` unless you need details not listed.\n\
                     - A workspace scene_id identifies a Page, not a membership target. Read the \
                       Page and follow its explicit entity ref. Only if that target actually \
                       exposes `std/Context@1`, add a new or selected \
                       entity as a member by calling `std/Context@1.add_member` on the context \
                       entity; never use `attach` to add context members. `attach` creates an \
                       independent capability entity B pointing at an existing record A (for \
                       example `std/check@1` provides `std/Checkable@1`; A is not modified). \
                       Use only a trait declared by a schema's `construct.entry.provides`, with \
                       the source bound through `entry.subject` rather than passed in `args`. \
                       In this restricted mode select the provider `schema` explicitly. A \
                       titled `synap.workspace/todo@1` is made with normal `construct`, not attach.\n\
                     - Prefer the fewest writes. Do NOT invent new schemas in this mode (`plugin` \
                       is disabled). If existing schemas cannot faithfully hold a recurring \
                       tracking need, store a concise fallback note or report that Create mode \
                       is recommended.\n\
                     - Call `draft` action `apply` when finished: low-risk additions will apply \
                       automatically; higher-risk drafts will be held for user review.\n",
                );
            }
            Self::Create => {
                out.push_str(
                    "## Mode: Tool & Schema Creation\n\
                     - Call `describe` (with your draft id) to inspect existing definitions and \
                       the plugin authoring guide before writing Lua.\n\
                     - Reuse standard components (`std/Title@1`, `std/Text@1`, `std/Check@1`, \
                       `std/Time@1`, `std/Tags@1`, `std/Children@1`, `std/Members@1`, \
                       `std/Attention@1`, `std/Attachment@1`) instead of duplicating fields.\n\
                     - For a new attachable capability, compose `std/Attachment@1` (which \
                       supplies `subject: ref?` and a custom delegated `std/AttachedTo@1` with \
                       `detach` / `set_subject`) with your own component declaring the state and \
                       trait, and advertise it with \
                       `entry = { label, subject = \"subject\", provides = \"<trait>@1\" }` \
                       (optionally `requires` for a trait the source must expose). `std/check@1` \
                       is the built-in minimal `std/Checkable@1` carrier. Keep independent titled \
                       entities (for example `synap.workspace/todo@1`) as normal schemas without \
                       `entry.provides`.\n\
                     - Stage the plugin in your draft with `plugin` (`install: true`, `draft: id`), \
                       describe that draft again, construct the user's input as a real sample \
                       entity inside the same draft, and verify with `query`.\n\
                     - For a user-facing tool, query synap.workspace/all_pages in that draft. \
                       Reuse the existing page ID or construct synap.workspace/page@2 with a human \
                       title and exactly one source: a public projection (optional typed prefix) \
                       or an entity ref. position orders pages, view_id prefers a compatible view, \
                       listed=false keeps a page off the sidebar. Verify the target and check pinned \
                       entries in synap.workspace/pages. Intermediate results and standalone visual \
                       changes do not need a page.\n\
                     - Leave the draft staged for human review (do not expect auto-apply). \
                       Provide a declarative view when useful. Summarize the tool and sample in the user's language.\n",
                );
            }
            Self::Migrate => {
                out.push_str(
                    "## Mode: Schema Migration & Reorganization\n\
                     - Call `describe` and inspect real sample entities before writing `upgrade` \
                       or bulk `draft` `batch` changes.\n\
                     - Stage every change in a single draft, inspect `draft` action `changeset` \
                       to verify migrated counts and check for failed entities.\n\
                     - Leave the draft staged for human review and summarize what changed, \
                       how many entities migrated, and any failures.\n",
                );
            }
        }

        out.push_str("\n## Active Scene\n");
        let _ = writeln!(out, "- scene_id: `{}`", ctx.scene_id);
        if let Some(title) = &ctx.scene_title {
            let _ = writeln!(out, "- title: {title}");
        }
        if let Some(draft) = &ctx.active_draft {
            let _ = writeln!(
                out,
                "- active_draft: `{draft}` (reuse this draft id for every read/write; do not open another)"
            );
        }
        if !ctx.recent_items.is_empty() {
            out.push_str("- recent_items:\n");
            for item in &ctx.recent_items {
                let _ = writeln!(out, "  - {item}");
            }
        }
        if let Some(summary) = &ctx.catalog_summary {
            if !summary.is_empty() {
                out.push_str("\n## Vault Summary\n");
                out.push_str(summary);
                if !summary.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
        if let Some(extra) = extra {
            out.push_str("\n## Host Instructions\n");
            out.push_str(extra);
            if !extra.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }
}

/// Pre-warmed context for the scene where a terminal entry was submitted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneContext {
    /// Target scene entity id (e.g. a `std/context` or view-instance UUID).
    pub scene_id: String,
    /// Human-readable title of the scene, when known.
    pub scene_title: Option<String>,
    /// Short summaries of recent items in the scene (for follow-up continuity).
    pub recent_items: Vec<String>,
    /// Compact schema/projection digest (typically produced by [`summarize_describe`]).
    pub catalog_summary: Option<String>,
    /// Existing sticky draft id when continuing a held review.
    pub active_draft: Option<String>,
}

impl SceneContext {
    /// Create a minimal context bound to `scene_id`.
    #[must_use]
    pub fn new(scene_id: impl Into<String>) -> Self {
        Self {
            scene_id: scene_id.into(),
            ..Self::default()
        }
    }
}

/// Condense a full `describe` JSON payload into a compact, token-efficient
/// summary for fast 1-turn [`HarnessProfile::Ingest`] runs.
///
/// Keeps each schema's id, `construct.args` signature, attach entry contract
/// (`entry.provides` / `subject` / `requires`), traits and entity count, plus
/// available projections and trait write methods, while omitting the bulky Lua
/// authoring guide and plugin version history.
#[must_use]
pub fn summarize_describe(describe: &Value) -> String {
    let mut out = String::new();

    if let Some(schemas) = describe.get("schemas").and_then(Value::as_array) {
        if !schemas.is_empty() {
            out.push_str("Schemas:\n");
            for schema in schemas {
                let id = schema.get("id").and_then(Value::as_str).unwrap_or("?");
                let count = schema.get("entities").and_then(Value::as_u64).unwrap_or(0);
                let _ = write!(out, "- `{id}` ({count} entities)");
                if let Some(args) = schema
                    .get("construct")
                    .and_then(|c| c.get("args"))
                    .and_then(Value::as_object)
                {
                    let formatted = format_typed_map(args);
                    let _ = write!(out, " args: {{{formatted}}}");
                }
                if let Some(traits) = schema.get("traits").and_then(Value::as_array) {
                    let names: Vec<&str> = traits.iter().filter_map(Value::as_str).collect();
                    if !names.is_empty() {
                        let _ = write!(out, " traits: [{}]", names.join(", "));
                    }
                }
                let entry = schema
                    .get("construct")
                    .and_then(|construct| construct.get("entry"))
                    .or_else(|| schema.get("entry"));
                if let Some(entry) = entry {
                    let mut parts = Vec::new();
                    for key in ["subject", "provides", "requires"] {
                        if let Some(value) = entry.get(key).and_then(Value::as_str) {
                            parts.push(format!("{key}: {value}"));
                        }
                    }
                    if !parts.is_empty() {
                        let _ = write!(out, " entry: {{{}}}", parts.join(", "));
                    }
                }
                if let Some(doc) = schema.get("doc").and_then(Value::as_str) {
                    let first_line = doc.lines().next().unwrap_or("").trim();
                    if !first_line.is_empty() {
                        let _ = write!(out, " — {first_line}");
                    }
                }
                out.push('\n');
            }
        }
    }

    if let Some(traits) = describe.get("traits").and_then(Value::as_array) {
        let mut writable = Vec::new();
        for tr in traits {
            let id = tr.get("id").and_then(Value::as_str).unwrap_or("?");
            if let Some(write) = tr.get("write").and_then(Value::as_object) {
                if !write.is_empty() {
                    let methods: Vec<String> = write
                        .iter()
                        .map(|(m, def)| {
                            let args = def
                                .get("args")
                                .and_then(Value::as_object)
                                .map(format_typed_map)
                                .unwrap_or_default();
                            format!("{m}({args})")
                        })
                        .collect();
                    writable.push(format!("- `{id}`: {}", methods.join(", ")));
                }
            }
        }
        if !writable.is_empty() {
            out.push_str("Writable traits:\n");
            for line in writable {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }

    if let Some(projections) = describe.get("projections").and_then(Value::as_array) {
        if !projections.is_empty() {
            out.push_str("Projections:\n");
            for proj in projections {
                let name = proj.get("name").and_then(Value::as_str).unwrap_or("?");
                let from = match proj.get("from") {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                    _ => "?".to_owned(),
                };
                let _ = writeln!(out, "- `{name}` (from `{from}`)");
            }
        }
    }

    out
}

fn format_typed_map(map: &serde_json::Map<String, Value>) -> String {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    keys.into_iter()
        .map(|k| {
            let ty = map.get(k).and_then(Value::as_str).unwrap_or("any");
            format!("{k}: {ty}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summarize_describe_extracts_compact_signatures_without_guide() {
        let describe = json!({
            "schemas": [
                {
                    "id": "mem/note@1",
                    "doc": "Personal memory note.\nSecond line omitted.",
                    "entities": 12,
                    "construct": {
                        "args": { "title": "text", "text": "text", "kind": "text?" },
                        "entry": {
                            "label": "Add check",
                            "subject": "subject",
                            "provides": "std/Checkable@1",
                            "requires": "std/HasText@1"
                        }
                    },
                    "traits": ["std/Titled@1", "std/HasText@1"]
                },
                {
                    "id": "std/check@1",
                    "doc": "Add a check without copying text.",
                    "entities": 2,
                    "construct": { "args": { "subject": "ref" } },
                    "entry": {
                        "label": "Add check",
                        "subject": "subject",
                        "provides": "std/Checkable@1"
                    },
                    "traits": ["std/Checkable@1", "std/AttachedTo@1"]
                }
            ],
            "traits": [
                {
                    "id": "std/Checkable@1",
                    "read": { "done": "bool" },
                    "write": { "set_done": { "args": { "done": "bool" } } }
                }
            ],
            "projections": [
                { "name": "mem/recent", "from": "mem/Recall@1" }
            ],
            "authoring_guide": "-- huge lua guide that should not appear"
        });
        let summary = summarize_describe(&describe);
        assert!(summary.contains("`mem/note@1` (12 entities)"));
        assert!(summary.contains("kind: text?, text: text, title: text"));
        assert!(summary.contains(
            "entry: {subject: subject, provides: std/Checkable@1, requires: std/HasText@1}"
        ));
        assert!(summary.contains("`std/check@1` (2 entities)"));
        assert!(summary.contains("entry: {subject: subject, provides: std/Checkable@1}"));
        assert!(summary.contains("`std/Checkable@1`: set_done(done: bool)"));
        assert!(summary.contains("`mem/recent` (from `mem/Recall@1`)"));
        assert!(!summary.contains("huge lua guide"));
    }

    #[test]
    fn ingest_and_create_prompts_reflect_mode_and_sticky_draft() {
        let mut ctx = SceneContext::new("scene-japan");
        ctx.scene_title = Some("Japan Trip".to_owned());
        ctx.active_draft = Some("d42".to_owned());
        ctx.recent_items.push("Flight ¥3200".to_owned());

        let ingest = HarnessProfile::Ingest.system_prompt(&ctx, None);
        assert!(ingest.contains("Mode: Scene Ingest"));
        assert!(ingest.contains("scene-japan"));
        assert!(ingest.contains("Japan Trip"));
        assert!(ingest.contains("d42"));
        assert!(ingest.contains("Flight ¥3200"));
        assert!(ingest.contains("std/record@1"));
        assert!(ingest.contains("entry.provides"));
        assert!(ingest.contains("std/Context@1.add_member"));
        assert!(ingest.contains("std/check@1"));
        assert!(ingest.contains("select the provider `schema` explicitly"));

        let create = HarnessProfile::Create.system_prompt(&ctx, Some("reply in Chinese"));
        assert!(create.contains("Mode: Tool & Schema Creation"));
        assert!(create.contains("reply in Chinese"));
        assert!(create.contains("std/Attachment@1"));
        assert!(create.contains("entry = { label, subject"));
        assert!(create.contains("std/check@1"));
    }
}
