//! Asynchronous per-scene input queue worker (docs/013 §二–三).
//!
//! Scene terminals write user inputs immediately without waiting on any LLM.
//! [`SceneQueueWorker`] drains pending entries in the background:
//! - Entries in the **same scene** are processed serially so follow-up inputs
//!   see prior results and never race over conflicting drafts.
//! - Entries in **different scenes** run concurrently up to
//!   [`WorkerConfig::max_concurrent_scenes`].
//! - Transient model/network failures trigger exponential backoff and leave the
//!   entry pending until the AI recovers.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use synap_tools::ToolHost;
use tokio::sync::{mpsc, watch, Notify, Semaphore};

use crate::agent::{Agent, AgentConfig, AgentEvent};
use crate::error::AiError;
use crate::harness::{summarize_describe, HarnessProfile, SceneContext};
use crate::model::ChatModel;
use crate::policy::PolicyToolHost;

/// Optional routing hint attached to a queued terminal entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentHint {
    /// Let the worker default to [`HarnessProfile::Ingest`].
    #[default]
    Auto,
    /// Explicitly run in [`HarnessProfile::Ingest`] mode.
    Ingest,
    /// Explicitly run in [`HarnessProfile::Create`] mode.
    Create,
    /// Explicitly run in [`HarnessProfile::Migrate`] mode.
    Migrate,
}

impl IntentHint {
    /// Map the hint to a concrete [`HarnessProfile`].
    #[must_use]
    pub fn profile(self) -> HarnessProfile {
        match self {
            Self::Auto | Self::Ingest => HarnessProfile::Ingest,
            Self::Create => HarnessProfile::Create,
            Self::Migrate => HarnessProfile::Migrate,
        }
    }
}

/// One queued user input waiting to be processed by [`SceneQueueWorker`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueItem {
    /// Stable id of the queue entry entity.
    pub id: String,
    /// Target scene entity id (determines serialization bucket and context).
    pub scene_id: String,
    /// Optional human-readable scene title.
    pub scene_title: Option<String>,
    /// Raw user text captured by the scene terminal.
    pub text: String,
    /// Optional explicit mode hint.
    pub intent_hint: IntentHint,
    /// Sticky draft id when continuing a revision on a held draft.
    pub active_draft: Option<String>,
    /// Recent items in the same scene for short-window continuity.
    pub recent_items: Vec<String>,
    /// Number of failed attempts already recorded for this item.
    pub attempts: u16,
}

/// Final disposition of one processed [`QueueItem`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemOutcome {
    /// Changes were applied cleanly to `main`.
    Applied {
        /// Entity ids created during the run.
        outputs: Vec<String>,
        /// Short summary from the assistant.
        summary: String,
    },
    /// A draft is staged and awaiting human review.
    AwaitingReview {
        /// Local draft id ready for preview.
        draft_id: String,
        /// Reason or assistant summary shown in the review card.
        summary: String,
    },
    /// Transient failure; item returned to pending for later retry.
    Retrying {
        /// Error message recorded for observability.
        reason: String,
    },
    /// Permanent failure (or retry budget exhausted).
    Failed {
        /// Final error message.
        reason: String,
    },
}

/// Lifecycle notification emitted by [`SceneQueueWorker`] for UI / logging.
#[derive(Debug, Clone)]
pub enum WorkerEvent {
    /// Worker claimed `item_id` in `scene_id` and started processing.
    Started {
        /// Queue item id.
        item_id: String,
        /// Scene id.
        scene_id: String,
        /// Selected harness profile.
        profile: HarnessProfile,
    },
    /// Fine-grained agent event for an in-flight queue item.
    Agent {
        /// Queue item id.
        item_id: String,
        /// Scene id.
        scene_id: String,
        /// Underlying agent event.
        event: AgentEvent,
    },
    /// Worker finished processing `item_id`.
    Finished {
        /// Queue item id.
        item_id: String,
        /// Scene id.
        scene_id: String,
        /// Resulting disposition.
        outcome: ItemOutcome,
    },
}

/// Storage adapter backing [`SceneQueueWorker`].
///
/// Kept behind a trait so the worker can run against the `std/scene_queue`
/// vault projection in production or an in-memory queue in tests.
#[async_trait]
pub trait QueueStore: Send + Sync {
    /// List currently pending items ordered FIFO within each scene.
    async fn fetch_pending(&self) -> Result<Vec<QueueItem>, String>;

