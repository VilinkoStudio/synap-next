//! 进程内 AI 场景队列调度与实时轨迹推送（docs/013）。
//!
//! 复用 `synap-ai::SceneQueueWorker` + `LibraryToolHost` + `RigModel`，
//! 让本地客户端无需通过 HTTP 回环即可直接驱动场景终端的异步 AI 消化与草稿审阅。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use synap_ai::{
    AgentEvent, ChatModel, IntentHint, ItemOutcome, LibraryToolHost, QueueItem, QueueStore,
    RigModel, SceneQueueWorker, WorkerConfig, WorkerEvent,
};
use synap_engine::EngineLibrary;
use synap_surface::{DraftCommand, Library};
use tokio::sync::{mpsc, watch, Notify};

use crate::frb_generated::StreamSink;

const MAX_STEPS_PER_ENTRY: usize = 64;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AiConfigState {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiStepTrace {
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredEntry {
    pub id: String,
    pub scene_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_title: Option<String>,
    pub text: String,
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
    pub outputs: Vec<String>,
    pub attempts: u16,
    pub steps: Vec<AiStepTrace>,
}

impl StoredEntry {
    fn to_queue_item(&self, recent_items: Vec<String>) -> QueueItem {
        QueueItem {
            id: self.id.clone(),
            scene_id: self.scene_id.clone(),
            scene_title: self.scene_title.clone(),
            text: self.text.clone(),
            intent_hint: self.intent_hint,
            active_draft: self.draft_id.clone(),
            recent_items,
            attempts: self.attempts,
        }
    }

    fn push_step(&mut self, step: AiStepTrace) {
        if self.steps.len() >= MAX_STEPS_PER_ENTRY {
            self.steps.remove(0);
        }
        self.steps.push(step);
    }
}

#[derive(Default)]
pub struct BridgeQueueStore {
    entries: Mutex<Vec<StoredEntry>>,
    watchers: Mutex<HashMap<u64, StreamSink<String>>>,
}

impl BridgeQueueStore {
    pub fn new() -> Self {
        Self::default()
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
        let payload = self.snapshot_json(config);
        let mut guard = self.watchers.lock().expect("ai watchers lock");
        guard.retain(|_, sink| sink.add(payload.clone()).is_ok());
    }

    pub fn add_watcher(&self, id: u64, sink: StreamSink<String>, config: &AiConfigState) {
        let payload = self.snapshot_json(config);
        if sink.add(payload).is_ok() {
            self.watchers.lock().expect("ai watchers lock").insert(id, sink);
        }
    }

    pub fn remove_watcher(&self, id: u64) {
        self.watchers.lock().expect("ai watchers lock").remove(&id);
    }

    pub fn enqueue(
        &self,
        id: String,
        scene_id: String,
        scene_title: Option<String>,
        text: String,
        intent_hint: IntentHint,
        config: &AiConfigState,
    ) -> StoredEntry {
        let entry = StoredEntry {
            id,
            scene_id,
            scene_title,
            text,
            intent_hint,
            status: "pending".to_owned(),
            profile: None,
            draft_id: None,
            summary: None,
            error: None,
            outputs: Vec::new(),
            attempts: 0,
            steps: Vec::new(),
        };
        {
            let mut guard = self.entries.lock().expect("ai entries lock");
            guard.push(entry.clone());
        }
        self.notify_all(config);
        entry
    }

    pub fn apply_worker_event(&self, event: WorkerEvent, config: &AiConfigState) {
        {
            let mut guard = self.entries.lock().expect("ai entries lock");
            match event {
                WorkerEvent::Started {
                    item_id, profile, ..
                } => {
                    if let Some(e) = guard.iter_mut().find(|e| e.id == item_id) {
                        e.status = "processing".to_owned();
                        e.profile = Some(format!("{profile:?}").to_lowercase());
                        e.error = None;
                        e.push_step(AiStepTrace {
                            kind: "start".to_owned(),
                            title: format!("已认领（{} 模式）", e.profile.as_deref().unwrap_or("ingest")),
                            detail: None,
                            ok: Some(true),
                        });
                    }
                }
                WorkerEvent::Agent { item_id, event, .. } => {
                    if let Some(e) = guard.iter_mut().find(|e| e.id == item_id) {
                        match event {
                            AgentEvent::Turn { turn } => e.push_step(AiStepTrace {
                                kind: "turn".to_owned(),
                                title: format!("第 {turn} 轮思考"),
                                detail: None,
                                ok: None,
                            }),
                            AgentEvent::ToolCall {
                                name, arguments, ..
                            } => e.push_step(AiStepTrace {
                                kind: "tool_call".to_owned(),
                                title: format!("调用工具 {name}"),
                                detail: Some(clip_str(&arguments.to_string(), 140)),
                                ok: None,
                            }),
                            AgentEvent::ToolResult {
                                name, ok, output, ..
                            } => e.push_step(AiStepTrace {
                                kind: "tool_result".to_owned(),
                                title: format!("工具 {name} {}", if ok { "成功" } else { "失败" }),
                                detail: Some(clip_str(&output, 140)),
                                ok: Some(ok),
                            }),
                            AgentEvent::Text { text } => {
                                let clean = text.trim();
                                if !clean.is_empty() {
                                    e.push_step(AiStepTrace {
                                        kind: "text".to_owned(),
                                        title: "模型回复".to_owned(),
                                        detail: Some(clip_str(clean, 160)),
                                        ok: Some(true),
                                    });
                                }
                            }
                            AgentEvent::Done {
                                turns,
                                tool_calls,
                                ..
                            } => e.push_step(AiStepTrace {
                                kind: "done".to_owned(),
                                title: format!("执行完成（{turns} 轮，{tool_calls} 次工具调用）"),
                                detail: None,
                                ok: Some(true),
                            }),
                            AgentEvent::Error { message, .. } => e.push_step(AiStepTrace {
                                kind: "error".to_owned(),
                                title: "运行出错".to_owned(),
                                detail: Some(clip_str(&message, 160)),
                                ok: Some(false),
                            }),
                        }
                    }
                }
                WorkerEvent::Finished {
                    item_id, outcome, ..
                } => {
                    if let Some(e) = guard.iter_mut().find(|e| e.id == item_id) {
                        match outcome {
                            ItemOutcome::Applied { outputs, summary } => {
                                e.status = "applied".to_owned();
                                e.outputs = outputs;
                                e.summary = Some(summary);
                            }
                            ItemOutcome::AwaitingReview { draft_id, summary } => {
                                e.status = "awaiting_review".to_owned();
                                e.draft_id = Some(draft_id);
                                e.summary = Some(summary);
                            }
                            ItemOutcome::Retrying { reason } => {
                                e.status = "pending".to_owned();
                                e.error = Some(reason);
                            }
                            ItemOutcome::Failed { reason } => {
                                e.status = "failed".to_owned();
                                e.error = Some(reason);
                            }
                        }
                    }
                }
            }
        }
        self.notify_all(config);
    }

    pub fn update_entry<F>(&self, item_id: &str, f: F, config: &AiConfigState) -> Option<StoredEntry>
    where
        F: FnOnce(&mut StoredEntry),
    {
        let out = {
            let mut guard = self.entries.lock().expect("ai entries lock");
            let entry = guard.iter_mut().find(|e| e.id == item_id)?;
            f(entry);
            Some(entry.clone())
        };
        if out.is_some() {
            self.notify_all(config);
        }
        out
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
        for entry in guard.iter() {
            if entry.status != "pending" {
                continue;
            }
            let recent: Vec<String> = guard
                .iter()
                .filter(|other| other.scene_id == entry.scene_id && other.id != entry.id)
                .rev()
                .take(4)
                .filter_map(|other| {
                    other
                        .summary
                        .clone()
                        .or_else(|| Some(clip_str(&other.text, 60)))
                })
                .collect();
            out.push(entry.to_queue_item(recent));
        }
        Ok(out)
    }

    async fn claim(&self, item_id: &str, _worker_id: &str) -> Result<bool, String> {
        let mut guard = self.entries.lock().expect("ai entries lock");
        let Some(entry) = guard.iter_mut().find(|e| e.id == item_id) else {
            return Ok(false);
        };
        if entry.status != "pending" {
            return Ok(false);
        }
        entry.status = "processing".to_owned();
        Ok(true)
    }

    async fn mark_applied(
        &self,
        item_id: &str,
        outputs: Vec<String>,
        summary: String,
    ) -> Result<(), String> {
        let mut guard = self.entries.lock().expect("ai entries lock");
        if let Some(entry) = guard.iter_mut().find(|e| e.id == item_id) {
            entry.status = "applied".to_owned();
            entry.outputs = outputs;
            entry.summary = Some(summary);
        }
        Ok(())
    }

    async fn mark_awaiting_review(
        &self,
        item_id: &str,
        _worker_id: &str,
        draft_id: String,
        summary: String,
    ) -> Result<(), String> {
        let mut guard = self.entries.lock().expect("ai entries lock");
        if let Some(entry) = guard.iter_mut().find(|e| e.id == item_id) {
            entry.status = "awaiting_review".to_owned();
            entry.draft_id = Some(draft_id);
            entry.summary = Some(summary);
        }
        Ok(())
    }

    async fn mark_retry(&self, item_id: &str, reason: String) -> Result<(), String> {
        let mut guard = self.entries.lock().expect("ai entries lock");
        if let Some(entry) = guard.iter_mut().find(|e| e.id == item_id) {
            entry.status = "pending".to_owned();
            entry.attempts = entry.attempts.saturating_add(1);
            entry.error = Some(reason);
        }
        Ok(())
    }

    async fn mark_failed(&self, item_id: &str, reason: String) -> Result<(), String> {
        let mut guard = self.entries.lock().expect("ai entries lock");
        if let Some(entry) = guard.iter_mut().find(|e| e.id == item_id) {
            entry.status = "failed".to_owned();
            entry.error = Some(reason);
        }
        Ok(())
    }
}

pub struct AiRuntime {
    pub config: Mutex<AiConfigState>,
    pub store: Arc<BridgeQueueStore>,
    next_id: AtomicU64,
    shutdown_tx: Mutex<Option<watch::Sender<bool>>>,
    wakeup: Mutex<Option<Arc<Notify>>>,
}

impl AiRuntime {
    pub fn new() -> Self {
        Self {
            config: Mutex::new(AiConfigState::default()),
            store: Arc::new(BridgeQueueStore::new()),
            next_id: AtomicU64::new(1),
            shutdown_tx: Mutex::new(None),
            wakeup: Mutex::new(None),
        }
    }

    pub fn stop_worker(&self) {
        if let Some(tx) = self.shutdown_tx.lock().expect("shutdown lock").take() {
            let _ = tx.send(true);
        }
        self.wakeup.lock().expect("wakeup lock").take();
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
        let host = Arc::new(LibraryToolHost::new(lib).with_server_name(server_name));
        let (tx, mut rx) = mpsc::channel::<WorkerEvent>(128);
        let worker = SceneQueueWorker::new(
            model,
            host,
            Arc::clone(&self.store) as Arc<dyn QueueStore>,
            WorkerConfig::default(),
        )
        .with_events(tx);

        let wakeup = worker.wakeup_handle();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        *self.shutdown_tx.lock().expect("shutdown lock") = Some(shutdown_tx);
        *self.wakeup.lock().expect("wakeup lock") = Some(Arc::clone(&wakeup));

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
        wakeup.notify_one();
    }

    pub fn enqueue(
        &self,
        scene_id: String,
        scene_title: Option<String>,
        text: String,
        intent_hint: IntentHint,
    ) -> StoredEntry {
        let id = format!("ai_q_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let cfg = self.config.lock().expect("ai config lock").clone();
        let entry = self
            .store
            .enqueue(id, scene_id, scene_title, text, intent_hint, &cfg);
        if let Some(notify) = self.wakeup.lock().expect("wakeup lock").as_ref() {
            notify.notify_one();
        }
        entry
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

        match action {
            "apply" => {
                let draft_id = entry
                    .draft_id
                    .clone()
                    .ok_or_else(|| "entry has no draft_id".to_owned())?;
                let out = library
                    .draft(DraftCommand::Apply {
                        id: draft_id,
                        rebase: true,
                    })
                    .map_err(|e| e.message)?;
                self.store.update_entry(
                    item_id,
                    |e| {
                        e.status = "applied".to_owned();
                        e.summary = Some("草稿已应用到主库".to_owned());
                        e.push_step(AiStepTrace {
                            kind: "done".to_owned(),
                            title: "人工确认并应用草稿".to_owned(),
                            detail: None,
                            ok: Some(true),
                        });
                    },
                    &cfg,
                );
                Ok(out.to_string())
            }
            "discard" => {
                if let Some(draft_id) = entry.draft_id.clone() {
                    let _ = library.draft(DraftCommand::Discard { id: draft_id });
                }
                self.store.update_entry(
                    item_id,
                    |e| {
                        e.status = "dismissed".to_owned();
                        e.push_step(AiStepTrace {
                            kind: "done".to_owned(),
                            title: "已丢弃草稿".to_owned(),
                            detail: None,
                            ok: Some(true),
                        });
                    },
                    &cfg,
                );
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
                        e.text = format!("{}\n\n[用户补充修正] {note}", e.text);
                        e.status = "pending".to_owned();
                        e.error = None;
                        e.push_step(AiStepTrace {
                            kind: "turn".to_owned(),
                            title: format!("用户追加修正：{note}"),
                            detail: None,
                            ok: None,
                        });
                    },
                    &cfg,
                );
                if let Some(notify) = self.wakeup.lock().expect("wakeup lock").as_ref() {
                    notify.notify_one();
                }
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
