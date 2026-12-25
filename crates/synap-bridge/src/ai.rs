//! 进程内 AI 场景队列调度与实时轨迹推送（docs/013）。
//!
//! 复用 `synap-ai::SceneQueueWorker` + `LibraryToolHost` + `RigModel`，
//! 让本地客户端无需通过 HTTP 回环即可直接驱动场景终端的异步 AI 消化与草稿审阅。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use synap_ai::{
    AgentEvent, ChatModel, HarnessProfile, IntentHint, LibraryToolHost, QueueItem, QueueStore,
    RigModel, SceneQueueWorker, WorkerConfig, WorkerEvent,
};
use synap_engine::EngineLibrary;
use synap_surface::{DraftCommand, Library};
use tokio::sync::{mpsc, watch, Notify};

use crate::frb_generated::StreamSink;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AiConfigState {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiStepTrace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredEntry {
    pub id: String,
    // Queue ownership is local even while terminal snapshots are shared facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<synap_store::DeviceId>,
    pub scene_id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_title: Option<String>,
    pub text: String,
    #[serde(default)]
    pub revisions: Vec<String>,
    pub intent_hint: IntentHint,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub sources: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<serde_json::Value>,
    pub outputs: Vec<String>,
    pub attempts: u16,
    #[serde(default)]
    pub steps: Vec<AiStepTrace>,
}

impl StoredEntry {
    fn set_profile(&mut self, profile: HarnessProfile) {
        self.profile = Some(format!("{profile:?}").to_lowercase());
        self.intent_hint = match profile {
            HarnessProfile::Answer => IntentHint::Answer,
            HarnessProfile::Create => IntentHint::Create,
            HarnessProfile::Migrate => IntentHint::Migrate,
            HarnessProfile::Ingest => IntentHint::Ingest,
        };
    }

    fn to_queue_item(&self, recent_items: Vec<String>) -> QueueItem {
        QueueItem {
            id: self.id.clone(),
            scene_id: self.scene_id.clone(),
            scene_title: self.scene_title.clone(),
            text: std::iter::once(self.text.clone())
                .chain(self.revisions.iter().map(|r| format!("[用户补充修正] {r}")))
                .collect::<Vec<_>>()
                .join("\n\n"),
            intent_hint: match (self.intent_hint, self.profile.as_deref()) {
                // Early snapshots kept the resolved mode only in profile.
                (IntentHint::Auto, Some("answer")) => IntentHint::Answer,
                (IntentHint::Auto, Some("ingest")) => IntentHint::Ingest,
                (IntentHint::Auto, Some("create")) => IntentHint::Create,
                (IntentHint::Auto, Some("migrate")) => IntentHint::Migrate,
                (hint, _) => hint,
            },
            active_draft: self.draft_id.clone(),
            recent_items,
            attempts: self.attempts,
        }
    }

    fn push_step(
        &mut self,
        kind: &str,
        title: impl Into<String>,
        detail: Option<String>,
        ok: Option<bool>,
    ) {
        let at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|time| u64::try_from(time.as_millis()).ok());
        self.steps.push(AiStepTrace {
            at_ms,
            kind: kind.into(),
            title: title.into(),
            detail,
            ok,
        });
    }
}

struct WorkerControl {
    shutdown: watch::Sender<bool>,
    wakeup: Arc<Notify>,
}

pub struct BridgeQueueStore {
    library: Arc<EngineLibrary>,
    device: synap_store::DeviceId,
    entries: Mutex<Vec<StoredEntry>>,
    watchers: Mutex<HashMap<u64, StreamSink<String>>>,
    // 退下来的 worker 仍可写回。通知只发给当前代，旧代不能消耗新代的唤醒。
    worker: Mutex<Option<WorkerControl>>,
    #[cfg(test)]
    blocked: Notify,
}