    /// Atomically claim `item_id` for `worker_id`. Returns `false` if another
    /// worker already claimed or dismissed it.
    async fn claim(&self, item_id: &str, worker_id: &str) -> Result<bool, String>;

    /// Mark `item_id` as applied to `main` with its resulting entity refs.
    async fn mark_applied(
        &self,
        item_id: &str,
        outputs: Vec<String>,
        summary: String,
    ) -> Result<(), String>;

    /// Mark `item_id` as waiting for user review on local `draft_id`.
    async fn mark_awaiting_review(
        &self,
        item_id: &str,
        worker_id: &str,
        draft_id: String,
        summary: String,
    ) -> Result<(), String>;

    /// Return `item_id` to `pending` after a transient failure (incrementing attempts).
    async fn mark_retry(&self, item_id: &str, reason: String) -> Result<(), String>;

    /// Mark `item_id` as permanently failed.
    async fn mark_failed(&self, item_id: &str, reason: String) -> Result<(), String>;
}

/// Tuning knobs for [`SceneQueueWorker`].
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// Identifier stamped into claimed entries (e.g. device or node name).
    pub worker_id: String,
    /// Maximum number of distinct scenes processed concurrently.
    pub max_concurrent_scenes: usize,
    /// Maximum retry attempts before marking an item permanently failed.
    pub max_attempts: u16,
    /// Base backoff delay after a transient failure (doubles per attempt, capped).
    pub base_backoff: Duration,
    /// Maximum backoff delay for a failing item.
    pub max_backoff: Duration,
    /// Polling interval when idle and no wakeup notification arrives.
    pub poll_interval: Duration,
    /// Base agent configuration (timeouts, turn/tool budgets, temperature).
    pub agent_config: AgentConfig,
    /// Optional extra host instructions appended to every profile prompt.
    pub extra_instructions: Option<String>,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            worker_id: "local-worker".to_owned(),
            max_concurrent_scenes: 2,
            max_attempts: 4,
            base_backoff: Duration::from_secs(5),
            max_backoff: Duration::from_secs(300),
            poll_interval: Duration::from_secs(2),
            agent_config: AgentConfig::default(),
            extra_instructions: None,
        }
    }
}

/// Background worker that drains per-scene terminal queues through [`Agent`].
pub struct SceneQueueWorker {
    model: Arc<dyn ChatModel>,
    host: Arc<dyn ToolHost>,
    store: Arc<dyn QueueStore>,
    config: WorkerConfig,
    wakeup: Arc<Notify>,
    in_flight_scenes: Arc<Mutex<HashSet<String>>>,
    backoff_until: Arc<Mutex<BTreeMap<String, Instant>>>,
    events: Option<mpsc::Sender<WorkerEvent>>,
}

impl SceneQueueWorker {
    /// Create a worker wired to `model`, `host`, and `store`.
    #[must_use]
    pub fn new(
        model: Arc<dyn ChatModel>,
        host: Arc<dyn ToolHost>,
        store: Arc<dyn QueueStore>,
        config: WorkerConfig,
    ) -> Self {
        Self {
            model,
            host,
            store,
            config,
            wakeup: Arc::new(Notify::new()),
            in_flight_scenes: Arc::new(Mutex::new(HashSet::new())),
            backoff_until: Arc::new(Mutex::new(BTreeMap::new())),
            events: None,
        }
    }

    /// Attach a channel to receive [`WorkerEvent`] progress updates.
    #[must_use]
    pub fn with_events(mut self, events: mpsc::Sender<WorkerEvent>) -> Self {
        self.events = Some(events);
        self
    }

