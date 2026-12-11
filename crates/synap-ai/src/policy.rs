//! Policy enforcement and observation wrapper over any [`ToolHost`].
//!
//! Built-in agents share the exact same tools as external MCP clients,
//! but different harnesses (ingest, create, migrate) need different guardrails:
//! blocking schema creation during quick capture, requiring every write to land
//! in a draft, pinning a sticky draft across turns, or gating `draft apply`
//! behind host review. [`PolicyToolHost`] enforces those rules at the tool seam
//! without adding policy to the kernel or the turn loop.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use synap_surface::{DraftAction, DraftCommand};
use synap_tools::{
    names, specs, CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError, ToolHost,
    ToolSpec,
};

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
    /// Every write (`construct`, `call`, `plugin` with `install: true`) must
    /// target an explicit draft, and `draft apply` goes through [`ApplyGate`].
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
        }
    }

    /// Pin an existing draft id on a `RequireDraft` policy.
    #[must_use]
    pub fn with_pinned_draft(mut self, draft_id: impl Into<String>) -> Self {
        match &mut self.draft_policy {
            DraftPolicy::RequireDraft { pinned_draft, .. } => {
                *pinned_draft = Some(draft_id.into());
            }
            DraftPolicy::Unrestricted => {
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
    /// The last draft opened, targeted, or held during the run.
    pub draft_id: Option<String>,
    /// True if a draft was successfully published to `main`.
    pub applied: bool,
    /// True if `draft apply` was intercepted for user review (or a draft with
    /// staged writes was left unapplied).
    pub held_for_review: bool,
    /// Reason recorded when an `apply` was held by the gate.
    pub review_reason: Option<String>,
    /// Entity ids returned by `construct` or `draft batch` during the run.
    pub created_entities: Vec<String>,
    /// Entity ids modified by `call` during the run.
    pub called_entities: Vec<String>,
    /// True if a plugin was staged via `plugin { install: true }`.
    pub plugin_staged: bool,
}

impl PolicyObservation {
    /// True if the run mutated any draft or entity.
    #[must_use]
    pub fn has_writes(&self) -> bool {
        !self.created_entities.is_empty() || !self.called_entities.is_empty() || self.plugin_staged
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
            DraftPolicy::Unrestricted => None,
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
        specs()
            .into_iter()
            .filter_map(|mut spec| {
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

    fn check_write_draft(&self, tool: &str, draft: Option<&str>) -> Result<(), ToolError> {
        let DraftPolicy::RequireDraft { pinned_draft, .. } = &self.policy.draft_policy else {
            return Ok(());
        };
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

    async fn evaluate_auto_apply(
        &self,
        draft_id: &str,
        max_created: usize,
    ) -> Result<Option<String>, ToolError> {
        let changeset = self
            .inner
            .draft(DraftCommand::Changeset {
                id: draft_id.to_owned(),
                limit: 1,
            })
            .await?;
        Ok(assess_low_risk(&changeset, max_created))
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
    let deleted = entities.get("deleted").and_then(Value::as_u64).unwrap_or(0);
    if deleted > 0 {
        return Some(format!("draft deletes {deleted} entit(ies)"));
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
        self.inner.get(args).await
    }

    async fn construct(&self, args: ConstructArgs) -> Result<Value, ToolError> {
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
        match &self.policy.draft_policy {
            DraftPolicy::Unrestricted => {
                let is_apply = matches!(command, DraftCommand::Apply { .. });
                let is_batch = matches!(command, DraftCommand::Batch { .. });
                let is_open = matches!(command, DraftCommand::Open);
                let target_id = command_draft_id(&command).map(str::to_owned);
                let out = self.inner.draft(command).await?;
                self.record_draft_result(is_open, is_apply, is_batch, target_id.as_deref(), &out);
                Ok(out)
            }
            DraftPolicy::RequireDraft {
                apply,
                pinned_draft,
            } => match &command {
                DraftCommand::Open => {
                    if let Some(pinned) = pinned_draft {
                        return Err(ToolError::status(
                            403,
                            format!(
                                "cannot open a new draft; this session is pinned to active draft `{pinned}`"
                            ),
                        ));
                    }
                    let out = self.inner.draft(command).await?;
                    self.record_draft_result(true, false, false, None, &out);
                    Ok(out)
                }
                DraftCommand::Apply { id, .. } => {
                    if let Some(pinned) = pinned_draft {
                        if id != pinned {
                            return Err(ToolError::status(
                                403,
                                format!("cannot apply draft `{id}`; active draft is `{pinned}`"),
                            ));
                        }
                    }
                    match *apply {
                        ApplyGate::Allow => {
                            let id = id.clone();
                            let out = self.inner.draft(command).await?;
                            self.record_draft_result(false, true, false, Some(&id), &out);
                            Ok(out)
                        }
                        ApplyGate::HostOnly => {
                            Ok(self
                                .record_held(id, "host review is required in this mode".to_owned()))
                        }
                        ApplyGate::AutoIfLowRisk { max_created } => {
                            if let Some(reason) = self.evaluate_auto_apply(id, max_created).await? {
                                return Ok(self.record_held(id, reason));
                            }
                            let id = id.clone();
                            let out = self.inner.draft(command).await?;
                            self.record_draft_result(false, true, false, Some(&id), &out);
                            Ok(out)
                        }
                    }
                }
                DraftCommand::Undo { id, .. }
                | DraftCommand::Discard { id }
                | DraftCommand::Batch { id, .. } => {
                    if let Some(pinned) = pinned_draft {
                        if id != pinned {
                            return Err(ToolError::status(
                                403,
                                format!(
                                    "cannot modify draft `{id}`; this session is pinned to `{pinned}`"
                                ),
                            ));
                        }
                    }
                    let is_batch = matches!(command, DraftCommand::Batch { .. });
                    let id = id.clone();
                    let out = self.inner.draft(command).await?;
                    self.record_draft_result(false, false, is_batch, Some(&id), &out);
                    Ok(out)
                }
                DraftCommand::List | DraftCommand::Changeset { .. } => {
                    self.inner.draft(command).await
                }
            },
        }
    }
}

impl PolicyToolHost {
    fn record_draft_result(
        &self,
        is_open: bool,
        is_apply: bool,
        is_batch: bool,
        target_id: Option<&str>,
        out: &Value,
    ) {
        let mut state = self.state.lock().expect("policy state lock poisoned");
        if is_open {
            if let Some(id) = out.get("id").and_then(Value::as_str) {
                state.draft_id = Some(id.to_owned());
            }
        } else if let Some(id) = target_id {
            state.draft_id = Some(id.to_owned());
        }
        if is_apply && out.get("applied").and_then(Value::as_bool).unwrap_or(true) {
            state.applied = true;
            state.held_for_review = false;
        }
        if is_batch {
            if let Some(results) = out.get("results").and_then(Value::as_array) {
                for item in results {
                    if let Some(entity) = item.get("entity").and_then(Value::as_str) {
                        state.created_entities.push(entity.to_owned());
                    }
                }
            }
        }
    }
}

fn command_draft_id(command: &DraftCommand) -> Option<&str> {
    match command {
        DraftCommand::Open | DraftCommand::List => None,
        DraftCommand::Changeset { id, .. }
        | DraftCommand::Undo { id, .. }
        | DraftCommand::Apply { id, .. }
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
                DraftCommand::Apply { id, .. } => {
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
    async fn ingest_policy_blocks_plugin_and_main_writes() {
        let inner = Arc::new(FakeHost::with_changeset(json!({
            "definitions": [],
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
            .draft(DraftCommand::Apply {
                id: "d1".to_owned(),
                rebase: true,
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
    async fn auto_apply_gate_holds_high_risk_changesets_for_review() {
        let inner = Arc::new(FakeHost::with_changeset(json!({
            "definitions": [],
            "entities": { "created": 1, "changed": 2, "deleted": 0 }
        })));
        let host = PolicyToolHost::new(inner.clone(), ToolPolicy::ingest(2));
        let out = host
            .draft(DraftCommand::Apply {
                id: "d1".to_owned(),
                rebase: true,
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
            .draft(DraftCommand::Apply {
                id: "d-sticky".to_owned(),
                rebase: true,
            })
            .await
            .expect("host-only hold");
        assert_eq!(held["held_for_review"], true);
        assert!(host.observation().held_for_review);
    }
}
