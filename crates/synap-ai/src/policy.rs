//! Policy enforcement and observation wrapper over any [`ToolHost`].
//!
//! Built-in agents share the exact same tools as external MCP clients,
//! but different harnesses (ingest, create, migrate) need different guardrails:
//! blocking schema creation during quick capture, requiring every write to land
//! in a draft, pinning a sticky draft across turns, or gating `draft apply`
//! behind host review. [`PolicyToolHost`] enforces those rules at the tool seam
//! without adding policy to the kernel or the turn loop.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use synap_surface::{DraftAction, DraftCommand};
use synap_tools::{
    names, specs, AttachArgs, CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError,
    ToolHost, ToolSpec,
};

/// The only tools a read-only harness may see.
const READ_ONLY_TOOLS: &[&str] = &[
    names::STATUS,
    names::DESCRIBE,
    names::SEARCH,
    names::QUERY,
    names::GET,
];

/// Whether the model may call the `plugin` tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginAccess {
    /// Plugin check and stage calls are permitted (subject to [`DraftPolicy`]).
    Allowed,
    /// Plugin calls are hidden from the catalog and rejected on dispatch.
    Denied,
}

/// Who decides when a draft is published to `main`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyGate {
    /// Forward `draft apply` straight to the inner host.
    Allow,
    /// Intercept `draft apply`, record the draft for user review, and return a
    /// structured `held_for_review` reply instead of mutating `main`.
    HostOnly,
    /// Inspect `changeset` before applying: forward `apply` only when there are
    /// no definition changes, migrations, updates or deletions, and at most
    /// `max_created` new entities; otherwise hold the draft for user review.
    AutoIfLowRisk {
        /// Maximum number of newly created entities eligible for auto-apply.
        max_created: usize,
    },
}

/// How writes interact with drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftPolicy {
    /// Writes to `main` and all draft actions pass through unchanged.
    Unrestricted,
    /// No writes at all: read tools pass, `construct` / `attach` / `call` /
    /// mutating plugin installs are refused, and only `draft list` /
    /// `changeset` are allowed. This is the Answer harness guarantee, enforced
    /// at the tool seam rather than only by hiding tools from the catalog.
    ReadOnly,
    /// Every write (`construct`, `attach`, `call`, `plugin` with `install: true`)
    /// must target an explicit draft, and `draft apply` goes through [`ApplyGate`].
    RequireDraft {
        /// Gate applied to `draft apply`.
        apply: ApplyGate,
        /// When set, all writes and draft mutations must stay inside this
        /// specific draft id, and opening a second draft is refused.
        pinned_draft: Option<String>,
    },
}

/// Policy configuration for [`PolicyToolHost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPolicy {
    /// Whether `plugin` is exposed and permitted.
    pub plugin_access: PluginAccess,
    /// Draft and apply rules.
    pub draft_policy: DraftPolicy,
    /// Schema names (without the `@major`) that only the reviewed Create /
    /// Migrate workflow may create. Which schemas those are is a host
    /// decision, so it lives here as configuration instead of a hard-coded
    /// name check in the guard: the ingest harness reserves the page schema
    /// because a new page has to be seen by a human before it joins the
    /// sidebar, while a custom host can reserve its own or none at all.
    pub reserved_schemas: BTreeSet<String>,
}

impl Default for ToolPolicy {
    fn default() -> Self {
        Self::unrestricted()
    }
}

impl ToolPolicy {
    /// No restrictions; matches the raw evaluation surface.
    #[must_use]
    pub fn unrestricted() -> Self {
        Self {
            plugin_access: PluginAccess::Allowed,
            draft_policy: DraftPolicy::Unrestricted,
            reserved_schemas: BTreeSet::new(),
        }
    }

    /// Default policy for quick scene ingest: no new schemas, draft required,
    /// low-risk pure additions auto-applied up to `max_created`.
    #[must_use]
    pub fn ingest(max_created: usize) -> Self {
        Self {
            plugin_access: PluginAccess::Denied,
            draft_policy: DraftPolicy::RequireDraft {
                apply: ApplyGate::AutoIfLowRisk { max_created },
                pinned_draft: None,
            },
            reserved_schemas: BTreeSet::from(["synap.workspace/page".to_owned()]),
        }
    }

    /// Read-only policy for the Answer harness: no plugin, no writes, no draft
    /// mutation.
    #[must_use]
    pub fn answer() -> Self {
        Self {
            plugin_access: PluginAccess::Denied,
            draft_policy: DraftPolicy::ReadOnly,
            reserved_schemas: BTreeSet::new(),
        }
    }

    /// Default policy for create / migrate harnesses: plugins allowed, draft
    /// required, publishing always held for human review.
    #[must_use]
    pub fn review_required(pinned_draft: Option<String>) -> Self {
        Self {
            plugin_access: PluginAccess::Allowed,
            draft_policy: DraftPolicy::RequireDraft {
                apply: ApplyGate::HostOnly,
                pinned_draft,
            },
            reserved_schemas: BTreeSet::new(),
        }
    }

    /// Reserve one more schema for the reviewed workflow.
    #[must_use]
    pub fn with_reserved_schema(mut self, schema: impl Into<String>) -> Self {
        self.reserved_schemas.insert(schema.into());
        self
    }