    /// Return a handle that callers can notify whenever a new entry is queued
    /// or network connectivity returns.
    #[must_use]
    pub fn wakeup_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.wakeup)
    }

    /// Run one deterministic pass over currently pending scenes, awaiting all
    /// spawned scene jobs in this pass.
    ///
    /// Returns the number of items processed in this pass. At most one item per
    /// scene is dispatched per pass so same-scene items always execute serially.
    ///
    /// # Errors
    ///
    /// Returns an error if [`QueueStore::fetch_pending`] fails.
    pub async fn tick(&self) -> Result<usize, String> {
        let pending = self.store.fetch_pending().await?;
        if pending.is_empty() {
            return Ok(0);
        }

        // Pick the head pending item per distinct scene that is neither
        // in-flight nor currently backed off.
        let now = Instant::now();
        let mut selected = Vec::new();
        let mut seen_scenes = HashSet::new();
        {
            let in_flight = self
                .in_flight_scenes
                .lock()
                .expect("in_flight lock poisoned");
            let backoff = self.backoff_until.lock().expect("backoff lock poisoned");
            for item in pending {
                if !seen_scenes.insert(item.scene_id.clone()) {
                    continue;
                }
                if in_flight.contains(&item.scene_id) {
                    continue;
                }
                if backoff.get(&item.id).is_some_and(|until| *until > now) {
                    continue;
                }
                selected.push(item);
            }
        }

        if selected.is_empty() {
            return Ok(0);
        }

        let semaphore = Arc::new(Semaphore::new(self.config.max_concurrent_scenes.max(1)));
        let mut handles = Vec::with_capacity(selected.len());
        for item in selected {
            let permit = semaphore
                .clone()
                .acquire_owned()
                .await
                .expect("worker semaphore closed unexpectedly");
            {
                self.in_flight_scenes
                    .lock()
                    .expect("in_flight lock poisoned")
                    .insert(item.scene_id.clone());
            }
            let ctx = JobContext {
                model: Arc::clone(&self.model),
                host: Arc::clone(&self.host),
                store: Arc::clone(&self.store),
                config: self.config.clone(),
                in_flight_scenes: Arc::clone(&self.in_flight_scenes),
                backoff_until: Arc::clone(&self.backoff_until),
                events: self.events.clone(),
            };
            handles.push(tokio::spawn(async move {
                let _permit = permit;
                ctx.process_item(item).await
            }));
        }

        let mut processed = 0usize;
        for handle in handles {
            if matches!(handle.await, Ok(true)) {
                processed += 1;
            }
        }
        Ok(processed)
    }

    /// Continuously drain pending items until `shutdown` flips to `true`.
    pub async fn run(&self, mut shutdown: watch::Receiver<bool>) {
        loop {
            if *shutdown.borrow() {
                return;
            }
            let _ = self.tick().await;
            tokio::select! {
                _ = self.wakeup.notified() => {}
                _ = tokio::time::sleep(self.config.poll_interval) => {}
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
            }
        }
    }
}

struct JobContext {
    model: Arc<dyn ChatModel>,
    host: Arc<dyn ToolHost>,
    store: Arc<dyn QueueStore>,
    config: WorkerConfig,
    in_flight_scenes: Arc<Mutex<HashSet<String>>>,
    backoff_until: Arc<Mutex<BTreeMap<String, Instant>>>,
    events: Option<mpsc::Sender<WorkerEvent>>,
}

impl JobContext {
    async fn process_item(self, item: QueueItem) -> bool {
        let scene_id = item.scene_id.clone();
        let result = self.process_item_inner(&item).await;
        self.in_flight_scenes
            .lock()
            .expect("in_flight lock poisoned")
            .remove(&scene_id);
        result
    }

    async fn process_item_inner(&self, item: &QueueItem) -> bool {
        let claimed = match self.store.claim(&item.id, &self.config.worker_id).await {
            Ok(true) => true,
            Ok(false) | Err(_) => false,
        };
        if !claimed {
            return false;
        }

        let profile = item.intent_hint.profile();
        self.emit(WorkerEvent::Started {
            item_id: item.id.clone(),
            scene_id: item.scene_id.clone(),
            profile,
        })
        .await;

        let catalog_summary = if profile == HarnessProfile::Ingest {
            self.host
                .describe_in(item.active_draft.as_deref())
                .await
                .ok()
                .map(|val| summarize_describe(&val))
        } else {
            None
        };

        let scene_ctx = SceneContext {
            scene_id: item.scene_id.clone(),
            scene_title: item.scene_title.clone(),
            recent_items: item.recent_items.clone(),
            catalog_summary,
            active_draft: item.active_draft.clone(),
        };

        let policy = profile.default_policy(item.active_draft.clone());
        let guarded = Arc::new(PolicyToolHost::new(Arc::clone(&self.host), policy));
        let mut agent_config = self.config.agent_config.clone();
        agent_config.system_prompt =
            profile.system_prompt(&scene_ctx, self.config.extra_instructions.as_deref());
        let agent = Agent::new(Arc::clone(&self.model), guarded.clone(), agent_config)
            .with_tools(guarded.tools());

        let (agent_tx, forwarder) = self.spawn_event_forwarder(&item.id, &item.scene_id);
        let run = agent.run_with_events(item.text.clone(), agent_tx).await;
        if let Some(handle) = forwarder {
            let _ = handle.await;
        }

        let obs = guarded.observation();
        let outcome = match run.error {
            Some(err) => self.handle_error(item, &err).await,
            None => self.handle_success(item, &run.outcome.text, obs).await,
        };

        self.emit(WorkerEvent::Finished {
            item_id: item.id.clone(),
            scene_id: item.scene_id.clone(),
            outcome,
        })
        .await;
        true
    }