impl BridgeQueueStore {
    fn open(library: Arc<EngineLibrary>, device: synap_store::DeviceId) -> Result<Self, String> {
        // Read the whole queue in one snapshot. A `span` window has no page
        // cap; the old `rows(limit = i64::MAX)` is now rejected by the shared
        // limit table.
        let snapshot = library
            .read_group(&serde_json::json!({
                "entries": {
                    "projection": "synap.terminal/entries",
                    "window": { "kind": "span" },
                }
            }))
            .map_err(|e| e.message)?;
        let rows = snapshot["results"]["entries"]["rows"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let rows: Vec<serde_json::Value> = rows
            .into_iter()
            .map(|row| row.get("value").cloned().unwrap_or(serde_json::Value::Null))
            .collect();
        let mut entries = Vec::new();
        for row in rows {
            let id = row["id"]["$ref"].as_str().ok_or("missing entry id")?;
            let mut entry: StoredEntry =
                match serde_json::from_str(row["snapshot"].as_str().unwrap_or("")) {
                    Ok(entry) => entry,
                    Err(error) => {
                        let original = library.get_entity(id).map_err(|e| e.message)?;
                        let fields = &original["fields"];
                        StoredEntry {
                            text: fields["body"].as_str().unwrap_or("").into(),
                            scene_id: fields["scene"].as_str().unwrap_or("").into(),
                            status: "failed".into(),
                            error: Some(format!("队列状态无法读取，原文已保留：{error}")),
                            ..Default::default()
                        }
                    }
                };
            entry.id = id.to_owned();
            let local_review = entry.origin.is_none()
                && entry.status == "awaiting_review"
                && entry.draft_id.as_ref().is_some_and(|id| {
                    library
                        .draft(DraftCommand::Changeset {
                            id: id.clone(),
                            limit: 1,
                        })
                        .is_ok()
                });
            if entry.origin != Some(device)
                && !local_review
                && matches!(
                    entry.status.as_str(),
                    "pending" | "processing" | "awaiting_review"
                )
            {
                // Opening a replica is not a request to replay another machine's
                // work. Old entries without an origin need explicit review too.
                entry.status = "failed".into();
                entry.draft_id = None;
                entry.changes = None;
                entry.error =
                    Some("无法确认任务来自本机。请先核对原设备的处理结果，再决定是否重试".into());
            } else if entry.status == "processing" {
                entry.status = "failed".into();
                entry.error = Some("上次整理被中断，请先核对已有记录".into());
            }
            entries.push(entry);
        }
        Ok(Self {
            library,
            device,
            entries: Mutex::new(entries),
            watchers: Mutex::default(),
            worker: Mutex::new(None),
            #[cfg(test)]
            blocked: Notify::new(),
        })
    }

    fn replace_worker(&self, worker: Option<WorkerControl>) {
        let mut current = self.worker.lock().expect("ai worker lock");
        if let Some(old) = current.take() {
            let _ = old.shutdown.send(true);
        }
        *current = worker;
    }

    fn wake_worker(&self) {
        if let Some(current) = self.worker.lock().expect("ai worker lock").as_ref() {
            current.wakeup.notify_one();
        }
    }

    fn save(&self, entry: &StoredEntry) -> Result<(), String> {
        let mut stored = serde_json::to_value(entry).map_err(|e| e.to_string())?;
        stored
            .as_object_mut()
            .expect("entry object")
            .remove("steps");
        self.library
            .call_entity(
                &entry.id,
                "synap.terminal/Entry@2",
                "save",
                json!({"snapshot": stored.to_string(), "status":entry.status}),
            )
            .map_err(|e| e.message)
    }

    pub fn snapshot_json(&self, config: &AiConfigState) -> String {
        let entries = self.entries.lock().expect("ai entries lock").clone();
        json!({
            "type": "ai_snapshot",
            "config": {
                "enabled": config.enabled,
                "base_url": config.base_url,
                "model": config.model,
                "has_api_key": !config.api_key.trim().is_empty(),
            },
            "entries": entries,
        })
        .to_string()
    }

    pub fn notify_all(&self, config: &AiConfigState) {
        let mut guard = self.watchers.lock().expect("ai watchers lock");
        if guard.is_empty() {
            return;
        }
        let payload = self.snapshot_json(config);
        guard.retain(|_, sink| sink.add(payload.clone()).is_ok());
    }

    pub fn add_watcher(&self, id: u64, sink: StreamSink<String>, config: &AiConfigState) {
        let mut watchers = self.watchers.lock().expect("ai watchers lock");
        if sink.add(self.snapshot_json(config)).is_ok() {
            watchers.insert(id, sink);
        }
    }

    pub fn remove_watcher(&self, id: u64) {
        self.watchers.lock().expect("ai watchers lock").remove(&id);
    }

    pub fn enqueue(
        &self,
        scene_id: String,
        scene_title: Option<String>,
        text: String,
        intent_hint: IntentHint,
        parent_id: Option<String>,
        config: &AiConfigState,
    ) -> Result<StoredEntry, String> {
        let mut entry = StoredEntry {
            id: String::new(),
            origin: Some(self.device),
            parent_id,
            scene_id,
            scene_title,
            text,
            revisions: Vec::new(),
            intent_hint,
            status: "pending".to_owned(),
            profile: None,
            draft_id: None,
            summary: None,
            error: None,
            sources: Default::default(),
            changes: None,
            outputs: Vec::new(),
            attempts: 0,
            steps: Vec::new(),
        };
        {
            let mut guard = self.entries.lock().expect("ai entries lock");
            entry.id = self
                .library
                .create_entity(
                    "synap.terminal/entry@2",
                    json!({"snapshot": serde_json::to_string(&entry).map_err(|e| e.to_string())?, "body":entry.text, "scene":entry.scene_id}),
                )
                .map_err(|e| e.message)?;
            guard.push(entry.clone());
        }
        self.wake_worker();
        self.notify_all(config);
        Ok(entry)
    }

    pub fn apply_worker_event(&self, event: WorkerEvent, config: &AiConfigState) {
        let mut released_scene = false;
        {
            let mut guard = self.entries.lock().expect("ai entries lock");
            let id = match &event {
                WorkerEvent::Routing { item_id }
                | WorkerEvent::Started { item_id, .. }
                | WorkerEvent::Agent { item_id, .. }
                | WorkerEvent::Finished { item_id, .. } => item_id,
            };
            let Some(e) = guard.iter_mut().find(|e| e.id == *id) else {
                return;
            };
            match event {
                WorkerEvent::Routing { .. } => {
                    e.push_step("routing", "正在判断输入意图", None, None)
                }
                WorkerEvent::Started { profile, .. } => {
                    let mode = match profile {
                        HarnessProfile::Answer => "问答",
                        HarnessProfile::Ingest => "记入",
                        HarnessProfile::Create => "创建",
                        HarnessProfile::Migrate => "迁移",
                    };
                    e.push_step("start", format!("开始{mode}"), None, Some(true));
                }
                WorkerEvent::Agent { event, .. } => match event {
                    AgentEvent::Turn { turn } => {
                        e.push_step("turn", format!("第 {turn} 轮思考"), None, None)
                    }
                    AgentEvent::ToolCall {
                        name, arguments, ..
                    } => e.push_step(
                        "tool_call",
                        format!("调用工具 {name}"),
                        Some(clip_str(&arguments.to_string(), 140)),
                        None,
                    ),
                    AgentEvent::ToolResult {
                        name, ok, output, ..
                    } => e.push_step(
                        "tool_result",
                        format!("工具 {name} {}", if ok { "成功" } else { "失败" }),
                        Some(clip_str(&output, 140)),
                        Some(ok),
                    ),
                    AgentEvent::Text { text } if !text.trim().is_empty() => e.push_step(
                        "text",
                        "模型回复",
                        Some(clip_str(text.trim(), 160)),
                        Some(true),
                    ),
                    AgentEvent::Text { .. } | AgentEvent::TextDelta { .. } => {}
                    AgentEvent::Done {
                        turns, tool_calls, ..
                    } => e.push_step(
                        "done",
                        format!("执行完成（{turns} 轮，{tool_calls} 次工具调用）"),
                        None,
                        Some(true),
                    ),
                    AgentEvent::Error { message, .. } => e.push_step(
                        "error",
                        "运行出错",
                        Some(clip_str(&message, 160)),
                        Some(false),
                    ),
                },
                WorkerEvent::Finished {
                    outcome: synap_ai::ItemOutcome::Retrying { reason },
                    ..
                } => e.push_step("retry", "等待重试", Some(reason), Some(false)),
                WorkerEvent::Finished {
                    outcome: synap_ai::ItemOutcome::Failed { reason },
                    ..
                } => {
                    // A storage error while finalizing may still leave the entry claimed.
                    if e.status == "processing" {
                        e.status = "failed".into();
                        e.error = Some(reason.clone());
                        released_scene = true;
                    }
                    e.push_step("error", "整理失败", Some(reason), Some(false));
                }
                WorkerEvent::Finished { .. } => {}
            }
        }
        if released_scene {
            self.wake_worker();
        }
        self.notify_all(config);
    }

    pub fn update_entry<F>(&self, item_id: &str, f: F, config: &AiConfigState) -> Result<(), String>
    where
        F: FnOnce(&mut StoredEntry),
    {
        self.persist_update(item_id, f)?;
        self.notify_all(config);
        Ok(())
    }

    fn persist_update(&self, id: &str, edit: impl FnOnce(&mut StoredEntry)) -> Result<(), String> {
        let mut entries = self.entries.lock().expect("ai entries lock");
        let entry = entries
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or("unknown entry")?;
        let mut next = entry.clone();
        edit(&mut next);
        self.save(&next)?;
        let released_scene = entry.status == "processing" && next.status != "processing";
        let pending_again = entry.status != "pending" && next.status == "pending";
        *entry = next;
        drop(entries);
        if released_scene || pending_again {
            self.wake_worker();
        }
        Ok(())
    }

    pub fn get_entry(&self, item_id: &str) -> Option<StoredEntry> {
        let guard = self.entries.lock().expect("ai entries lock");
        guard.iter().find(|e| e.id == item_id).cloned()
    }
}

#[async_trait]
impl QueueStore for BridgeQueueStore {
    async fn fetch_pending(&self) -> Result<Vec<QueueItem>, String> {
        let guard = self.entries.lock().expect("ai entries lock");
        let mut out = Vec::new();
        let mut blocked: HashSet<_> = guard
            .iter()
            .filter(|e| e.status == "processing")
            .map(|e| &e.scene_id)
            .collect();
        for (index, entry) in guard.iter().enumerate() {
            if entry.status != "pending" || !blocked.insert(&entry.scene_id) {
                continue;
            }
            let mut recent: Vec<String> = guard[..index]
                .iter()
                .filter(|other| other.scene_id == entry.scene_id && other.id != entry.id)
                .rev()
                .take(4)
                .map(|other| clip_str(other.summary.as_deref().unwrap_or(&other.text), 240))
                .collect();
            let mut parent = entry.parent_id.as_ref();
            let mut thread = Vec::new();
            let mut older = &guard[..index];
            while let Some(pos) = parent.and_then(|id| older.iter().rposition(|e| &e.id == id)) {
                let previous = &older[pos];
                older = &older[..pos];
                thread.push(format!(
                    "Question: {}\nAnswer: {}",
                    previous.text,
                    previous.summary.as_deref().unwrap_or("")
                ));
                parent = previous.parent_id.as_ref();
            }
            recent.extend(thread.into_iter().rev());
            out.push(entry.to_queue_item(recent));
        }
        #[cfg(test)]
        if out.is_empty() && !blocked.is_empty() {
            self.blocked.notify_one();
        }
        Ok(out)
    }