    /// Pin an existing draft id on a `RequireDraft` policy.
    #[must_use]
    pub fn with_pinned_draft(mut self, draft_id: impl Into<String>) -> Self {
        match &mut self.draft_policy {
            DraftPolicy::RequireDraft { pinned_draft, .. } => {
                *pinned_draft = Some(draft_id.into());
            }
            DraftPolicy::Unrestricted | DraftPolicy::ReadOnly => {
                self.draft_policy = DraftPolicy::RequireDraft {
                    apply: ApplyGate::HostOnly,
                    pinned_draft: Some(draft_id.into()),
                };
            }
        }
        self
    }
}

/// Deterministic facts observed while a [`PolicyToolHost`] ran.
///
/// Hosts and queue workers read this instead of parsing the model's prose.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyObservation {
    /// Observed changes immediately before an automatic apply.
    pub changes: Option<Value>,
    /// Main-root entities read for an answer, with display titles.
    pub sources: std::collections::BTreeMap<String, String>,
    /// The last draft opened, targeted, or held during the run.
    pub draft_id: Option<String>,
    /// True if a draft was successfully published to `main`.
    pub applied: bool,
    /// True if `draft apply` was intercepted for user review (or a draft with
    /// staged writes was left unapplied).
    pub held_for_review: bool,
    /// Reason recorded when an `apply` was held by the gate.
    pub review_reason: Option<String>,
    /// Entity ids returned by `construct`, `attach`, or `draft batch` during
    /// the run.
    pub created_entities: Vec<String>,
    /// Entity ids modified by `call` during the run.
    pub called_entities: Vec<String>,
    /// Entities targeted by successful batch deletions.
    pub deleted_entities: Vec<String>,
    /// True if a plugin was staged via `plugin { install: true }`.
    pub plugin_staged: bool,
}

impl PolicyObservation {
    /// True if the run mutated any draft or entity.
    #[must_use]
    pub fn has_writes(&self) -> bool {
        !self.created_entities.is_empty()
            || !self.called_entities.is_empty()
            || !self.deleted_entities.is_empty()
            || self.plugin_staged
    }
}

/// A [`ToolHost`] decorator that enforces [`ToolPolicy`] and records
/// [`PolicyObservation`].
pub struct PolicyToolHost {
    inner: Arc<dyn ToolHost>,
    policy: ToolPolicy,
    state: Mutex<PolicyObservation>,
}

impl std::fmt::Debug for PolicyToolHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolicyToolHost")
            .field("policy", &self.policy)
            .finish()
    }
}

impl PolicyToolHost {
    /// Wrap `inner` with `policy`.
    #[must_use]
    pub fn new(inner: Arc<dyn ToolHost>, policy: ToolPolicy) -> Self {
        let initial_draft = match &policy.draft_policy {
            DraftPolicy::RequireDraft { pinned_draft, .. } => pinned_draft.clone(),
            DraftPolicy::Unrestricted | DraftPolicy::ReadOnly => None,
        };
        Self {
            inner,
            policy,
            state: Mutex::new(PolicyObservation {
                draft_id: initial_draft,
                ..PolicyObservation::default()
            }),
        }
    }

    /// Snapshot the policy currently enforced.
    #[must_use]
    pub fn policy(&self) -> &ToolPolicy {
        &self.policy
    }

    /// Snapshot the deterministic facts recorded so far.
    #[must_use]
    pub fn observation(&self) -> PolicyObservation {
        self.state
            .lock()
            .expect("policy state lock poisoned")
            .clone()
    }

    /// Build the filtered tool catalog that matches [`Self::policy`].
    ///
    /// Pass this to [`crate::Agent::with_tools`] so the model only sees actions
    /// this host allows.
    #[must_use]
    pub fn tools(&self) -> Vec<ToolSpec> {
        let read_only = self.policy.draft_policy == DraftPolicy::ReadOnly;
        specs()
            .into_iter()
            .filter_map(|mut spec| {
                if read_only && !READ_ONLY_TOOLS.contains(&spec.name.as_str()) {
                    return None;
                }
                if spec.name == names::PLUGIN && self.policy.plugin_access == PluginAccess::Denied {
                    return None;
                }
                if spec.name == names::DRAFT {
                    self.filter_draft_spec(&mut spec);
                }
                Some(spec)
            })
            .collect()
    }

    fn filter_draft_spec(&self, spec: &mut ToolSpec) {
        let DraftPolicy::RequireDraft {
            apply,
            pinned_draft,
        } = &self.policy.draft_policy
        else {
            return;
        };
        let Some(actions) = spec
            .parameters
            .get_mut("properties")
            .and_then(|p| p.get_mut("action"))
            .and_then(|a| a.get_mut("enum"))
            .and_then(Value::as_array_mut)
        else {
            return;
        };
        if *apply == ApplyGate::HostOnly {
            actions.retain(|v| v.as_str() != Some(DraftAction::Apply.as_str()));
        }
        if pinned_draft.is_some() {
            actions.retain(|v| v.as_str() != Some(DraftAction::Open.as_str()));
        }
    }

