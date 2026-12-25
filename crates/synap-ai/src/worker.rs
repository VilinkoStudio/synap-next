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
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinSet;

use crate::agent::{Agent, AgentConfig, AgentEvent};
use crate::error::AiError;
use crate::harness::{summarize_describe, HarnessProfile, SceneContext};
use crate::model::{ChatMessage, ChatModel, ModelRequest};
use crate::policy::PolicyToolHost;

/// Classify free text without tools or any access to the vault.
pub async fn classify_input(
    model: &dyn ChatModel,
    text: &str,
    timeout: Duration,
) -> Result<HarnessProfile, AiError> {
    let request = ModelRequest {
        messages: vec![
            ChatMessage::system("Classify the latest input using its scene, recent items and available schemas. Return exactly one word: answer (questions, greetings or conversation), create (build a reusable tool, or track structured data that needs a new schema), migrate (bulk changes or schema migration), ingest (capture verbatim raw material with std/record@1 or correct an existing record)."),
            ChatMessage::user(text),
        ],
        tools: vec![],
        temperature: None,
    };
    let routed = tokio::time::timeout(timeout, model.complete(request)).await;
    let reply = routed
        .map_err(|_| AiError::Model("classification timed out".into()))?
        .map_err(|e| AiError::Model(e.to_string()))?;
    match reply
        .text
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "answer" => Ok(HarnessProfile::Answer),
        "create" => Ok(HarnessProfile::Create),
        "migrate" => Ok(HarnessProfile::Migrate),
        "ingest" => Ok(HarnessProfile::Ingest),
        _ => Err(AiError::Model(
            "classification returned an unknown intent".into(),
        )),
    }
}