    async fn handle_success(
        &self,
        item: &QueueItem,
        reply_text: &str,
        obs: crate::policy::PolicyObservation,
    ) -> ItemOutcome {
        self.backoff_until
            .lock()
            .expect("backoff lock poisoned")
            .remove(&item.id);
        let summary = compact_summary(reply_text, obs.review_reason.as_deref());

        if obs.applied {
            let _ = self
                .store
                .mark_applied(&item.id, obs.created_entities.clone(), summary.clone())
                .await;
            return ItemOutcome::Applied {
                outputs: obs.created_entities,
                summary,
            };
        }

        let needs_review = obs.held_for_review || obs.has_writes();
        if needs_review {
            if let Some(draft_id) = obs.draft_id {
                let _ = self
                    .store
                    .mark_awaiting_review(
                        &item.id,
                        &self.config.worker_id,
                        draft_id.clone(),
                        summary.clone(),
                    )
                    .await;
                return ItemOutcome::AwaitingReview { draft_id, summary };
            }
        }

        // Pure query / no-op reply still finishes cleanly without leaving a dangling queue item.
        let _ = self
            .store
            .mark_applied(&item.id, Vec::new(), summary.clone())
            .await;
        ItemOutcome::Applied {
            outputs: Vec::new(),
            summary,
        }
    }

    async fn handle_error(&self, item: &QueueItem, err: &AiError) -> ItemOutcome {
        let reason = err.to_string();
        let next_attempt = item.attempts.saturating_add(1);
        let retryable = matches!(err, AiError::Model(_));
        if retryable && next_attempt < self.config.max_attempts {
            let delay = backoff_delay(
                self.config.base_backoff,
                self.config.max_backoff,
                next_attempt,
            );
            self.backoff_until
                .lock()
                .expect("backoff lock poisoned")
                .insert(item.id.clone(), Instant::now() + delay);
            let _ = self.store.mark_retry(&item.id, reason.clone()).await;
            return ItemOutcome::Retrying { reason };
        }
        self.backoff_until
            .lock()
            .expect("backoff lock poisoned")
            .remove(&item.id);
        let _ = self.store.mark_failed(&item.id, reason.clone()).await;
        ItemOutcome::Failed { reason }
    }

    fn spawn_event_forwarder(
        &self,
        item_id: &str,
        scene_id: &str,
    ) -> (
        Option<mpsc::Sender<AgentEvent>>,
        Option<tokio::task::JoinHandle<()>>,
    ) {
        let Some(outer) = self.events.clone() else {
            return (None, None);
        };
        let (tx, mut rx) = mpsc::channel(32);
        let item_id = item_id.to_owned();
        let scene_id = scene_id.to_owned();
        let handle = tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                let _ = outer
                    .send(WorkerEvent::Agent {
                        item_id: item_id.clone(),
                        scene_id: scene_id.clone(),
                        event,
                    })
                    .await;
            }
        });
        (Some(tx), Some(handle))
    }

    async fn emit(&self, event: WorkerEvent) {
        if let Some(tx) = &self.events {
            let _ = tx.send(event).await;
        }
    }
}

fn backoff_delay(base: Duration, cap: Duration, attempt: u16) -> Duration {
    let shift = u32::from(attempt.saturating_sub(1)).min(16);
    let factor = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(cap)
}