    /// Refuse a schema this policy reserves for the reviewed workflow.
    fn check_reserved_schema(&self, schema: &str) -> Result<(), ToolError> {
        let name = schema.split('@').next().unwrap_or(schema);
        if self.policy.reserved_schemas.iter().any(|held| held == name) {
            return Err(ToolError::status(
                403,
                format!("Use Create mode to register `{name}` for review"),
            ));
        }
        Ok(())
    }

    /// `attach` creates a provider entity, so its optional schema is subject
    /// to the same schema write policy as `construct`. When this policy
    /// reserves any schema and the call omits `schema`, the provider cannot be
    /// checked here: require an explicit allowed schema instead of guessing.
    fn check_attach_schema(&self, schema: Option<&str>) -> Result<(), ToolError> {
        match schema {
            Some(schema) => self.check_reserved_schema(schema),
            None if !self.policy.reserved_schemas.is_empty() => Err(ToolError::status(
                403,
                "`attach` must name an explicit provider `schema` that this policy allows; an omitted schema cannot be checked against reserved schemas",
            )),
            None => Ok(()),
        }
    }

    // A queue item can present one draft for review. Keep subsequent writes on
    // that draft once this run has staged a deletion.
    fn deletion_review_target(&self) -> Option<String> {
        let state = self.state.lock().expect("policy state lock poisoned");
        if state.held_for_review && !state.deleted_entities.is_empty() {
            state.draft_id.clone()
        } else {
            None
        }
    }

    fn check_write_draft(&self, tool: &str, draft: Option<&str>) -> Result<(), ToolError> {
        let DraftPolicy::RequireDraft { pinned_draft, .. } = &self.policy.draft_policy else {
            if self.policy.draft_policy == DraftPolicy::ReadOnly {
                return Err(ToolError::status(
                    403,
                    format!(
                        "`{tool}` is disabled in read-only mode; answer with the tools you have"
                    ),
                ));
            }
            return Ok(());
        };
        let held = self.deletion_review_target();
        let pinned_draft = pinned_draft.as_ref().or(held.as_ref());
        let Some(draft_id) = draft else {
            return Err(ToolError::status(
                403,
                match pinned_draft {
                    Some(pinned) => format!(
                        "`{tool}` must target the active draft `{pinned}`; direct writes to main are disabled"
                    ),
                    None => format!(
                        "`{tool}` must target an explicit draft (`draft` id); open a draft first — direct writes to main are disabled"
                    ),
                },
            ));
        };
        if let Some(pinned) = pinned_draft {
            if draft_id != pinned {
                return Err(ToolError::status(
                    403,
                    format!(
                        "`{tool}` targeted draft `{draft_id}`, but this session is pinned to draft `{pinned}`"
                    ),
                ));
            }
        }
        Ok(())
    }

    fn record_draft(&self, draft_id: &str) {
        let mut state = self.state.lock().expect("policy state lock poisoned");
        state.draft_id = Some(draft_id.to_owned());
    }

    fn record_held(&self, draft_id: &str, reason: String) -> Value {
        let mut state = self.state.lock().expect("policy state lock poisoned");
        state.draft_id = Some(draft_id.to_owned());
        state.applied = false;
        state.held_for_review = true;
        state.review_reason = Some(reason.clone());
        json!({
            "applied": false,
            "held_for_review": true,
            "draft": draft_id,
            "reason": reason,
            "message": format!(
                "Draft `{draft_id}` is staged for user review ({reason}). Summarize your changes concisely and stop; the host UI will handle apply."
            ),
        })
    }

    async fn apply_low_risk(
        &self,
        draft_id: &str,
        max_created: usize,
        rebase: bool,
    ) -> Result<Value, ToolError> {
        let mut changeset = self
            .inner
            .draft(DraftCommand::Changeset {
                id: draft_id.to_owned(),
                limit: max_created,
            })
            .await?;
        // The observation is persisted and shown for review, so project secret
        // fields here too; the counts the gate reads are unchanged.
        synap_tools::redact::redact_result(names::DRAFT, &mut changeset);
        let reason = assess_low_risk(&changeset, max_created);
        let root = changeset["root"].as_str().map(str::to_owned);
        self.state
            .lock()
            .expect("policy state lock poisoned")
            .changes = Some(changeset);
        if let Some(reason) = reason {
            return Ok(self.record_held(draft_id, reason));
        }
        let Some(root) = root else {
            return Ok(self.record_held(draft_id, "changeset lacks a reviewable root".into()));
        };
        match self
            .run_draft(DraftCommand::ApplyIfCurrent {
                id: draft_id.to_owned(),
                rebase,
                root,
            })
            .await
        {
            Err(err) if err.status == Some(409) => Ok(self.record_held(draft_id, err.to_string())),
            other => other,
        }
    }
}