    async fn claim(&self, item_id: &str, _worker_id: &str) -> Result<bool, String> {
        let mut guard = self.entries.lock().expect("ai entries lock");
        let Some(index) = guard.iter().position(|e| e.id == item_id) else {
            return Ok(false);
        };
        let entry = &guard[index];
        // 在取出候选到认领之间，另一代可能已认领了同场景任务，或前一条被重试。
        if entry.status != "pending"
            || guard.iter().enumerate().any(|(i, other)| {
                other.scene_id == entry.scene_id
                    && (other.status == "processing" || (i < index && other.status == "pending"))
            })
        {
            return Ok(false);
        }
        let mut claimed = entry.clone();
        claimed.status = "processing".into();
        self.save(&claimed)?;
        guard[index] = claimed;
        Ok(true)
    }

    async fn routed(&self, id: &str, profile: HarnessProfile) -> Result<(), String> {
        self.persist_update(id, |entry| {
            entry.set_profile(profile);
            entry.error = None;
        })
    }

    async fn mark_answered(
        &self,
        id: &str,
        summary: String,
        sources: std::collections::BTreeMap<String, String>,
    ) -> Result<(), String> {
        self.persist_update(id, |entry| {
            entry.sources = sources;
            entry.status = "answered".into();
            entry.summary = Some(summary);
        })
    }

