//! Multi-turn, sticky-draft conversation state over [`Agent`].
//!
//! [`Agent::run_with_events`] is one-shot for evaluation tasks. Interactive
//! scene terminals and review follow-ups (docs/013 §三.3) need to preserve
//! message history, track a sticky draft across revisions, and stop cleanly
//! when the user cancels.

use tokio::sync::{mpsc, watch};

use crate::agent::{Agent, AgentEvent, AgentRun};
use crate::model::{ChatMessage, Usage};

/// Stateful multi-turn session wrapping an [`Agent`].
pub struct AgentSession {
    agent: Agent,
    messages: Vec<ChatMessage>,
    active_draft: Option<String>,
    total_turns: usize,
    total_tool_calls: usize,
    total_usage: Usage,
}

impl AgentSession {
    /// Start a new session seeded with the agent's configured system prompt.
    #[must_use]
    pub fn new(agent: Agent) -> Self {
        let system = ChatMessage::system(agent.config().system_prompt.clone());
        Self {
            agent,
            messages: vec![system],
            active_draft: None,
            total_turns: 0,
            total_tool_calls: 0,
            total_usage: Usage::default(),
        }
    }

    /// Resume a session from previously saved messages.
    ///
    /// If `messages` is empty, the agent's configured system prompt is inserted
    /// as the first message.
    #[must_use]
    pub fn from_messages(agent: Agent, mut messages: Vec<ChatMessage>) -> Self {
        if messages.is_empty() {
            messages.push(ChatMessage::system(agent.config().system_prompt.clone()));
        }
        Self {
            agent,
            messages,
            active_draft: None,
            total_turns: 0,
            total_tool_calls: 0,
            total_usage: Usage::default(),
        }
    }

    /// Attach or clear the sticky draft id associated with this session.
    pub fn set_active_draft(&mut self, draft_id: Option<String>) {
        self.active_draft = draft_id;
    }

    /// The sticky draft id associated with this session, if any.
    #[must_use]
    pub fn active_draft(&self) -> Option<&str> {
        self.active_draft.as_deref()
    }

    /// Full conversation history (including system, user, assistant and tool
    /// messages), suitable for serialization and later resumption.
    #[must_use]
    pub fn messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    /// Cumulative model turns across all [`Self::send`] calls.
    #[must_use]
    pub fn total_turns(&self) -> usize {
        self.total_turns
    }

    /// Cumulative tool calls across all [`Self::send`] calls.
    #[must_use]
    pub fn total_tool_calls(&self) -> usize {
        self.total_tool_calls
    }

    /// Cumulative token usage across all [`Self::send`] calls.
    #[must_use]
    pub fn total_usage(&self) -> Usage {
        self.total_usage
    }

    /// Send one user message and run until the model stops.
    pub async fn send(
        &mut self,
        user_message: impl Into<String>,
        events: Option<mpsc::Sender<AgentEvent>>,
    ) -> AgentRun {
        self.send_inner(user_message.into(), events, None).await
    }

    /// Send one user message with a cooperative cancellation channel.
    ///
    /// Flipping `cancel` to `true` stops the active model or tool await,
    /// emits an [`AgentEvent::Error`], and returns an [`AgentRun`] with
    /// [`crate::AiError::Cancelled`] while keeping prior history intact.
    pub async fn send_cancellable(
        &mut self,
        user_message: impl Into<String>,
        events: Option<mpsc::Sender<AgentEvent>>,
        cancel: watch::Receiver<bool>,
    ) -> AgentRun {
        self.send_inner(user_message.into(), events, Some(cancel))
            .await
    }