/// Returns `None` if `changeset` qualifies as low-risk pure creation, or
/// `Some(reason)` explaining why human review is required.
fn assess_low_risk(changeset: &Value, max_created: usize) -> Option<String> {
    if changeset
        .get("definitions")
        .and_then(Value::as_array)
        .is_some_and(|defs| !defs.is_empty())
    {
        return Some("draft modifies definitions".to_owned());
    }
    if let Some(migration) = changeset.get("migration") {
        let migrated = migration
            .get("migrated")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let failed = migration
            .get("failed")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if migrated > 0 || failed > 0 {
            return Some("draft contains entity migrations".to_owned());
        }
    }
    let Some(entities) = changeset.get("entities") else {
        return Some("changeset did not report entity counts".to_owned());
    };
    let created = entities.get("created").and_then(Value::as_u64).unwrap_or(0) as usize;
    let changed = entities.get("changed").and_then(Value::as_u64).unwrap_or(0);
    let Some(deleted) = entities.get("deleted").and_then(Value::as_u64) else {
        return Some("changeset did not report a deletion count".into());
    };
    if deleted > 0 {
        return Some(format!("draft deletes {deleted} entit(ies)"));
    }
    // A construct followed by delete has no net entity delta, but still
    // publishes a tombstone. Inspect the surviving (undoable) steps as well.
    if changeset["steps"].as_array().is_some_and(|steps| {
        steps.iter().any(|step| {
            step["ok"] == true && (step["tool"] == "delete" || step["contains_delete"] == true)
        })
    }) {
        return Some("draft contains a deletion".to_owned());
    }
    if changed > 0 {
        return Some(format!("draft modifies {changed} existing entit(ies)"));
    }
    if created > max_created {
        return Some(format!(
            "draft creates {created} entities (auto-apply limit is {max_created})"
        ));
    }
    None
}

#[async_trait]
impl ToolHost for PolicyToolHost {
    async fn status(&self) -> Result<Value, ToolError> {
        self.inner.status().await
    }

    async fn describe(&self) -> Result<Value, ToolError> {
        self.inner.describe().await
    }

    async fn describe_in(&self, draft: Option<&str>) -> Result<Value, ToolError> {
        self.inner.describe_in(draft).await
    }

    async fn search(&self, args: synap_tools::SearchArgs) -> Result<Value, ToolError> {
        self.inner.search(args).await
    }

    async fn query(&self, args: QueryArgs) -> Result<Value, ToolError> {
        self.inner.query(args).await
    }