    async fn mark_applied(
        &self,
        item_id: &str,
        outputs: Vec<String>,
        summary: String,
        changes: Option<serde_json::Value>,
    ) -> Result<(), String> {
        self.persist_update(item_id, |entry| {
            entry.status = "applied".into();
            entry.changes = changes;
            entry.outputs = outputs;
            entry.summary = Some(summary);
        })
    }

    async fn mark_awaiting_review(
        &self,
        item_id: &str,
        _worker_id: &str,
        draft_id: String,
        summary: String,
    ) -> Result<(), String> {
        self.persist_update(item_id, |entry| {
            entry.status = "awaiting_review".to_owned();
            entry.draft_id = Some(draft_id);
            // A token belongs to one preview; a fresh review must fetch its own.
            entry.changes = None;
            entry.summary = Some(summary);
        })
    }

    async fn mark_retry(&self, item_id: &str, reason: String) -> Result<(), String> {
        self.persist_update(item_id, |entry| {
            entry.status = "pending".to_owned();
            entry.attempts = entry.attempts.saturating_add(1);
            entry.error = Some(reason);
        })
    }

    async fn mark_failed(&self, item_id: &str, reason: String) -> Result<(), String> {
        self.persist_update(item_id, |entry| {
            entry.status = "failed".to_owned();
            entry.error = Some(reason);
        })
    }
}

pub struct AiRuntime {
    pub config: Mutex<AiConfigState>,
    pub store: Arc<BridgeQueueStore>,
}

impl AiRuntime {
    pub fn open(
        library: Arc<EngineLibrary>,
        device: synap_store::DeviceId,
    ) -> Result<Self, String> {
        Ok(Self {
            config: Mutex::new(AiConfigState::default()),
            store: Arc::new(BridgeQueueStore::open(library, device)?),
        })
    }

    pub fn stop_worker(&self) {
        self.store.replace_worker(None);
    }

    pub fn restart_worker(
        self: &Arc<Self>,
        rt: &tokio::runtime::Runtime,
        library: Option<Arc<EngineLibrary>>,
        server_name: String,
    ) {
        self.stop_worker();
        let cfg = self.config.lock().expect("ai config lock").clone();
        self.store.notify_all(&cfg);

        if !cfg.enabled || cfg.api_key.trim().is_empty() || cfg.model.trim().is_empty() {
            return;
        }
        let Some(lib) = library else {
            return;
        };

        let base_url = cfg.base_url.trim().trim_end_matches('/');
        let model: Arc<dyn ChatModel> = Arc::new(RigModel::openai_compatible(
            cfg.api_key.trim(),
            if base_url.is_empty() {
                None
            } else {
                Some(base_url.to_owned())
            },
            cfg.model.trim(),
        ));
        self.start_worker(
            rt,
            model,
            Arc::new(LibraryToolHost::new(lib).with_server_name(server_name)),
        );
    }

    fn start_worker(
        self: &Arc<Self>,
        rt: &tokio::runtime::Runtime,
        model: Arc<dyn ChatModel>,
        host: Arc<LibraryToolHost>,
    ) {
        let (tx, mut rx) = mpsc::channel::<WorkerEvent>(128);
        let worker = SceneQueueWorker::new(
            model,
            host,
            Arc::clone(&self.store) as Arc<dyn QueueStore>,
            WorkerConfig::default(),
        )
        .with_events(tx);

        let (shutdown, shutdown_rx) = watch::channel(false);
        self.store.replace_worker(Some(WorkerControl {
            shutdown,
            wakeup: worker.wakeup_handle(),
        }));

        let this = Arc::clone(self);
        rt.spawn(async move {
            while let Some(ev) = rx.recv().await {
                let cfg = this.config.lock().expect("ai config lock").clone();
                this.store.apply_worker_event(ev, &cfg);
            }
        });
        rt.spawn(async move {
            worker.run(shutdown_rx).await;
        });
    }