fn compact_summary(reply: &str, fallback: Option<&str>) -> String {
    let trimmed = reply.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    fallback.unwrap_or("completed").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::{json, Value};
    use synap_surface::DraftCommand;
    use synap_tools::{CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError};

    use crate::model::{ModelError, ModelReply, ModelRequest, ModelToolCall, Usage};

    #[derive(Default)]
    struct MemoryQueueStore {
        items: Mutex<Vec<QueueItem>>,
        applied: Mutex<Vec<(String, Vec<String>, String)>>,
        reviews: Mutex<Vec<(String, String, String)>>,
        retries: Mutex<Vec<(String, String)>>,
        failed: Mutex<Vec<(String, String)>>,
    }

    impl MemoryQueueStore {
        fn with_items(items: Vec<QueueItem>) -> Self {
            Self {
                items: Mutex::new(items),
                ..Self::default()
            }
        }
    }

    #[async_trait]
    impl QueueStore for MemoryQueueStore {
        async fn fetch_pending(&self) -> Result<Vec<QueueItem>, String> {
            Ok(self.items.lock().expect("lock poisoned").clone())
        }

        async fn claim(&self, _item_id: &str, _worker_id: &str) -> Result<bool, String> {
            Ok(true)
        }

        async fn mark_applied(
            &self,
            item_id: &str,
            outputs: Vec<String>,
            summary: String,
        ) -> Result<(), String> {
            self.items
                .lock()
                .expect("lock poisoned")
                .retain(|i| i.id != item_id);
            self.applied.lock().expect("lock poisoned").push((
                item_id.to_owned(),
                outputs,
                summary,
            ));
            Ok(())
        }

        async fn mark_awaiting_review(
            &self,
            item_id: &str,
            _worker_id: &str,
            draft_id: String,
            summary: String,
        ) -> Result<(), String> {
            self.items
                .lock()
                .expect("lock poisoned")
                .retain(|i| i.id != item_id);
            self.reviews.lock().expect("lock poisoned").push((
                item_id.to_owned(),
                draft_id,
                summary,
            ));
            Ok(())
        }

        async fn mark_retry(&self, item_id: &str, reason: String) -> Result<(), String> {
            if let Some(item) = self
                .items
                .lock()
                .expect("lock poisoned")
                .iter_mut()
                .find(|i| i.id == item_id)
            {
                item.attempts += 1;
            }
            self.retries
                .lock()
                .expect("lock poisoned")
                .push((item_id.to_owned(), reason));
            Ok(())
        }

        async fn mark_failed(&self, item_id: &str, reason: String) -> Result<(), String> {
            self.items
                .lock()
                .expect("lock poisoned")
                .retain(|i| i.id != item_id);
            self.failed
                .lock()
                .expect("lock poisoned")
                .push((item_id.to_owned(), reason));
            Ok(())
        }
    }

    struct StubHost {
        changeset: Value,
    }

    #[async_trait]
    impl ToolHost for StubHost {
        async fn status(&self) -> Result<Value, ToolError> {
            Ok(json!({ "ok": true }))
        }
        async fn describe(&self) -> Result<Value, ToolError> {
            Ok(json!({
                "schemas": [{
                    "id": "mem/note@1",
                    "entities": 1,
                    "construct": { "args": { "title": "text", "text": "text" } },
                    "traits": ["std/Titled@1"]
                }],
                "traits": [],
                "projections": []
            }))
        }
        async fn query(&self, _: QueryArgs) -> Result<Value, ToolError> {
            Ok(json!([]))
        }
        async fn get(&self, _: GetArgs) -> Result<Value, ToolError> {
            Ok(json!({}))
        }
        async fn construct(&self, _: ConstructArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": "created-1" }))
        }
        async fn call(&self, args: CallArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": args.entity }))
        }
        async fn plugin(&self, _: PluginArgs) -> Result<Value, ToolError> {
            Ok(json!({ "ok": true }))
        }
        async fn draft(&self, command: DraftCommand) -> Result<Value, ToolError> {
            match command {
                DraftCommand::Open => Ok(json!({ "id": "d-auto" })),
                DraftCommand::Changeset { .. } => Ok(self.changeset.clone()),
                DraftCommand::Apply { .. } | DraftCommand::ApplyIfCurrent { .. } => Ok(json!({ "applied": true })),
                _ => Ok(json!({ "ok": true })),
            }
        }
    }

    struct ScriptedModel {
        replies: Mutex<VecDeque<Result<ModelReply, ModelError>>>,
        active: AtomicUsize,
        max_active: AtomicUsize,
        delay: Duration,
    }

    impl ScriptedModel {
        fn new(replies: Vec<Result<ModelReply, ModelError>>) -> Self {
            Self {
                replies: Mutex::new(VecDeque::from(replies)),
                active: AtomicUsize::new(0),
                max_active: AtomicUsize::new(0),
                delay: Duration::ZERO,
            }
        }
    }

    #[async_trait]
    impl ChatModel for ScriptedModel {
        async fn complete(&self, _: ModelRequest) -> Result<ModelReply, ModelError> {
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(now, Ordering::SeqCst);
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            let out = self
                .replies
                .lock()
                .expect("lock poisoned")
                .pop_front()
                .expect("scripted reply");
            self.active.fetch_sub(1, Ordering::SeqCst);
            out
        }

        fn name(&self) -> &str {
            "scripted"
        }
    }

    fn item(id: &str, scene: &str, text: &str, hint: IntentHint) -> QueueItem {
        QueueItem {
            id: id.to_owned(),
            scene_id: scene.to_owned(),
            scene_title: None,
            text: text.to_owned(),
            intent_hint: hint,
            active_draft: None,
            recent_items: Vec::new(),
            attempts: 0,
        }
    }

    #[tokio::test]
    async fn low_risk_ingest_auto_applies_and_records_outputs() {
        let model = Arc::new(ScriptedModel::new(vec![
            Ok(ModelReply {
                text: None,
                tool_calls: vec![
                    ModelToolCall {
                        id: "1".to_owned(),
                        name: "draft".to_owned(),
                        arguments: json!({ "action": "open" }),
                    },
                    ModelToolCall {
                        id: "2".to_owned(),
                        name: "construct".to_owned(),
                        arguments: json!({
                            "schema": "mem/note@1",
                            "args": { "title": "Lunch", "text": "35" },
                            "draft": "d-auto"
                        }),
                    },
                    ModelToolCall {
                        id: "3".to_owned(),
                        name: "draft".to_owned(),
                        arguments: json!({ "action": "apply", "id": "d-auto" }),
                    },
                ],
                usage: Usage::default(),
            }),
            Ok(ModelReply {
                text: Some("Saved lunch note.".to_owned()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            }),
        ]));
        let host = Arc::new(StubHost {
            changeset: json!({
                "definitions": [],
                "root":"inspected-root",
                "entities": { "created": 1, "changed": 0, "deleted": 0 }
            }),
        });
        let store = Arc::new(MemoryQueueStore::with_items(vec![item(
            "q1",
            "scene-a",
            "lunch 35",
            IntentHint::Ingest,
        )]));

        let worker = SceneQueueWorker::new(model, host, store.clone(), WorkerConfig::default());
        assert_eq!(worker.tick().await.expect("tick"), 1);

        let applied = store.applied.lock().expect("lock poisoned");
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].0, "q1");
        assert_eq!(applied[0].1, vec!["created-1"]);
        assert_eq!(applied[0].2, "Saved lunch note.");
    }

    #[tokio::test]
    async fn ingest_delete_batch_awaits_human_review_even_for_zero_net_change() {
        let commands = [
            json!({"action":"open"}),
            json!({"action":"batch","id":"d-auto","ops":[{"op":"delete","entity":"created-1"}]}),
            json!({"action":"apply","id":"d-auto"}),
        ];
        let model = Arc::new(ScriptedModel::new(vec![
            Ok(ModelReply {
                tool_calls: commands
                    .into_iter()
                    .enumerate()
                    .map(|(i, arguments)| ModelToolCall {
                        id: i.to_string(),
                        name: "draft".into(),
                        arguments,
                    })
                    .collect(),
                ..Default::default()
            }),
            Ok(ModelReply {
                text: Some("Staged deletion.".into()),
                ..Default::default()
            }),
        ]));
        let host = Arc::new(StubHost {
            changeset: json!({
                "steps":[{"tool":"batch","ok":true,"contains_delete":true}],
                "entities":{"created":0,"changed":0,"deleted":0}
            }),
        });
        let store = Arc::new(MemoryQueueStore::with_items(vec![item(
            "q-delete",
            "scene-a",
            "remove note",
            IntentHint::Ingest,
        )]));
        let worker = SceneQueueWorker::new(model, host, store.clone(), WorkerConfig::default());
        assert_eq!(worker.tick().await.unwrap(), 1);
        let reviews = store.reviews.lock().unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].1, "d-auto");
        assert!(store.applied.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn create_mode_stages_draft_for_human_review() {
        let model = Arc::new(ScriptedModel::new(vec![
            Ok(ModelReply {
                text: None,
                tool_calls: vec![
                    ModelToolCall {
                        id: "1".to_owned(),
                        name: "draft".to_owned(),
                        arguments: json!({ "action": "open" }),
                    },
                    ModelToolCall {
                        id: "2".to_owned(),
                        name: "plugin".to_owned(),
                        arguments: json!({
                            "source": "plugin \"fit\" { api = 1 }",
                            "install": true,
                            "draft": "d-auto"
                        }),
                    },
                ],
                usage: Usage::default(),
            }),
            Ok(ModelReply {
                text: Some("Fitness tool staged for preview.".to_owned()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            }),
        ]));
        let host = Arc::new(StubHost {
            changeset: json!({}),
        });
        let store = Arc::new(MemoryQueueStore::with_items(vec![item(
            "q2",
            "scene-gym",
            "track bench press",
            IntentHint::Create,
        )]));

        let worker = SceneQueueWorker::new(model, host, store.clone(), WorkerConfig::default());
        assert_eq!(worker.tick().await.expect("tick"), 1);

        let reviews = store.reviews.lock().expect("lock poisoned");
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].0, "q2");
        assert_eq!(reviews[0].1, "d-auto");
        assert!(store.applied.lock().expect("lock poisoned").is_empty());
    }

    #[tokio::test]
    async fn serializes_same_scene_and_runs_distinct_scenes_concurrently() {
        let mut model = ScriptedModel::new(vec![
            Ok(ModelReply {
                text: Some("done 1".to_owned()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            }),
            Ok(ModelReply {
                text: Some("done 2".to_owned()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            }),
            Ok(ModelReply {
                text: Some("done 3".to_owned()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            }),
        ]);
        model.delay = Duration::from_millis(30);
        let model = Arc::new(model);
        let host = Arc::new(StubHost {
            changeset: json!({}),
        });
        let store = Arc::new(MemoryQueueStore::with_items(vec![
            item("q1", "scene-1", "first in scene-1", IntentHint::Auto),
            item("q2", "scene-1", "second in scene-1", IntentHint::Auto),
            item("q3", "scene-2", "first in scene-2", IntentHint::Auto),
        ]));

        let worker = SceneQueueWorker::new(
            model.clone(),
            host,
            store.clone(),
            WorkerConfig {
                max_concurrent_scenes: 2,
                ..WorkerConfig::default()
            },
        );
        // Pass 1 picks head of scene-1 (q1) and head of scene-2 (q3) concurrently,
        // holding q2 until pass 2.
        assert_eq!(worker.tick().await.expect("pass 1"), 2);
        assert_eq!(model.max_active.load(Ordering::SeqCst), 2);
        assert_eq!(store.items.lock().expect("lock poisoned").len(), 1);
        assert_eq!(store.items.lock().expect("lock poisoned")[0].id, "q2");

        // Pass 2 drains q2.
        assert_eq!(worker.tick().await.expect("pass 2"), 1);
        assert!(store.items.lock().expect("lock poisoned").is_empty());
    }

    #[tokio::test]
    async fn retries_transient_model_errors_until_max_attempts() {
        let model = Arc::new(ScriptedModel::new(vec![
            Err(ModelError::new("503 service unavailable")),
            Err(ModelError::new("503 service unavailable")),
        ]));
        let host = Arc::new(StubHost {
            changeset: json!({}),
        });
        let store = Arc::new(MemoryQueueStore::with_items(vec![item(
            "q-offline",
            "scene-1",
            "offline note",
            IntentHint::Ingest,
        )]));

        let worker = SceneQueueWorker::new(
            model,
            host,
            store.clone(),
            WorkerConfig {
                max_attempts: 2,
                base_backoff: Duration::ZERO,
                max_backoff: Duration::ZERO,
                ..WorkerConfig::default()
            },
        );

        assert_eq!(worker.tick().await.expect("attempt 1"), 1);
        assert_eq!(store.retries.lock().expect("lock poisoned").len(), 1);
        assert!(store.failed.lock().expect("lock poisoned").is_empty());

        assert_eq!(worker.tick().await.expect("attempt 2"), 1);
        assert_eq!(store.failed.lock().expect("lock poisoned").len(), 1);
    }
}