    async fn get(&self, args: GetArgs) -> Result<Value, ToolError> {
        let id = args.entity.clone();
        let main = args.draft.is_none();
        let result = self.inner.get(args).await?;
        if main {
            let mut state = self.state.lock().expect("policy state lock poisoned");
            let mut record = |id: String, entity: &Value| {
                let title = entity
                    .pointer("/traits/std~1Titled@1/title")
                    .and_then(Value::as_str)
                    .or_else(|| entity.pointer("/fields/title").and_then(Value::as_str))
                    .unwrap_or("相关记录");
                state.sources.insert(id, title.into());
            };
            if let Some(id) = id {
                record(id, &result);
            } else if let Some(rows) = result["results"].as_array() {
                for row in rows {
                    if row["status"] == "ok" {
                        if let (Some(id), Some(entity)) = (row["id"].as_str(), row.get("entity")) {
                            record(id.to_owned(), entity);
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    async fn construct(&self, args: ConstructArgs) -> Result<Value, ToolError> {
        self.check_reserved_schema(&args.schema)?;
        self.check_write_draft(names::CONSTRUCT, args.draft.as_deref())?;
        if let Some(draft) = &args.draft {
            self.record_draft(draft);
        }
        let out = self.inner.construct(args).await?;
        if let Some(id) = out.get("id").and_then(Value::as_str) {
            self.state
                .lock()
                .expect("policy state lock poisoned")
                .created_entities
                .push(id.to_owned());
        }
        Ok(out)
    }

    async fn attach(&self, args: AttachArgs) -> Result<Value, ToolError> {
        self.check_attach_schema(args.schema.as_deref())?;
        self.check_write_draft(names::ATTACH, args.draft.as_deref())?;
        if let Some(draft) = &args.draft {
            self.record_draft(draft);
        }
        let out = self.inner.attach(args).await?;
        if let Some(id) = out.get("id").and_then(Value::as_str) {
            self.state
                .lock()
                .expect("policy state lock poisoned")
                .created_entities
                .push(id.to_owned());
        }
        Ok(out)
    }

    async fn call(&self, args: CallArgs) -> Result<Value, ToolError> {
        self.check_write_draft(names::CALL, args.draft.as_deref())?;
        if let Some(draft) = &args.draft {
            self.record_draft(draft);
        }
        let entity = args.entity.clone();
        let out = self.inner.call(args).await?;
        self.state
            .lock()
            .expect("policy state lock poisoned")
            .called_entities
            .push(entity);
        Ok(out)
    }

    async fn plugin(&self, args: PluginArgs) -> Result<Value, ToolError> {
        if self.policy.plugin_access == PluginAccess::Denied {
            return Err(ToolError::status(
                403,
                "`plugin` is disabled in this mode; use existing schemas or ask the user before switching to create mode",
            ));
        }
        if args.install {
            self.check_write_draft(names::PLUGIN, args.draft.as_deref())?;
        }
        let install = args.install;
        let draft = args.draft.clone();
        let out = self.inner.plugin(args).await?;
        if install {
            let mut state = self.state.lock().expect("policy state lock poisoned");
            if let Some(draft) = draft {
                state.draft_id = Some(draft);
            }
            state.plugin_staged = true;
        }
        Ok(out)
    }

    async fn draft(&self, command: DraftCommand) -> Result<Value, ToolError> {
        if let DraftCommand::Batch { ops, .. } = &command {
            for op in ops.as_array().into_iter().flatten() {
                if op.get("op").and_then(Value::as_str) == Some("attach") {
                    self.check_attach_schema(op.get("schema").and_then(Value::as_str))?;
                } else if let Some(schema) = op.get("schema").and_then(Value::as_str) {
                    self.check_reserved_schema(schema)?;
                }
            }
        }
        let held = self.deletion_review_target();
        match &self.policy.draft_policy {
            DraftPolicy::Unrestricted => self.run_draft(command).await,
            DraftPolicy::ReadOnly => match &command {
                DraftCommand::List | DraftCommand::Changeset { .. } => {
                    self.inner.draft(command).await
                }
                _ => Err(ToolError::status(
                    403,
                    "draft mutations are disabled in read-only mode",
                )),
            },
            DraftPolicy::RequireDraft {
                apply,
                pinned_draft,
            } => match &command {
                DraftCommand::Open => {
                    if let Some(pinned) = pinned_draft.as_ref().or(held.as_ref()) {
                        return Err(ToolError::status(
                            403,
                            format!(
                                "cannot open a new draft; this session is pinned to active draft `{pinned}`"
                            ),
                        ));
                    }
                    self.run_draft(command).await
                }
                DraftCommand::ApplyIfCurrent { id, rebase, .. } => {
                    if let Some(pinned) = pinned_draft.as_ref().or(held.as_ref()) {
                        if id != pinned {
                            return Err(ToolError::status(
                                403,
                                format!("cannot apply draft `{id}`; active draft is `{pinned}`"),
                            ));
                        }
                    }
                    match *apply {
                        ApplyGate::Allow => self.run_draft(command).await,
                        ApplyGate::HostOnly => {
                            Ok(self
                                .record_held(id, "host review is required in this mode".to_owned()))
                        }
                        ApplyGate::AutoIfLowRisk { max_created } => {
                            self.apply_low_risk(id, max_created, *rebase).await
                        }
                    }
                }
                DraftCommand::Undo { id, .. }
                | DraftCommand::Discard { id }
                | DraftCommand::Batch { id, .. } => {
                    if let Some(pinned) = pinned_draft.as_ref().or(held.as_ref()) {
                        if id != pinned {
                            return Err(ToolError::status(
                                403,
                                format!(
                                    "cannot modify draft `{id}`; this session is pinned to `{pinned}`"
                                ),
                            ));
                        }
                    }
                    self.run_draft(command).await
                }
                DraftCommand::List | DraftCommand::Changeset { .. } => {
                    self.inner.draft(command).await
                }
            },
        }
    }
}

impl PolicyToolHost {
    async fn run_draft(&self, command: DraftCommand) -> Result<Value, ToolError> {
        let mut out = self.inner.draft(command.clone()).await?;
        let mut state = self.state.lock().expect("policy state lock poisoned");
        if let DraftCommand::Open = command {
            state.draft_id = out["id"].as_str().map(str::to_owned);
        } else if let Some(id) = command_draft_id(&command) {
            state.draft_id = Some(id.to_owned());
        }
        match command {
            DraftCommand::ApplyIfCurrent { .. } if out["applied"] == true => {
                state.applied = true;
                state.held_for_review = false;
            }
            DraftCommand::Batch { ops, .. } => {
                if let (Some(ops), Some(results)) = (ops.as_array(), out["results"].as_array()) {
                    for (op, result) in ops.iter().zip(results) {
                        let Some(entity) = result["entity"].as_str() else {
                            continue;
                        };
                        match op["op"].as_str() {
                            Some("construct" | "attach") => {
                                state.created_entities.push(entity.into());
                            }
                            Some("call") => state.called_entities.push(entity.into()),
                            Some("delete") => state.deleted_entities.push(entity.into()),
                            _ => {}
                        }
                    }
                }
                if matches!(
                    self.policy.draft_policy,
                    DraftPolicy::RequireDraft {
                        apply: ApplyGate::AutoIfLowRisk { .. },
                        ..
                    }
                ) && ops
                    .as_array()
                    .is_some_and(|ops| ops.iter().any(|op| op["op"] == "delete"))
                {
                    state.applied = false;
                    state.held_for_review = true;
                    state.review_reason = Some("draft contains a deletion".into());
                    out["held_for_review"] = json!(true);
                }
            }
            DraftCommand::Discard { .. }
                if state.held_for_review && !state.deleted_entities.is_empty() =>
            {
                state.deleted_entities.clear();
                state.held_for_review = false;
                state.review_reason = None;
                state.draft_id = None;
            }
            _ => {}
        }
        Ok(out)
    }
}

fn command_draft_id(command: &DraftCommand) -> Option<&str> {
    match command {
        DraftCommand::Open | DraftCommand::List => None,
        DraftCommand::Changeset { id, .. }
        | DraftCommand::Undo { id, .. }
        | DraftCommand::ApplyIfCurrent { id, .. }
        | DraftCommand::Discard { id }
        | DraftCommand::Batch { id, .. } => Some(id.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeHost {
        changeset: Mutex<Value>,
        applied: Mutex<Vec<String>>,
    }

    impl FakeHost {
        fn with_changeset(changeset: Value) -> Self {
            Self {
                changeset: Mutex::new(changeset),
                applied: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl ToolHost for FakeHost {
        async fn status(&self) -> Result<Value, ToolError> {
            Ok(json!({ "ok": true }))
        }
        async fn describe(&self) -> Result<Value, ToolError> {
            Ok(json!({ "schemas": [] }))
        }
        async fn query(&self, _: QueryArgs) -> Result<Value, ToolError> {
            Ok(json!([]))
        }
        async fn get(&self, _: GetArgs) -> Result<Value, ToolError> {
            Ok(json!({}))
        }
        async fn construct(&self, _: ConstructArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": "ent-1" }))
        }
        async fn attach(&self, _: AttachArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": "ent-attached" }))
        }
        async fn call(&self, args: CallArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": args.entity }))
        }
        async fn plugin(&self, _: PluginArgs) -> Result<Value, ToolError> {
            Ok(json!({ "ok": true }))
        }
        async fn draft(&self, command: DraftCommand) -> Result<Value, ToolError> {
            match command {
                DraftCommand::Open => Ok(json!({ "id": "d1" })),
                DraftCommand::Changeset { .. } => {
                    Ok(self.changeset.lock().expect("lock poisoned").clone())
                }
                DraftCommand::ApplyIfCurrent { id, .. } => {
                    self.applied.lock().expect("lock poisoned").push(id);
                    Ok(json!({ "applied": true }))
                }
                DraftCommand::Batch { .. } => {
                    Ok(json!({ "results": [{ "index": 0, "entity": "ent-batch" }] }))
                }
                _ => Ok(json!({ "ok": true })),
            }
        }
    }

    #[tokio::test]
    async fn reserved_schemas_are_policy_data_not_a_hard_coded_name() {
        let page = |schema: &str| ConstructArgs {
            schema: schema.into(),
            args: json!({}),
            draft: Some("d1".into()),
        };
        // 没有预设保留集合的同一份 guard 允许建页：判断来自策略，不来自 guard
        // 里写死的 Schema 名字。
        let open = PolicyToolHost::new(
            Arc::new(FakeHost::with_changeset(json!({}))),
            ToolPolicy::unrestricted(),
        );
        assert!(open.construct(page("synap.workspace/page@1")).await.is_ok());

        // 宿主保留自己的 Schema 时同样被拒：命中的是策略，不是具体名字。
        let reserved = PolicyToolHost::new(
            Arc::new(FakeHost::with_changeset(json!({}))),
            ToolPolicy::ingest(4).with_reserved_schema("test.ledger/entry"),
        );
        let err = reserved
            .construct(page("test.ledger/entry@2"))
            .await
            .expect_err("a reserved schema must wait for review");
        assert_eq!(err.status, Some(403), "{err}");
    }

    #[tokio::test]
    async fn navigation_entries_cannot_be_auto_ingested_in_a_batch_or_directly() {
        let host = PolicyToolHost::new(
            Arc::new(FakeHost::with_changeset(json!({}))),
            ToolPolicy::ingest(4),
        );
        let entry = ConstructArgs {
            schema: "synap.workspace/page@1".into(),
            args: json!({}),
            draft: Some("d1".into()),
        };
        assert!(host.construct(entry).await.is_err());
        assert!(host
            .draft(DraftCommand::Batch {
                id: "d1".into(),
                ops: json!([{"op":"construct","schema":"synap.workspace/page@1","args":{}}]),
            })
            .await
            .is_err());
    }

    #[tokio::test]
    async fn the_reviewed_changeset_keeps_the_settings_key_out() {
        const SENTINEL: &str = "sentinel-2f6d1c8a-not-a-real-key";
        let inner = Arc::new(FakeHost::with_changeset(json!({
            "definitions": [],
            "root": "inspected-root",
            "steps": [],
            "migration": { "migrated": 0, "failed": [] },
            "entities": {
                "created": 1,
                "changed": 0,
                "deleted": 0,
                "sample": [{
                    "id": "0193a000-0000-7000-8000-000000000001",
                    "kind": "created",
                    "before": null,
                    "after": { "$self": {
                        "base_url": "https://a.example",
                        "model": "first",
                        "api_key": SENTINEL,
                        "revision": 1
                    }}
                }]
            }
        })));
        let host = PolicyToolHost::new(inner, ToolPolicy::ingest(2));
        host.draft(DraftCommand::Open).await.expect("open");
        let applied = host
            .draft(DraftCommand::ApplyIfCurrent {
                id: "d1".to_owned(),
                rebase: true,
                root: "inspected-root".to_owned(),
            })
            .await
            .expect("low risk apply");
        assert_eq!(applied["applied"], true);
        let observed = host.observation();
        let changes = observed.changes.expect("changeset was observed");
        assert!(!changes.to_string().contains(SENTINEL), "{changes}");
        assert_eq!(changes["root"], "inspected-root");
        assert_eq!(changes["entities"]["created"], 1);
    }

    #[tokio::test]
    async fn ingest_policy_blocks_plugin_and_main_writes() {
        let inner = Arc::new(FakeHost::with_changeset(json!({
            "definitions": [],
            "root": "inspected-root",
            "entities": { "created": 1, "changed": 0, "deleted": 0 }
        })));
        let host = PolicyToolHost::new(inner.clone(), ToolPolicy::ingest(2));

        let tool_names: Vec<_> = host.tools().into_iter().map(|s| s.name).collect();
        assert!(!tool_names.contains(&names::PLUGIN.to_owned()));

        let err = host
            .plugin(PluginArgs {
                source: "plugin \"x\" { api = 1 }".to_owned(),
                install: true,
                draft: Some("d1".to_owned()),
            })
            .await
            .expect_err("plugin must be blocked in ingest");
        assert_eq!(err.status, Some(403));

        let err = host
            .construct(ConstructArgs {
                schema: "mem/note@1".to_owned(),
                args: json!({}),
                draft: None,
            })
            .await
            .expect_err("direct main write must be blocked");
        assert_eq!(err.status, Some(403));

        host.draft(DraftCommand::Open).await.expect("open");
        host.construct(ConstructArgs {
            schema: "mem/note@1".to_owned(),
            args: json!({}),
            draft: Some("d1".to_owned()),
        })
        .await
        .expect("draft construct");
        let applied = host
            .draft(DraftCommand::ApplyIfCurrent {
                id: "d1".to_owned(),
                rebase: true,
                root: "inspected-root".to_owned(),
            })
            .await
            .expect("low risk apply");
        assert_eq!(applied["applied"], true);
        let obs = host.observation();
        assert!(obs.applied);
        assert!(!obs.held_for_review);
        assert_eq!(obs.created_entities, vec!["ent-1"]);
    }

    #[tokio::test]
    async fn ingest_holds_the_delete_batch_even_without_an_apply_request() {
        let inner = Arc::new(FakeHost::with_changeset(json!({
            "root": "reviewed", "entities": { "created": 0, "changed": 0, "deleted": 1 }
        })));
        let host = PolicyToolHost::new(inner.clone(), ToolPolicy::ingest(2));
        let reply = host
            .draft(DraftCommand::Batch {
                id: "d1".into(),
                ops: json!([{"op": "delete", "entity": "ent-batch"}]),
            })
            .await
            .unwrap();
        assert_eq!(reply["held_for_review"], true);
        assert!(host.draft(DraftCommand::Open).await.is_err());
        assert!(host
            .draft(DraftCommand::ApplyIfCurrent {
                id: "other".into(),
                rebase: true,
                root: "reviewed".into(),
            })
            .await
            .is_err());
        let reply = host
            .draft(DraftCommand::ApplyIfCurrent {
                id: "d1".into(),
                rebase: true,
                root: "reviewed".into(),
            })
            .await
            .unwrap();
        assert_eq!(reply["applied"], false);
        assert!(inner.applied.lock().unwrap().is_empty());
        let observed = host.observation();
        assert!(observed.created_entities.is_empty());
        assert_eq!(observed.deleted_entities, vec!["ent-batch"]);
        assert!(observed.held_for_review);
        assert_eq!(observed.draft_id.as_deref(), Some("d1"));
    }

    #[tokio::test]
    async fn auto_apply_gate_holds_high_risk_changesets_for_review() {
        let inner = Arc::new(FakeHost::with_changeset(json!({
            "definitions": [],
            "entities": { "created": 1, "changed": 2, "deleted": 0 }
        })));
        let host = PolicyToolHost::new(inner.clone(), ToolPolicy::ingest(2));
        let out = host
            .draft(DraftCommand::ApplyIfCurrent {
                id: "d1".to_owned(),
                rebase: true,
                root: "reviewed".to_owned(),
            })
            .await
            .expect("intercepted apply returns guidance");
        assert_eq!(out["applied"], false);
        assert_eq!(out["held_for_review"], true);
        assert!(inner.applied.lock().expect("lock poisoned").is_empty());

        let obs = host.observation();
        assert!(!obs.applied);
        assert!(obs.held_for_review);
        assert_eq!(obs.draft_id.as_deref(), Some("d1"));
    }

    #[tokio::test]
    async fn pinned_draft_prevents_opening_second_draft_and_hides_apply_in_host_only() {
        let inner = Arc::new(FakeHost::with_changeset(json!({})));
        let host = PolicyToolHost::new(
            inner,
            ToolPolicy::review_required(Some("d-sticky".to_owned())),
        );

        let draft_spec = host
            .tools()
            .into_iter()
            .find(|s| s.name == names::DRAFT)
            .expect("draft tool");
        let allowed: Vec<&str> = draft_spec.parameters["properties"]["action"]["enum"]
            .as_array()
            .expect("enum")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!allowed.contains(&"open"));
        assert!(!allowed.contains(&"apply"));

        assert!(host.draft(DraftCommand::Open).await.is_err());
        assert!(host
            .construct(ConstructArgs {
                schema: "a/b@1".to_owned(),
                args: json!({}),
                draft: Some("other".to_owned()),
            })
            .await
            .is_err());

        let held = host
            .draft(DraftCommand::ApplyIfCurrent {
                id: "d-sticky".to_owned(),
                rebase: true,
                root: "reviewed".to_owned(),
            })
            .await
            .expect("host-only hold");
        assert_eq!(held["held_for_review"], true);
        assert!(host.observation().held_for_review);
    }

    #[tokio::test]
    async fn read_only_answer_policy_blocks_writes_even_when_dispatched_directly() {
        let inner = Arc::new(FakeHost::with_changeset(json!({})));
        let host = PolicyToolHost::new(inner.clone(), ToolPolicy::answer());

        let tools: Vec<String> = host.tools().into_iter().map(|spec| spec.name).collect();
        assert_eq!(
            tools,
            vec![
                names::STATUS,
                names::DESCRIBE,
                names::SEARCH,
                names::QUERY,
                names::GET,
            ],
            "the catalog cannot offer a write tool in read-only mode"
        );

        // Reads still work through the same seam.
        assert!(host
            .dispatch("query", json!({"projection": "p"}))
            .await
            .is_ok());
        assert!(host.dispatch("status", json!({})).await.is_ok());
        assert!(host
            .dispatch("draft", json!({"action": "changeset", "id": "d1"}))
            .await
            .is_ok());
        assert!(host.draft(DraftCommand::List).await.is_ok());

        // Every write path is refused at the policy seam, not only hidden from
        // the catalog: no indirect write through `batch`, `plugin`, or apply.
        for (name, args) in [
            (
                "construct",
                json!({"schema": "mem/note@1", "args": {}, "draft": "d1"}),
            ),
            (
                "attach",
                json!({
                    "entity": "e", "trait": "std/Checkable@1",
                    "schema": "std/check@1", "args": {}, "draft": "d1",
                }),
            ),
            (
                "call",
                json!({
                    "entity": "e", "trait": "std/Titled@1", "method": "set_title",
                    "args": {}, "draft": "d1",
                }),
            ),
            (
                "plugin",
                json!({"source": "plugin \"x\" {}", "install": true, "draft": "d1"}),
            ),
            ("draft", json!({"action": "open"})),
            (
                "draft",
                json!({"action": "batch", "id": "d1", "ops": [{"op": "delete", "entity": "e"}]}),
            ),
            (
                "draft",
                json!({"action": "apply", "id": "d1", "expected_root": "root"}),
            ),
            ("draft", json!({"action": "discard", "id": "d1"})),
        ] {
            let error = host.dispatch(name, args).await.expect_err(name);
            assert_eq!(error.status, Some(403), "{name}: {error}");
        }
        assert!(
            inner.applied.lock().unwrap().is_empty(),
            "read-only mode never publishes"
        );
        let observed = host.observation();
        assert!(!observed.has_writes());
        assert!(!observed.applied);
    }

    #[tokio::test]
    async fn attach_requires_draft_and_checks_reserved_provider_schemas() {
        let inner = Arc::new(FakeHost::with_changeset(json!({})));
        let host = PolicyToolHost::new(inner, ToolPolicy::ingest(2));

        let attach = |schema: Option<&str>, draft: Option<&str>| AttachArgs {
            entity: "source-1".to_owned(),
            trait_id: "std/Checkable@1".to_owned(),
            schema: schema.map(str::to_owned),
            args: json!({}),
            draft: draft.map(str::to_owned),
        };

        let err = host
            .attach(attach(Some("std/check@1"), None))
            .await
            .expect_err("main attach is a write");
        assert_eq!(err.status, Some(403));

        let err = host
            .attach(attach(None, Some("d1")))
            .await
            .expect_err("an omitted provider cannot be checked against reserved schemas");
        assert_eq!(err.status, Some(403));

        let err = host
            .attach(attach(Some("synap.workspace/page@1"), Some("d1")))
            .await
            .expect_err("reserved provider schema must be refused");
        assert_eq!(err.status, Some(403));

        let out = host
            .attach(attach(Some("std/check@1"), Some("d1")))
            .await
            .expect("explicit allowed provider schema");
        assert_eq!(out["id"], "ent-attached");
        let obs = host.observation();
        assert_eq!(obs.created_entities, vec!["ent-attached"]);
        assert_eq!(obs.draft_id.as_deref(), Some("d1"));

        host.draft(DraftCommand::Batch {
            id: "d1".into(),
            ops: json!([{
                "op": "attach",
                "entity": "source-1",
                "trait": "std/Checkable@1",
                "schema": "std/check@1",
                "bind": "check",
            }]),
        })
        .await
        .expect("explicit allowed provider schema in a batch");
        assert_eq!(
            host.observation().created_entities,
            vec!["ent-attached", "ent-batch"]
        );

        // Batch steps go through the same schema check and record creation.
        let err = host
            .draft(DraftCommand::Batch {
                id: "d1".into(),
                ops: json!([{
                    "op": "attach",
                    "entity": "source-1",
                    "trait": "std/Checkable@1",
                    "bind": "check",
                }]),
            })
            .await
            .expect_err("omitted schema cannot bypass reserved schemas in a batch");
        assert_eq!(err.status, Some(403));
        let err = host
            .draft(DraftCommand::Batch {
                id: "d1".into(),
                ops: json!([{
                    "op": "attach",
                    "entity": "source-1",
                    "trait": "std/Checkable@1",
                    "schema": "synap.workspace/page@1",
                }]),
            })
            .await
            .expect_err("reserved schema is refused in a batch");
        assert_eq!(err.status, Some(403));
    }
}