    pub fn enqueue(
        &self,
        scene_id: String,
        scene_title: Option<String>,
        text: String,
        intent_hint: IntentHint,
    ) -> Result<StoredEntry, String> {
        let cfg = self.config.lock().expect("ai config lock").clone();
        self.store
            .enqueue(scene_id, scene_title, text, intent_hint, None, &cfg)
    }

    pub fn draft_action(
        &self,
        library: &EngineLibrary,
        item_id: &str,
        action: &str,
        follow_up: Option<String>,
    ) -> Result<String, String> {
        let cfg = self.config.lock().expect("ai config lock").clone();
        let Some(entry) = self.store.get_entry(item_id) else {
            return Err(format!("unknown queue item `{item_id}`"));
        };

        if matches!(action, "revise" | "apply" | "preview") && entry.status != "awaiting_review" {
            return Err("这份草稿当前无法审阅".into());
        }
        match action {
            "retry" if entry.status == "failed" => {
                self.store.update_entry(
                    item_id,
                    |e| {
                        e.origin = Some(self.store.device);
                        e.status = "pending".into();
                        e.error = None;
                        e.attempts = 0;
                    },
                    &cfg,
                )?;
                Ok(json!({"ok":true}).to_string())
            }
            "follow_up" => {
                let text = follow_up
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("empty question")?;
                let child = self.store.enqueue(
                    entry.scene_id,
                    entry.scene_title,
                    text,
                    IntentHint::Answer,
                    Some(entry.id),
                    &cfg,
                )?;
                serde_json::to_string(&child).map_err(|e| e.to_string())
            }
            "preview" => {
                let draft_id = entry.draft_id.clone().ok_or("missing draft")?;
                let changes = library
                    .draft(DraftCommand::Changeset {
                        id: draft_id.clone(),
                        limit: 12,
                    })
                    .map_err(|e| e.message)?;
                // Keep the draft id and root from this same response; that pair
                // is the token the later apply must present.
                let reviewed = changes
                    .get("draft")
                    .and_then(|value| value.as_str())
                    .ok_or("changeset has no draft id")?;
                if reviewed != draft_id {
                    return Err("draft changed while preparing the review".into());
                }
                if changes
                    .get("root")
                    .and_then(|value| value.as_str())
                    .is_none()
                {
                    return Err("changeset has no reviewable root".into());
                }
                self.store.update_entry(
                    item_id,
                    |entry| {
                        if entry.draft_id.as_deref() == Some(reviewed) {
                            entry.changes = Some(changes.clone());
                        }
                    },
                    &cfg,
                )?;
                Ok(changes.to_string())
            }
            "apply" => {
                let draft_id = entry
                    .draft_id
                    .clone()
                    .ok_or_else(|| "entry has no draft_id".to_owned())?;
                let review = entry
                    .changes
                    .clone()
                    .ok_or_else(|| "preview the draft before applying it".to_owned())?;
                let reviewed = review
                    .get("draft")
                    .and_then(|value| value.as_str())
                    .ok_or("preview has no draft id")?;
                let root = review
                    .get("root")
                    .and_then(|value| value.as_str())
                    .ok_or("preview has no reviewable root")?
                    .to_owned();
                if reviewed != draft_id {
                    return Err("draft changed since the preview; preview it again".into());
                }
                // A review that already showed `main_moved` confirmed a replay;
                // otherwise a later main move stays a conflict.
                let rebase = review["main_moved"].as_bool().unwrap_or(false);
                let out = match library.draft(DraftCommand::ApplyIfCurrent {
                    id: draft_id,
                    rebase,
                    root,
                }) {
                    Ok(out) => out,
                    Err(err) => {
                        // A conflict means this token no longer describes the
                        // draft or main. Drop it so the next apply must review.
                        if err.status == 409 {
                            let _ = self.store.update_entry(item_id, |e| e.changes = None, &cfg);
                        }
                        return Err(err.message);
                    }
                };
                if out["applied"] != true {
                    return Err(format!("主库已有改动，请重新查看草稿：{}", out["warning"]));
                }
                let changes = review;
                self.store.update_entry(
                    item_id,
                    |e| {
                        e.status = "applied".to_owned();
                        if let Some(sample) = changes
                            .pointer("/entities/sample")
                            .and_then(|v| v.as_array())
                        {
                            e.outputs = sample
                                .iter()
                                .filter(|s| !s["after"].is_null())
                                .filter_map(|s| s["id"].as_str().map(str::to_owned))
                                .collect();
                        }
                        e.changes = Some(changes);
                        e.push_step("done", "人工确认并应用草稿", None, Some(true));
                    },
                    &cfg,
                )?;
                Ok(out.to_string())
            }
            "discard" => {
                if let Some(draft_id) = entry
                    .draft_id
                    .clone()
                    .filter(|_| entry.status == "awaiting_review")
                {
                    library
                        .draft(DraftCommand::Discard { id: draft_id })
                        .map_err(|e| e.message)?;
                }
                self.store.update_entry(
                    item_id,
                    |e| {
                        e.status = "dismissed".to_owned();
                        e.push_step("done", "已丢弃草稿", None, Some(true));
                    },
                    &cfg,
                )?;
                Ok(json!({"ok": true}).to_string())
            }
            "revise" => {
                let note = follow_up
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "follow_up must not be empty".to_owned())?;
                self.store.update_entry(
                    item_id,
                    |e| {
                        e.revisions.push(note.clone());
                        e.status = "pending".to_owned();
                        // The old preview no longer describes the next draft.
                        e.changes = None;
                        e.error = None;
                        e.push_step("revision", "已提交修正", Some(note), None);
                    },
                    &cfg,
                )?;
                Ok(json!({"ok": true}).to_string())
            }
            other => Err(format!("unknown ai draft action `{other}`")),
        }
    }
}