    async fn send_inner(
        &mut self,
        user_message: String,
        events: Option<mpsc::Sender<AgentEvent>>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> AgentRun {
        self.messages.push(ChatMessage::user(user_message));
        let run = self
            .agent
            .run_messages(&mut self.messages, events, cancel)
            .await;
        self.total_turns += run.outcome.turns;
        self.total_tool_calls += run.outcome.tool_calls;
        self.total_usage.add(run.outcome.usage);
        run
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use serde_json::{json, Value};
    use synap_tools::{
        AttachArgs, CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError, ToolHost,
    };

    use crate::agent::AgentConfig;
    use crate::error::AiError;
    use crate::model::{ChatModel, ModelError, ModelReply, ModelRequest};

    struct ScriptedModel {
        replies: Mutex<VecDeque<ModelReply>>,
        seen_counts: Mutex<Vec<usize>>,
        delay: Duration,
    }

    impl ScriptedModel {
        fn new(replies: Vec<ModelReply>, delay: Duration) -> Self {
            Self {
                replies: Mutex::new(VecDeque::from(replies)),
                seen_counts: Mutex::new(Vec::new()),
                delay,
            }
        }
    }

    #[async_trait]
    impl ChatModel for ScriptedModel {
        async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelError> {
            self.seen_counts
                .lock()
                .expect("lock poisoned")
                .push(request.messages.len());
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            Ok(self
                .replies
                .lock()
                .expect("lock poisoned")
                .pop_front()
                .expect("scripted reply"))
        }

        fn name(&self) -> &str {
            "scripted"
        }
    }

    struct DummyHost;

    #[async_trait]
    impl ToolHost for DummyHost {
        async fn status(&self) -> Result<Value, ToolError> {
            Ok(json!({}))
        }
        async fn describe(&self) -> Result<Value, ToolError> {
            Ok(json!({}))
        }
        async fn query(&self, _: QueryArgs) -> Result<Value, ToolError> {
            Ok(json!([]))
        }
        async fn get(&self, _: GetArgs) -> Result<Value, ToolError> {
            Ok(json!({}))
        }
        async fn construct(&self, _: ConstructArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": "e1" }))
        }
        async fn attach(&self, _: AttachArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": "e1-attached" }))
        }
        async fn call(&self, _: CallArgs) -> Result<Value, ToolError> {
            Ok(json!({ "id": "e1" }))
        }
        async fn plugin(&self, _: PluginArgs) -> Result<Value, ToolError> {
            Ok(json!({ "ok": true }))
        }
    }

    #[tokio::test]
    async fn preserves_history_and_accumulates_usage_across_turns() {
        let model = Arc::new(ScriptedModel::new(
            vec![
                ModelReply {
                    text: Some("draft ready".to_owned()),
                    tool_calls: Vec::new(),
                    usage: Usage {
                        input_tokens: 10,
                        output_tokens: 5,
                    },
                },
                ModelReply {
                    text: Some("added rest_seconds".to_owned()),
                    tool_calls: Vec::new(),
                    usage: Usage {
                        input_tokens: 20,
                        output_tokens: 8,
                    },
                },
            ],
            Duration::ZERO,
        ));
        let agent = Agent::new(model.clone(), Arc::new(DummyHost), AgentConfig::default());
        let mut session = AgentSession::new(agent);
        session.set_active_draft(Some("d1".to_owned()));

        let first = session.send("create gym tracker", None).await;
        assert!(first.error.is_none());
        assert_eq!(first.outcome.text, "draft ready");

        let second = session.send("also add rest_seconds", None).await;
        assert!(second.error.is_none());
        assert_eq!(second.outcome.text, "added rest_seconds");

        // Turn 1 sees [System, User1]; Turn 2 sees [System, User1, Assistant1, User2].
        assert_eq!(
            *model.seen_counts.lock().expect("lock poisoned"),
            vec![2, 4]
        );
        assert_eq!(session.messages().len(), 5);
        assert_eq!(session.active_draft(), Some("d1"));
        assert_eq!(session.total_turns(), 2);
        assert_eq!(session.total_usage().total(), 43);
    }

    #[tokio::test]
    async fn cancellation_stops_in_flight_model_turn() {
        let model = Arc::new(ScriptedModel::new(
            vec![ModelReply {
                text: Some("too late".to_owned()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            }],
            Duration::from_secs(10),
        ));
        let agent = Agent::new(model, Arc::new(DummyHost), AgentConfig::default());
        let mut session = AgentSession::new(agent);
        let (tx, rx) = watch::channel(false);

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = tx.send(true);
        });

        let run = session.send_cancellable("slow task", None, rx).await;
        assert!(matches!(run.error, Some(AiError::Cancelled)));
        assert_eq!(run.outcome.turns, 1);
    }
}