/// Optional routing hint attached to a queued terminal entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentHint {
    /// Route with scene context after claiming the entry.
    #[default]
    Auto,
    /// An explicit follow-up question.
    Answer,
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
    pub fn profile(self) -> Option<HarnessProfile> {
        match self {
            Self::Auto => None,
            Self::Answer => Some(HarnessProfile::Answer),
            Self::Ingest => Some(HarnessProfile::Ingest),
            Self::Create => Some(HarnessProfile::Create),
            Self::Migrate => Some(HarnessProfile::Migrate),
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
    /// A read-only or explanatory response.
    Answered { summary: String },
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
    /// The claimed auto input is awaiting classification.
    Routing { item_id: String },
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

    /// Record routing before model or tool execution.
    async fn routed(&self, _item_id: &str, _profile: HarnessProfile) -> Result<(), String> {
        Ok(())
    }

    /// Complete an input that produced a reply without applying changes.
    async fn mark_answered(
        &self,
        item_id: &str,
        summary: String,
        sources: BTreeMap<String, String>,
    ) -> Result<(), String>;

    /// Mark `item_id` as applied to `main` with its resulting entity refs.
    async fn mark_applied(
        &self,
        item_id: &str,
        outputs: Vec<String>,
        summary: String,
        changes: Option<serde_json::Value>,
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
    /// Delay before trying again after the store failed to read the queue or claim an item.
    pub store_retry: Duration,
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
            store_retry: Duration::from_secs(2),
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

    /// Return a handle that callers must notify whenever they make an entry pending.
    /// The worker does not poll: an entry nobody announced waits for the next wakeup.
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
        let mut jobs = JoinSet::new();
        let mut processed = 0;
        for item in self.pending_heads().await?.0 {
            if jobs.len() == self.config.max_concurrent_scenes.max(1) {
                processed += usize::from(matches!(jobs.join_next().await, Some(Ok(true))));
            }
            self.spawn(&mut jobs, item);
        }
        while let Some(result) = jobs.join_next().await {
            processed += usize::from(matches!(result, Ok(true)));
        }
        Ok(processed)
    }

    /// Items that may start now, and when the next one waiting out a backoff may.
    async fn pending_heads(&self) -> Result<(Vec<QueueItem>, Option<Instant>), String> {
        let pending = self.store.fetch_pending().await?;
        let in_flight = self
            .in_flight_scenes
            .lock()
            .expect("in_flight lock poisoned");
        let backoff = self.backoff_until.lock().expect("backoff lock poisoned");
        let now = Instant::now();
        let mut seen = HashSet::new();
        let mut ready = Vec::new();
        let mut next = None;
        for item in pending {
            if !seen.insert(item.scene_id.clone()) || in_flight.contains(&item.scene_id) {
                continue;
            }
            match backoff.get(&item.id) {
                Some(until) if *until > now => {
                    next = Some(next.map_or(*until, |due: Instant| due.min(*until)));
                }
                _ => ready.push(item),
            }
        }
        Ok((ready, next))
    }

    fn spawn(&self, jobs: &mut JoinSet<bool>, item: QueueItem) {
        if !self
            .in_flight_scenes
            .lock()
            .expect("in_flight lock poisoned")
            .insert(item.scene_id.clone())
        {
            return;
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
        jobs.spawn(ctx.process_item(item));
    }

    /// Refill free scene slots on enqueue or completion, including while another
    /// scene is waiting for its model. Finish already claimed work on shutdown.
    /// With nothing queued it sleeps until notified; a retry wakes it when due.
    pub async fn run(&self, mut shutdown: watch::Receiver<bool>) {
        let limit = self.config.max_concurrent_scenes.max(1);
        let mut jobs = JoinSet::new();
        while !*shutdown.borrow() {
            let mut due = None;
            if jobs.len() < limit {
                match self.pending_heads().await {
                    Ok((ready, next)) => {
                        due = next;
                        for item in ready.into_iter().take(limit - jobs.len()) {
                            self.spawn(&mut jobs, item);
                        }
                    }
                    Err(_) => due = Some(Instant::now() + self.config.store_retry),
                }
            }
            tokio::select! {
                _ = jobs.join_next(), if !jobs.is_empty() => {}
                _ = self.wakeup.notified() => {}
                _ = until(due) => {}
                changed = shutdown.changed() => {
                    if changed.is_err() { break; }
                }
            }
        }
        while jobs.join_next().await.is_some() {}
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
        match self.store.claim(&item.id, &self.config.worker_id).await {
            Ok(true) => {}
            Ok(false) => return false,
            Err(_) => {
                // Still pending. Without a delay the loop would claim it again at once.
                self.backoff_until
                    .lock()
                    .expect("backoff lock poisoned")
                    .insert(item.id.clone(), Instant::now() + self.config.store_retry);
                return false;
            }
        }

        let hint = item.intent_hint.profile();
        if hint.is_none() {
            self.emit(WorkerEvent::Routing {
                item_id: item.id.clone(),
            })
            .await;
        }
        let catalog = if hint.is_none() || hint == Some(HarnessProfile::Ingest) {
            self.host
                .describe_in(item.active_draft.as_deref())
                .await
                .ok()
        } else {
            None
        };
        let profile = if let Some(profile) = hint {
            profile
        } else {
            let schemas: Vec<_> = catalog
                .as_ref()
                .and_then(|c| c["schemas"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|s| s["id"].as_str())
                .collect();
            let context = serde_json::json!({
                "scene_id": item.scene_id,
                "scene_title": item.scene_title,
                "recent_items": item.recent_items,
                "available_schemas": schemas,
                "input": item.text,
            });
            match classify_input(
                self.model.as_ref(),
                &context.to_string(),
                self.config.agent_config.model_timeout,
            )
            .await
            {
                Ok(profile) => profile,
                Err(error) => {
                    let outcome = self.handle_error(item, &error).await;
                    self.emit(WorkerEvent::Finished {
                        item_id: item.id.clone(),
                        scene_id: item.scene_id.clone(),
                        outcome,
                    })
                    .await;
                    return true;
                }
            }
        };
        if let Err(reason) = self.store.routed(&item.id, profile).await {
            let outcome = self.handle_error(item, &AiError::Stopped(reason)).await;
            self.emit(WorkerEvent::Finished {
                item_id: item.id.clone(),
                scene_id: item.scene_id.clone(),
                outcome,
            })
            .await;
            return true;
        }
        self.emit(WorkerEvent::Started {
            item_id: item.id.clone(),
            scene_id: item.scene_id.clone(),
            profile,
        })
        .await;

        let catalog_summary = if profile == HarnessProfile::Ingest {
            catalog.as_ref().map(summarize_describe)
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
        // The policy already publishes a read-only catalog for Answer; no
        // harness re-filters the list, so a direct dispatch cannot outrun it.
        let tools = guarded.tools();
        let agent =
            Agent::new(Arc::clone(&self.model), guarded.clone(), agent_config).with_tools(tools);

        let (agent_tx, forwarder) = self.spawn_event_forwarder(&item.id, &item.scene_id);
        let run = agent.run_with_events(item.text.clone(), agent_tx).await;
        if let Some(handle) = forwarder {
            let _ = handle.await;
        }

        let obs = guarded.observation();
        let outcome = match run.error {
            Some(err) if obs.applied || obs.has_writes() || item.active_draft.is_some() => {
                // The model can disconnect after the tool has already committed.
                // Preserve that result (or its live draft) before allowing another attempt.
                let mut observed = obs;
                observed.held_for_review |= item.active_draft.is_some();
                let note = if observed.applied {
                    format!("改动已写入，回复中断：{err}")
                } else {
                    format!("草稿已保留，整理中断：{err}")
                };
                self.handle_success(item, &note, observed).await
            }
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
            if let Err(reason) = self
                .store
                .mark_applied(
                    &item.id,
                    obs.created_entities.clone(),
                    summary.clone(),
                    obs.changes,
                )
                .await
            {
                return ItemOutcome::Failed { reason };
            }
            return ItemOutcome::Applied {
                outputs: obs.created_entities,
                summary,
            };
        }

        let needs_review = obs.held_for_review || obs.has_writes();
        if needs_review {
            if let Some(draft_id) = obs.draft_id {
                if let Err(reason) = self
                    .store
                    .mark_awaiting_review(
                        &item.id,
                        &self.config.worker_id,
                        draft_id.clone(),
                        summary.clone(),
                    )
                    .await
                {
                    return ItemOutcome::Failed { reason };
                }
                return ItemOutcome::AwaitingReview { draft_id, summary };
            }
        }

        match self
            .store
            .mark_answered(&item.id, summary.clone(), obs.sources)
            .await
        {
            Ok(()) => ItemOutcome::Answered { summary },
            Err(reason) => ItemOutcome::Failed { reason },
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
            match self.store.mark_retry(&item.id, reason.clone()).await {
                Ok(()) => return ItemOutcome::Retrying { reason },
                Err(error) => {
                    self.backoff_until
                        .lock()
                        .expect("backoff lock poisoned")
                        .remove(&item.id);
                    return ItemOutcome::Failed {
                        reason: format!("{reason} (saving retry: {error})"),
                    };
                }
            }
        }
        self.backoff_until
            .lock()
            .expect("backoff lock poisoned")
            .remove(&item.id);
        if let Err(error) = self.store.mark_failed(&item.id, reason.clone()).await {
            return ItemOutcome::Failed {
                reason: format!("{reason} (saving failure: {error})"),
            };
        }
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

/// Sleep until `due`, or forever when there is nothing to wait for.
async fn until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due.into()).await,
        None => std::future::pending().await,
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
    use synap_tools::{
        AttachArgs, CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError,
    };

    use crate::model::{ModelError, ModelReply, ModelRequest, ModelToolCall, Usage};

    #[derive(Default)]
    struct MemoryQueueStore {
        items: Mutex<Vec<QueueItem>>,
        applied: Mutex<Vec<(String, Vec<String>, String)>>,
        reviews: Mutex<Vec<(String, String, String)>>,
        retries: Mutex<Vec<(String, String)>>,
        failed: Mutex<Vec<(String, String)>>,
        fetches: AtomicUsize,
        claims: AtomicUsize,
        /// How many of the next fetches / claims report a storage failure.
        broken_fetches: AtomicUsize,
        broken_claims: AtomicUsize,
    }

    fn take_one(left: &AtomicUsize) -> bool {
        left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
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
            self.fetches.fetch_add(1, Ordering::SeqCst);
            if take_one(&self.broken_fetches) {
                return Err("storage is busy".into());
            }
            Ok(self.items.lock().expect("lock poisoned").clone())
        }

        async fn claim(&self, _item_id: &str, _worker_id: &str) -> Result<bool, String> {
            self.claims.fetch_add(1, Ordering::SeqCst);
            if take_one(&self.broken_claims) {
                return Err("disk full".into());
            }
            Ok(true)
        }

        async fn mark_answered(
            &self,
            id: &str,
            summary: String,
            _sources: BTreeMap<String, String>,
        ) -> Result<(), String> {
            self.mark_applied(id, Vec::new(), summary, None).await
        }

        async fn mark_applied(
            &self,
            item_id: &str,
            outputs: Vec<String>,
            summary: String,
            _changes: Option<serde_json::Value>,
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
        async fn attach(&self, _: AttachArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": "attached-1" }))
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
                DraftCommand::ApplyIfCurrent { .. } => Ok(json!({ "applied": true })),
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
                        arguments: json!({
                            "action": "apply",
                            "id": "d-auto",
                            // The model reviewed the changeset and applies its root.
                            "expected_root": "inspected-root"
                        }),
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
                text: Some("create".into()),
                ..Default::default()
            }),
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
            "build a bench press tracker",
            IntentHint::Auto,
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
            item("q1", "scene-1", "first in scene-1", IntentHint::Ingest),
            item("q2", "scene-1", "second in scene-1", IntentHint::Ingest),
            item("q3", "scene-2", "first in scene-2", IntentHint::Ingest),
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
    async fn new_scene_can_route_while_another_classifier_is_stalled() {
        #[derive(Default)]
        struct GatedModel {
            entered: Notify,
            release: Notify,
        }

        #[async_trait]
        impl ChatModel for GatedModel {
            async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelError> {
                let reply = if request.tools.is_empty() {
                    if let Some(ChatMessage::User { content }) = request.messages.last() {
                        if content.contains("slow scene") {
                            self.entered.notify_one();
                            self.release.notified().await;
                        }
                    }
                    "answer"
                } else {
                    "answered"
                };
                Ok(ModelReply {
                    text: Some(reply.into()),
                    ..Default::default()
                })
            }
            fn name(&self) -> &str {
                "gated"
            }
        }
        let model = Arc::new(GatedModel::default());
        let store = Arc::new(MemoryQueueStore::with_items(vec![item(
            "s",
            "slow scene",
            "first",
            IntentHint::Auto,
        )]));
        let worker = SceneQueueWorker::new(
            model.clone(),
            Arc::new(StubHost {
                changeset: json!({}),
            }),
            store.clone(),
            WorkerConfig::default(),
        );
        let wake = worker.wakeup_handle();
        let (stop, rx) = watch::channel(false);
        let task = tokio::spawn(async move { worker.run(rx).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            model.entered.notified().await;
            store
                .items
                .lock()
                .unwrap()
                .push(item("f", "fast scene", "second", IntentHint::Auto));
            wake.notify_one();
            loop {
                if store
                    .applied
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(id, _, _)| id == "f")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("new scene waited for the stalled classifier");
        stop.send(true).unwrap();
        model.release.notify_one();
        task.await.unwrap();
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

    /// Run the worker loop over `store` while `check` waits for what it expects.
    async fn while_running<T>(
        store: &Arc<MemoryQueueStore>,
        replies: Vec<Result<ModelReply, ModelError>>,
        config: WorkerConfig,
        check: impl std::future::Future<Output = T>,
    ) -> T {
        let host = Arc::new(StubHost {
            changeset: json!({}),
        });
        let model = Arc::new(ScriptedModel::new(replies));
        let worker = SceneQueueWorker::new(model, host, store.clone(), config);
        let (stop, rx) = watch::channel(false);
        let task = tokio::spawn(async move { worker.run(rx).await });
        let value = tokio::time::timeout(Duration::from_secs(3), check)
            .await
            .expect("the worker never got there");
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("shutdown must wake a sleeping worker")
            .unwrap();
        value
    }

    async fn finished(store: &MemoryQueueStore, count: usize) {
        while store.applied.lock().unwrap().len() < count {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    fn answered() -> Result<ModelReply, ModelError> {
        Ok(ModelReply {
            text: Some("answered".into()),
            ..Default::default()
        })
    }

    fn question(id: &str) -> QueueItem {
        item(id, "scene", "question", IntentHint::Answer)
    }

    #[tokio::test]
    async fn an_idle_worker_reads_the_queue_once_and_then_sleeps() {
        let store = Arc::new(MemoryQueueStore::default());
        let config = WorkerConfig {
            store_retry: Duration::from_millis(1),
            ..WorkerConfig::default()
        };
        while_running(&store, vec![], config, async {
            tokio::time::sleep(Duration::from_millis(60)).await;
        })
        .await;
        assert_eq!(store.fetches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_retry_runs_when_its_backoff_ends_without_a_notification() {
        let store = Arc::new(MemoryQueueStore::with_items(vec![question("q")]));
        let config = WorkerConfig {
            base_backoff: Duration::from_millis(30),
            ..WorkerConfig::default()
        };
        let replies = vec![Err(ModelError::new("503")), answered()];
        while_running(&store, replies, config, finished(&store, 1)).await;
        assert_eq!(store.retries.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn storage_failures_are_retried_later_and_never_spin() {
        let store = Arc::new(MemoryQueueStore::with_items(vec![question("q")]));
        store.broken_fetches.store(2, Ordering::SeqCst);
        store.broken_claims.store(3, Ordering::SeqCst);
        let config = WorkerConfig {
            store_retry: Duration::from_millis(5),
            ..WorkerConfig::default()
        };
        while_running(&store, vec![answered()], config, finished(&store, 1)).await;
        assert_eq!(store.claims.load(Ordering::SeqCst), 4);

        // Storage that stays broken costs one attempt per delay, not a busy core.
        let stuck = Arc::new(MemoryQueueStore::with_items(vec![question("q")]));
        stuck.broken_claims.store(usize::MAX, Ordering::SeqCst);
        let config = WorkerConfig {
            store_retry: Duration::from_millis(20),
            ..WorkerConfig::default()
        };
        let started = Instant::now();
        while_running(&stuck, vec![], config, async {
            tokio::time::sleep(Duration::from_millis(60)).await;
        })
        .await;
        let allowed = started.elapsed().as_millis() as usize / 20 + 1;
        let claims = stuck.claims.load(Ordering::SeqCst);
        assert!((1..=allowed).contains(&claims), "{claims} > {allowed}");
    }
}