fn clip_str(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use synap_ai::{ChatMessage, ModelError, ModelReply, ModelRequest};

    struct QuestionModel;

    struct RecoveringClassifier(std::sync::atomic::AtomicBool);

    #[async_trait]
    impl ChatModel for RecoveringClassifier {
        async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelError> {
            if request.tools.is_empty() {
                let Some(synap_ai::ChatMessage::User { content }) = request.messages.last() else {
                    panic!("missing routing context");
                };
                assert!(content.contains("旅行") && content.contains("synap.workspace/note"));
                if !self.0.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(ModelError::new("classification unavailable"));
                }
            } else {
                assert!(
                    self.0.load(std::sync::atomic::Ordering::SeqCst),
                    "ran an agent before routing succeeded"
                );
            }
            QuestionModel.complete(request).await
        }
        fn name(&self) -> &str {
            "recovering-classifier"
        }
    }

    #[tokio::test]
    async fn failed_classification_backs_off_and_manual_retry_routes_again() {
        use std::{
            sync::atomic::{AtomicBool, Ordering},
            time::Duration,
        };
        let path =
            std::env::temp_dir().join(format!("terminal-retry-{}", synap_core::EntityId::new()));
        let session = synap_engine::open_session(&path, "retry").unwrap();
        let ai = AiRuntime::open(session.library.clone(), session.device_id).unwrap();
        let model = Arc::new(RecoveringClassifier(AtomicBool::new(false)));
        let worker = SceneQueueWorker::new(
            model.clone(),
            Arc::new(LibraryToolHost::new(session.library.clone())),
            ai.store.clone(),
            WorkerConfig {
                max_attempts: 2,
                base_backoff: Duration::from_millis(100),
                ..Default::default()
            },
        );
        let id = ai
            .enqueue(
                "travel".into(),
                Some("旅行".into()),
                "花了多少钱？".into(),
                IntentHint::Auto,
            )
            .unwrap()
            .id;
        assert_eq!(worker.tick().await.unwrap(), 1);
        let pending = ai.store.get_entry(&id).unwrap();
        assert_eq!(
            (pending.status.as_str(), pending.attempts, pending.profile),
            ("pending", 1, None)
        );
        assert_eq!(pending.intent_hint, IntentHint::Auto);
        assert_eq!(worker.tick().await.unwrap(), 0);
        tokio::time::sleep(Duration::from_millis(110)).await;
        assert_eq!(worker.tick().await.unwrap(), 1);
        let failed = ai.store.get_entry(&id).unwrap();
        assert_eq!(failed.status, "failed");
        assert!(failed.error.unwrap().contains("classification unavailable"));
        assert!(failed.profile.is_none() && failed.outputs.is_empty());
        ai.draft_action(&session.library, &id, "retry", None)
            .unwrap();
        model.0.store(true, Ordering::SeqCst);
        assert_eq!(worker.tick().await.unwrap(), 1);
        let answered = ai.store.get_entry(&id).unwrap();
        assert_eq!(answered.profile.as_deref(), Some("answer"));
        assert_eq!(answered.status, "answered");
        assert!(answered.error.is_none() && answered.outputs.is_empty());
        session.library.close();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[async_trait]
    impl ChatModel for QuestionModel {
        async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelError> {
            let text = if request.tools.is_empty() {
                "answer"
            } else {
                assert!(request.tools.iter().all(|t| matches!(
                    t.name.as_str(),
                    "describe" | "search" | "query" | "get" | "status"
                )));
                "共 35 元。"
            };
            Ok(ModelReply {
                text: Some(text.into()),
                ..Default::default()
            })
        }
        fn name(&self) -> &str {
            "terminal-test"
        }
    }

    #[test]
    fn legacy_queue_accepts_new_inputs_and_resumes_saved_entries() {
        const LEGACY: &str = r#"
plugin "synap.terminal" { api = 1 }
schema "synap.terminal/entry" {
  fields = { snapshot = "text" }, args = { snapshot = "text" },
  construct = function(a) return { snapshot = a.snapshot } end,
}
trait "synap.terminal/Entry@1" {
  read = { snapshot = "text" }, write = { save = { args = { snapshot = "text" } } },
}
impl "synap.terminal/Entry@1" {
  schema = "synap.terminal/entry@1",
  extract = function(r) return { snapshot = r.snapshot } end,
  save = function(r,a) r.snapshot = a.snapshot return r end,
}
projection "synap.terminal/entries" {
  from = "synap.terminal/Entry@1",
  map = function(t) return { t.id }, { id = t.id, snapshot = t.Entry.snapshot } end,
  index = true,
}"#;
        let path =
            std::env::temp_dir().join(format!("legacy-terminal-{}", synap_core::EntityId::new()));
        let volume = synap_engine::vault::open_or_create(&path, "legacy")
            .unwrap()
            .into_volume();
        let mut old = synap_runtime::Engine::open(volume, &[LEGACY.as_bytes()], 0).unwrap();
        let previous = StoredEntry {
            scene_id: "travel".into(),
            text: "旧记录".into(),
            status: "pending".into(),
            ..Default::default()
        };
        let args = synap_runtime::from_json(
            &json!({"snapshot": serde_json::to_string(&previous).unwrap()}),
        )
        .unwrap();
        let id = old
            .create(
                &synap_runtime::VersionedName::parse("synap.terminal/entry@1").unwrap(),
                &args,
            )
            .unwrap()
            .to_string();
        drop(old);
        let session = synap_engine::open_session(&path, "legacy").unwrap();
        let ai = AiRuntime::open(session.library.clone(), session.device_id).unwrap();
        let fresh = ai
            .enqueue("travel".into(), None, "你好".into(), IntentHint::Auto)
            .unwrap();
        let restored = ai.store.get_entry(&id).unwrap();
        assert_eq!(restored.text, "旧记录");
        assert_eq!(restored.status, "failed");
        ai.store.save(&restored).unwrap();
        ai.store.save(&fresh).unwrap();
        assert_eq!(
            BridgeQueueStore::open(session.library.clone(), session.device_id)
                .unwrap()
                .get_entry(&fresh.id)
                .unwrap()
                .text,
            "你好"
        );
        session.library.close();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn opening_a_replica_never_automatically_replays_pending_work() {
        let path =
            std::env::temp_dir().join(format!("terminal-owner-{}", synap_core::EntityId::new()));
        let session = synap_engine::open_session(&path, "owner").unwrap();
        let ai = AiRuntime::open(session.library.clone(), session.device_id).unwrap();
        let item = ai
            .enqueue("local".into(), None, "整理".into(), IntentHint::Auto)
            .unwrap();
        let replica = AiRuntime::open(
            session.library.clone(),
            synap_store::DeviceId::from_bytes([7; 32]),
        )
        .unwrap();
        assert!(replica.store.fetch_pending().await.unwrap().is_empty());
        let local = BridgeQueueStore::open(session.library.clone(), session.device_id).unwrap();
        assert_eq!(local.fetch_pending().await.unwrap().len(), 1);
        replica
            .draft_action(&session.library, &item.id, "retry", None)
            .unwrap();
        assert_eq!(replica.store.fetch_pending().await.unwrap().len(), 1);
        session.library.close();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn persisted_inputs_route_to_readonly_answers_and_threaded_followups() {
        let path =
            std::env::temp_dir().join(format!("terminal-dialog-{}", synap_core::EntityId::new()));
        let session = synap_engine::open_session(&path, "terminal").unwrap();
        let ai = Arc::new(AiRuntime::open(session.library.clone(), session.device_id).unwrap());
        let first = ai
            .enqueue("travel".into(), None, "多少钱？".into(), IntentHint::Auto)
            .unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        ai.start_worker(
            &rt,
            Arc::new(QuestionModel),
            Arc::new(LibraryToolHost::new(session.library.clone())),
        );
        let wait_for_answer = |id: &str| {
            rt.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    loop {
                        let entry = ai.store.get_entry(id).unwrap();
                        if entry.status == "answered" {
                            break;
                        }
                        assert_ne!(entry.status, "failed", "{:?}", entry.error);
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
            })
        };
        wait_for_answer(&first.id);
        let child: StoredEntry = serde_json::from_str(
            &ai.draft_action(
                &session.library,
                &first.id,
                "follow_up",
                Some("昨天呢？".into()),
            )
            .unwrap(),
        )
        .unwrap();
        wait_for_answer(&child.id);
        ai.stop_worker();
        drop(rt);
        let restored = BridgeQueueStore::open(session.library.clone(), session.device_id).unwrap();
        let entry = restored.get_entry(&child.id).unwrap();
        assert_eq!(entry.parent_id.as_deref(), Some(first.id.as_str()));
        assert_eq!(entry.summary.as_deref(), Some("共 35 元。"));
        assert_eq!(entry.status, "answered");
        session.library.close();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn review_apply_uses_the_preview_root_and_only_rebases_when_reviewed() {
        let path =
            std::env::temp_dir().join(format!("terminal-review-{}", synap_core::EntityId::new()));
        let session = synap_engine::open_session(&path, "review").unwrap();
        let library = session.library.clone();
        let ai = AiRuntime::open(library.clone(), session.device_id).unwrap();
        let item = ai
            .enqueue("travel".into(), None, "新建页面".into(), IntentHint::Create)
            .unwrap();
        let cfg = ai.config.lock().expect("ai config lock").clone();
        let stage = |draft: &str, title: &str| {
            library
                .create_in(
                    "synap.workspace/page@2",
                    json!({"title": title, "projection": "sys/timeline"}),
                    Some(draft),
                )
                .unwrap()
        };
        let first_draft = library.draft(DraftCommand::Open).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let first = stage(&first_draft, "审阅页");
        ai.store
            .update_entry(
                &item.id,
                |entry| {
                    entry.status = "awaiting_review".into();
                    entry.draft_id = Some(first_draft.clone());
                },
                &cfg,
            )
            .unwrap();

        let preview: serde_json::Value = serde_json::from_str(
            &ai.draft_action(&library, &item.id, "preview", None)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(preview["draft"], first_draft);
        assert!(preview["root"].as_str().is_some());

        // A write after the preview invalidates the token.
        let later = stage(&first_draft, "后来的页");
        let err = ai
            .draft_action(&library, &item.id, "apply", None)
            .unwrap_err();
        assert!(err.contains("draft changed after review"), "{err}");
        assert!(library.get_entity(&later).is_err(), "main stayed unchanged");
        assert!(
            library.get_in(&first, Some(&first_draft)).is_ok(),
            "the reviewed draft is retained"
        );

        // The queue's own bookkeeping moved main after the draft opened, so the
        // fresh review reports `main_moved`; that review explicitly confirmed a
        // replay, and a draft change after it is still a conflict.
        let preview: serde_json::Value = serde_json::from_str(
            &ai.draft_action(&library, &item.id, "preview", None)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(preview["main_moved"], true, "{preview}");

        let out: serde_json::Value =
            serde_json::from_str(&ai.draft_action(&library, &item.id, "apply", None).unwrap())
                .unwrap();
        assert_eq!(out["applied"], true, "{out}");
        assert!(
            library.get_entity(&first).is_ok(),
            "the reviewed draft landed"
        );
        assert!(
            library.get_entity(&later).is_ok(),
            "all reviewed pages landed"
        );
        assert!(
            ai.draft_action(&library, &item.id, "apply", None).is_err(),
            "an applied review cannot publish twice"
        );
        session.library.close();
        std::fs::remove_dir_all(path).unwrap();
    }

    struct ReplacementModel {
        gate: Option<(Notify, Notify)>,
        fail: bool,
        seen: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ChatModel for ReplacementModel {
        async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelError> {
            let Some(ChatMessage::User { content }) = request.messages.last() else {
                panic!("missing user input");
            };
            self.seen.lock().unwrap().push(content.clone());
            if let Some((entered, release)) = &self.gate {
                entered.notify_one();
                release.notified().await;
            }
            if self.fail {
                return Err(ModelError::new("503 unavailable"));
            }
            QuestionModel.complete(request).await
        }

        fn name(&self) -> &str {
            "replacement"
        }
    }

    fn restart_with_in_flight_input(attempts: u16, fail: bool, expected: &[&str]) {
        let path = std::env::temp_dir().join(format!(
            "terminal-generation-{}",
            synap_core::EntityId::new()
        ));
        let session = synap_engine::open_session(&path, "generation").unwrap();
        let ai = Arc::new(AiRuntime::open(session.library.clone(), session.device_id).unwrap());
        let enqueue = |text: &str| {
            ai.enqueue("travel".into(), None, text.into(), IntentHint::Answer)
                .unwrap()
                .id
        };
        let first = enqueue("A1");
        let second = enqueue("A2");
        if attempts != 0 {
            ai.store
                .update_entry(&first, |e| e.attempts = attempts, &AiConfigState::default())
                .unwrap();
        }
        let old = Arc::new(ReplacementModel {
            gate: Some((Notify::new(), Notify::new())),
            fail,
            seen: Mutex::default(),
        });
        let new = Arc::new(ReplacementModel {
            gate: None,
            fail: false,
            seen: Mutex::default(),
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let start = |model| {
            ai.start_worker(
                &rt,
                model,
                Arc::new(LibraryToolHost::new(session.library.clone())),
            )
        };
        rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                start(old.clone());
                let (entered, release) = old.gate.as_ref().unwrap();
                entered.notified().await;
                ai.stop_worker();
                start(new.clone());
                // 新一代已读到 A1 processing、A2 pending，没有其他唤醒来源。
                ai.store.blocked.notified().await;
                release.notify_one();
                while ai.store.get_entry(&second).unwrap().status != "answered" {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("replacement must drain the scene without another enqueue");
        });
        assert_eq!(old.seen.lock().unwrap().as_slice(), ["A1"]);
        assert_eq!(new.seen.lock().unwrap().as_slice(), expected);
        let entry = ai.store.get_entry(&first).unwrap();
        if fail && expected == ["A2"] {
            assert_eq!(entry.status, "failed");
            assert!(entry.error.unwrap().contains("503 unavailable"));
        } else {
            assert_eq!(entry.status, "answered");
            assert_eq!(entry.attempts, u16::from(fail));
        }
        ai.stop_worker();
        drop(rt);
        session.library.close();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn replacement_resumes_the_scene_after_completion() {
        restart_with_in_flight_input(0, false, &["A2"]);
    }

    #[test]
    fn replacement_retries_the_first_input_before_the_next() {
        restart_with_in_flight_input(0, true, &["A1", "A2"]);
    }

    #[test]
    fn replacement_resumes_the_scene_after_permanent_failure() {
        restart_with_in_flight_input(WorkerConfig::default().max_attempts - 1, true, &["A2"]);
    }
}
