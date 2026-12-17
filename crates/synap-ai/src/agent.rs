//! The agent loop: model turn, tool calls, tool results, repeat.
//!
//! The loop is intentionally small and provider-agnostic. It owns no policy
//! about what a write means; it only runs the tools it is given. Changeset
//! review, auto-apply thresholds and credentials belong to the host.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use synap_tools::{specs, ToolHost, ToolSpec};
use tokio::sync::{mpsc, watch};

use crate::error::AiError;
use crate::model::{ChatMessage, ChatModel, ModelError, ModelRequest, ModelUpdate, Usage};

/// Limits and prompt for one run.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// System prompt, usually built by [`crate::prompt::system_prompt`].
    pub system_prompt: String,
    /// Maximum model turns before the run is stopped.
    pub max_turns: usize,
    /// Maximum tool calls across the whole run.
    pub max_tool_calls: usize,
    /// Longest tool result kept in context, in bytes.
    pub max_tool_output_bytes: usize,
    /// Sampling temperature.
    pub temperature: Option<f64>,
    /// Deadline for one model turn.
    pub model_timeout: Duration,
    /// Deadline for one tool call.
    pub tool_timeout: Duration,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            max_turns: 24,
            max_tool_calls: 64,
            max_tool_output_bytes: 32 * 1024,
            temperature: None,
            model_timeout: Duration::from_secs(120),
            tool_timeout: Duration::from_secs(300),
        }
    }
}

/// What happened during a run, in order. Serialized as the trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    /// A model turn started.
    Turn {
        /// One-based turn number.
        turn: usize,
    },
    /// A fragment of visible text as the model streams it. Only streamed
    /// runs emit these, and every fragment precedes the turn's [`Text`].
    ///
    /// [`Text`]: AgentEvent::Text
    TextDelta {
        /// The fragment, exactly as the provider sent it.
        text: String,
    },
    /// Visible text from the model.
    Text {
        /// The text.
        text: String,
    },
    /// The model asked for a tool.
    ToolCall {
        /// Call id.
        id: String,
        /// Tool name.
        name: String,
        /// Arguments as sent by the model.
        arguments: serde_json::Value,
    },
    /// A tool answered.
    ToolResult {
        /// Call id.
        id: String,
        /// Tool name.
        name: String,
        /// Whether the tool failed.
        ok: bool,
        /// Result text, already truncated for context.
        output: String,
    },
    /// The run finished normally.
    Done {
        /// Final visible text.
        text: String,
        /// Turns used.
        turns: usize,
        /// Tool calls used.
        tool_calls: usize,
        /// Prompt tokens.
        input_tokens: u64,
        /// Completion tokens.
        output_tokens: u64,
    },
    /// The run failed after this many turns and calls.
    Error {
        /// Why.
        message: String,
        /// Turns attempted.
        turns: usize,
        /// Tool calls used.
        tool_calls: usize,
        /// Prompt tokens.
        input_tokens: u64,
        /// Completion tokens.
        output_tokens: u64,
    },
}

/// Result of one run, successful or not.
#[derive(Debug, Clone)]
pub struct AgentRun {
    /// What the run did. Valid on failure too, so metrics survive.
    pub outcome: AgentOutcome,
    /// `None` when the model finished; the failure otherwise.
    pub error: Option<AiError>,
}

impl AgentRun {
    /// Convert to the usual `Result`, dropping the partial outcome.
    pub fn into_result(self) -> Result<AgentOutcome, AiError> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self.outcome),
        }
    }
}

/// Result of a completed run.
#[derive(Debug, Clone)]
pub struct AgentOutcome {
    /// Final visible text (possibly partial when the run failed).
    pub text: String,
    /// Turns used.
    pub turns: usize,
    /// Tool calls used.
    pub tool_calls: usize,
    /// Accumulated usage.
    pub usage: Usage,
}

/// One agent: a model, a tool host, and limits.
pub struct Agent {
    model: Arc<dyn ChatModel>,
    host: Arc<dyn ToolHost>,
    config: AgentConfig,
    tools: Vec<ToolSpec>,
    streaming: bool,
}

impl Agent {
    /// Build an agent with the full Synap tool catalog.
    pub fn new(model: Arc<dyn ChatModel>, host: Arc<dyn ToolHost>, config: AgentConfig) -> Self {
        Self {
            model,
            host,
            config,
            tools: specs(),
            streaming: false,
        }
    }

    /// Narrow or replace the catalog the model sees.
    ///
    /// The default is [`specs`], every tool. Evaluation hosts that expose a
    /// smaller surface (the recall session allows reads and one submit tool)
    /// pass their own list; the host still enforces it on dispatch.
    pub fn with_tools(mut self, tools: Vec<ToolSpec>) -> Self {
        self.tools = tools;
        self
    }

    /// Stream visible text from the model as [`AgentEvent::TextDelta`]
    /// events instead of waiting for the whole turn. The final [`Text`]
    /// event still carries the complete reply.
    ///
    /// Off by default: a model without an upstream stream falls back to one
    /// unary request through [`ChatModel::complete_streaming`]'s default.
    ///
    /// [`Text`]: AgentEvent::Text
    #[must_use]
    pub fn with_streaming(mut self) -> Self {
        self.streaming = true;
        self
    }

    /// The tool catalog this agent exposes.
    pub fn tools(&self) -> Vec<ToolSpec> {
        self.tools.clone()
    }

    /// The agent's configuration (prompt, budgets, timeouts).
    #[must_use]
    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    /// Drain one streamed turn, relaying visible fragments as they arrive.
    ///
    /// Errors end the turn with no second request; a stream that stops
    /// without a reply is a provider failure, never a silent success.
    async fn stream_turn(
        &self,
        request: ModelRequest,
        events: &Option<mpsc::Sender<AgentEvent>>,
    ) -> Result<crate::model::ModelReply, ModelError> {
        let mut stream = self.model.complete_streaming(request);
        while let Some(update) = stream.next().await {
            match update? {
                ModelUpdate::Text(text) => {
                    emit(events, AgentEvent::TextDelta { text }).await;
                }
                ModelUpdate::Done(reply) => return Ok(reply),
            }
        }
        Err(ModelError::new("model stream ended without a reply"))
    }

    /// Run a prompt to completion, emitting events as they happen.
    ///
    /// Always returns an [`AgentRun`]: failures still carry turns, tool calls
    /// and token usage, and an `Error` event is emitted before returning.
    pub async fn run_with_events(
        &self,
        prompt: impl Into<String>,
        events: Option<mpsc::Sender<AgentEvent>>,
    ) -> AgentRun {
        let mut messages = vec![
            ChatMessage::system(self.config.system_prompt.clone()),
            ChatMessage::user(prompt),
        ];
        self.run_messages(&mut messages, events, None).await
    }

    /// Continue an existing conversation in place until the model stops,
    /// hits a budget, fails, or `cancel` flips to `true`.
    ///
    /// Callers owning a multi-turn conversation (such as [`crate::AgentSession`])
    /// append the next user turn to `messages` before calling this method.
    pub(crate) async fn run_messages(
        &self,
        messages: &mut Vec<ChatMessage>,
        events: Option<mpsc::Sender<AgentEvent>>,
        mut cancel: Option<watch::Receiver<bool>>,
    ) -> AgentRun {
        let mut usage = Usage::default();
        let mut tool_calls = 0usize;
        let mut text = String::new();

        for turn in 1..=self.config.max_turns {
            if is_cancelled(&cancel) {
                return fail(
                    &events,
                    text,
                    turn - 1,
                    tool_calls,
                    usage,
                    AiError::Cancelled,
                )
                .await;
            }
            emit(&events, AgentEvent::Turn { turn }).await;
            let request = ModelRequest {
                messages: messages.clone(),
                tools: self.tools(),
                temperature: self.config.temperature,
            };
            let completion_fut = tokio::time::timeout(self.config.model_timeout, async {
                if self.streaming {
                    self.stream_turn(request, &events).await
                } else {
                    self.model.complete(request).await
                }
            });
            let completion = match race_cancel(completion_fut, &mut cancel).await {
                Race::Cancelled => {
                    return fail(&events, text, turn, tool_calls, usage, AiError::Cancelled).await;
                }
                Race::Done(res) => res,
            };
            let reply = match completion {
                Err(_) => {
                    return fail(
                        &events,
                        text,
                        turn,
                        tool_calls,
                        usage,
                        AiError::Model(format!(
                            "timed out after {}s",
                            self.config.model_timeout.as_secs()
                        )),
                    )
                    .await;
                }
                Ok(Err(error)) => {
                    return fail(
                        &events,
                        text,
                        turn,
                        tool_calls,
                        usage,
                        AiError::Model(error.to_string()),
                    )
                    .await;
                }
                Ok(Ok(reply)) => reply,
            };
            usage.add(reply.usage);
            if let Some(reply_text) = &reply.text {
                text = reply_text.clone();
                emit(&events, AgentEvent::Text { text: text.clone() }).await;
            }
            // The conversation keeps the projected arguments. The host below
            // still receives the originals from `reply.tool_calls`.
            let mut history_calls = reply.tool_calls.clone();
            for call in &mut history_calls {
                synap_tools::redact::redact_arguments(&call.name, &mut call.arguments);
            }
            messages.push(ChatMessage::Assistant {
                content: reply.text.clone(),
                tool_calls: history_calls,
            });

            if reply.tool_calls.is_empty() {
                emit(
                    &events,
                    AgentEvent::Done {
                        text: text.clone(),
                        turns: turn,
                        tool_calls,
                        input_tokens: usage.input_tokens,
                        output_tokens: usage.output_tokens,
                    },
                )
                .await;
                return AgentRun {
                    outcome: AgentOutcome {
                        text,
                        turns: turn,
                        tool_calls,
                        usage,
                    },
                    error: None,
                };
            }

            for call in reply.tool_calls {
                if is_cancelled(&cancel) {
                    return fail(&events, text, turn, tool_calls, usage, AiError::Cancelled).await;
                }
                tool_calls += 1;
                if tool_calls > self.config.max_tool_calls {
                    return fail(
                        &events,
                        text,
                        turn,
                        tool_calls,
                        usage,
                        AiError::Stopped(format!(
                            "tool call budget ({}) exhausted",
                            self.config.max_tool_calls
                        )),
                    )
                    .await;
                }
                // The trace and the model's own view of the call keep the
                // projected arguments; the host still receives the originals.
                let mut echoed = call.arguments.clone();
                synap_tools::redact::redact_arguments(&call.name, &mut echoed);
                emit(
                    &events,
                    AgentEvent::ToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: echoed,
                    },
                )
                .await;
                if !self.tools.iter().any(|tool| tool.name == call.name) {
                    return fail(
                        &events,
                        text,
                        turn,
                        tool_calls,
                        usage,
                        AiError::Stopped(format!("unavailable tool: {}", call.name)),
                    )
                    .await;
                }
                let dispatch_fut = tokio::time::timeout(
                    self.config.tool_timeout,
                    self.host.dispatch(&call.name, call.arguments),
                );
                let dispatched = match race_cancel(dispatch_fut, &mut cancel).await {
                    Race::Cancelled => {
                        return fail(&events, text, turn, tool_calls, usage, AiError::Cancelled)
                            .await;
                    }
                    Race::Done(res) => res,
                };
                let (content, ok) = match dispatched {
                    Err(_) => (
                        format!(
                            "tool `{}` timed out after {}s",
                            call.name,
                            self.config.tool_timeout.as_secs()
                        ),
                        false,
                    ),
                    Ok(Err(error)) => (
                        truncate(&error.message, self.config.max_tool_output_bytes),
                        false,
                    ),
                    Ok(Ok(value)) => (
                        truncate(
                            &synap_tools::value_preview(&value),
                            self.config.max_tool_output_bytes,
                        ),
                        true,
                    ),
                };
                emit(
                    &events,
                    AgentEvent::ToolResult {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        ok,
                        output: content.clone(),
                    },
                )
                .await;
                messages.push(ChatMessage::Tool {
                    call_id: call.id,
                    name: call.name,
                    content,
                    is_error: !ok,
                });
            }
        }

        fail(
            &events,
            text,
            self.config.max_turns,
            tool_calls,
            usage,
            AiError::Stopped(format!("turn budget ({}) exhausted", self.config.max_turns)),
        )
        .await
    }

    /// Run without an event stream.
    pub async fn run(&self, prompt: impl Into<String>) -> Result<AgentOutcome, AiError> {
        self.run_with_events(prompt, None).await.into_result()
    }
}

enum Race<T> {
    Done(T),
    Cancelled,
}

fn is_cancelled(cancel: &Option<watch::Receiver<bool>>) -> bool {
    cancel.as_ref().is_some_and(|rx| *rx.borrow())
}

async fn race_cancel<F, T>(fut: F, cancel: &mut Option<watch::Receiver<bool>>) -> Race<T>
where
    F: std::future::Future<Output = T>,
{
    let Some(rx) = cancel.as_mut() else {
        return Race::Done(fut.await);
    };
    if *rx.borrow() {
        return Race::Cancelled;
    }
    tokio::select! {
        biased;
        _ = wait_cancelled(rx) => Race::Cancelled,
        result = fut => Race::Done(result),
    }
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            // Sender dropped without cancelling: never resolve so `fut` wins.
            std::future::pending::<()>().await;
        }
    }
}

async fn fail(
    events: &Option<mpsc::Sender<AgentEvent>>,
    text: String,
    turns: usize,
    tool_calls: usize,
    usage: Usage,
    error: AiError,
) -> AgentRun {
    emit(
        events,
        AgentEvent::Error {
            message: error.to_string(),
            turns,
            tool_calls,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
        },
    )
    .await;
    AgentRun {
        outcome: AgentOutcome {
            text,
            turns,
            tool_calls,
            usage,
        },
        error: Some(error),
    }
}

async fn emit(events: &Option<mpsc::Sender<AgentEvent>>, event: AgentEvent) {
    if let Some(events) = events {
        let _ = events.send(event).await;
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut cut = limit;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}… [truncated {} bytes]", &text[..cut], text.len() - cut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelError, ModelReply, ModelStream, ModelUpdate};
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use synap_tools::{
        AttachArgs, CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError,
    };

    struct Scripted {
        replies: Mutex<VecDeque<ModelReply>>,
        requests: Mutex<Vec<ModelRequest>>,
        delay: Duration,
    }

    impl Scripted {
        fn new(replies: Vec<ModelReply>) -> Self {
            Self {
                replies: Mutex::new(VecDeque::from(replies)),
                requests: Mutex::new(Vec::new()),
                delay: Duration::ZERO,
            }
        }
    }

    #[async_trait]
    impl ChatModel for Scripted {
        async fn complete(
            &self,
            request: ModelRequest,
        ) -> Result<ModelReply, crate::model::ModelError> {
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            self.requests.lock().unwrap().push(request);
            Ok(self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("scripted reply"))
        }

        fn name(&self) -> &str {
            "scripted"
        }
    }

    struct Streaming {
        deltas: Vec<String>,
        reply: ModelReply,
        requests: Mutex<usize>,
    }

    #[async_trait]
    impl ChatModel for Streaming {
        async fn complete(&self, _: ModelRequest) -> Result<ModelReply, ModelError> {
            panic!("a streamed run must not fall back to a second request");
        }

        fn complete_streaming<'a>(&'a self, _: ModelRequest) -> ModelStream<'a> {
            *self.requests.lock().unwrap() += 1;
            let updates: Vec<Result<ModelUpdate, ModelError>> = self
                .deltas
                .clone()
                .into_iter()
                .map(|text| Ok(ModelUpdate::Text(text)))
                .chain(std::iter::once(Ok(ModelUpdate::Done(self.reply.clone()))))
                .collect();
            Box::pin(futures::stream::iter(updates))
        }

        fn name(&self) -> &str {
            "streaming"
        }
    }

    struct BrokenStream {
        calls: Mutex<usize>,
    }

    #[async_trait]
    impl ChatModel for BrokenStream {
        async fn complete(&self, _: ModelRequest) -> Result<ModelReply, ModelError> {
            panic!("a failed stream must not retry the request");
        }

        fn complete_streaming<'a>(&'a self, _: ModelRequest) -> ModelStream<'a> {
            *self.calls.lock().unwrap() += 1;
            let updates: [Result<ModelUpdate, ModelError>; 2] = [
                Ok(ModelUpdate::Text("partial".to_owned())),
                Err(ModelError::new("upstream broke")),
            ];
            Box::pin(futures::stream::iter(updates))
        }

        fn name(&self) -> &str {
            "broken"
        }
    }

    struct SlowStream;

    #[async_trait]
    impl ChatModel for SlowStream {
        async fn complete(&self, _: ModelRequest) -> Result<ModelReply, ModelError> {
            Ok(reply(Some("late"), Vec::new()))
        }

        fn complete_streaming<'a>(&'a self, _: ModelRequest) -> ModelStream<'a> {
            Box::pin(futures::stream::once(async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok::<ModelUpdate, ModelError>(ModelUpdate::Done(reply(Some("late"), Vec::new())))
            }))
        }

        fn name(&self) -> &str {
            "slow"
        }
    }

    #[derive(Default)]
    struct Host {
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ToolHost for Host {
        async fn status(&self) -> Result<serde_json::Value, ToolError> {
            self.calls.lock().unwrap().push("status".to_owned());
            Ok(serde_json::json!({"ok": true}))
        }
        async fn describe(&self) -> Result<serde_json::Value, ToolError> {
            self.calls.lock().unwrap().push("describe".to_owned());
            Ok(serde_json::json!({"schemas": []}))
        }
        async fn query(&self, _: QueryArgs) -> Result<serde_json::Value, ToolError> {
            self.calls.lock().unwrap().push("query".to_owned());
            Err(ToolError::new("no such projection"))
        }
        async fn get(&self, _: GetArgs) -> Result<serde_json::Value, ToolError> {
            self.calls.lock().unwrap().push("get".to_owned());
            Ok(serde_json::json!({}))
        }
        async fn construct(&self, _: ConstructArgs) -> Result<serde_json::Value, ToolError> {
            self.calls.lock().unwrap().push("construct".to_owned());
            Ok(serde_json::json!({"id": "e"}))
        }
        async fn attach(&self, _: AttachArgs) -> Result<serde_json::Value, ToolError> {
            self.calls.lock().unwrap().push("attach".to_owned());
            Ok(serde_json::json!({"id": "e-attached"}))
        }
        async fn call(&self, _: CallArgs) -> Result<serde_json::Value, ToolError> {
            self.calls.lock().unwrap().push("call".to_owned());
            Ok(serde_json::json!({"ok": true}))
        }
        async fn plugin(&self, _: PluginArgs) -> Result<serde_json::Value, ToolError> {
            self.calls.lock().unwrap().push("plugin".to_owned());
            Ok(serde_json::json!({"ok": true}))
        }
    }

    fn call(id: &str, name: &str, arguments: serde_json::Value) -> crate::model::ModelToolCall {
        crate::model::ModelToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments,
        }
    }

    fn reply(text: Option<&str>, tool_calls: Vec<crate::model::ModelToolCall>) -> ModelReply {
        ModelReply {
            text: text.map(str::to_owned),
            tool_calls,
            usage: Usage::default(),
        }
    }

    #[tokio::test]
    async fn runs_tool_calls_until_the_model_stops() {
        let model = Arc::new(Scripted::new(vec![
            reply(None, vec![call("1", "describe", serde_json::json!({}))]),
            reply(Some("done"), Vec::new()),
        ]));
        let host = Arc::new(Host::default());
        let agent = Agent::new(model.clone(), host.clone(), AgentConfig::default());
        let outcome = agent.run("hello").await.expect("run");
        assert_eq!(outcome.text, "done");
        assert_eq!(outcome.turns, 2);
        assert_eq!(outcome.tool_calls, 1);
        assert_eq!(*host.calls.lock().unwrap(), vec!["describe"]);
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].tools.len(), 10);
        assert!(matches!(
            requests[1].messages.last(),
            Some(ChatMessage::Tool {
                is_error: false,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn with_tools_replaces_the_catalog() {
        let model = Arc::new(Scripted::new(vec![reply(Some("done"), Vec::new())]));
        let agent = Agent::new(
            model.clone(),
            Arc::new(Host::default()),
            AgentConfig::default(),
        )
        .with_tools(vec![ToolSpec {
            name: "lookup".to_owned(),
            description: "look one thing up".to_owned(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
        }]);
        let outcome = agent.run("hello").await.expect("run");
        assert_eq!(outcome.text, "done");
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].tools.len(), 1);
        assert_eq!(requests[0].tools[0].name, "lookup");
    }

    #[tokio::test]
    async fn tool_errors_go_back_to_the_model_instead_of_aborting() {
        let model = Arc::new(Scripted::new(vec![
            reply(
                None,
                vec![call("1", "query", serde_json::json!({"projection": "x"}))],
            ),
            reply(Some("recovered"), Vec::new()),
        ]));
        let agent = Agent::new(
            model.clone(),
            Arc::new(Host::default()),
            AgentConfig::default(),
        );
        let outcome = agent.run("hello").await.expect("run");
        assert_eq!(outcome.text, "recovered");
        let requests = model.requests.lock().unwrap();
        assert!(matches!(
            requests[1].messages.last(),
            Some(ChatMessage::Tool { is_error: true, .. })
        ));
    }

    #[tokio::test]
    async fn invalid_json_arguments_are_reported_without_echoing_them() {
        let model = Arc::new(Scripted::new(vec![
            reply(
                None,
                vec![call(
                    "1",
                    "query",
                    serde_json::Value::String("{bad".to_owned()),
                )],
            ),
            reply(Some("fixed"), Vec::new()),
        ]));
        let agent = Agent::new(
            model.clone(),
            Arc::new(Host::default()),
            AgentConfig::default(),
        );
        let outcome = agent.run("hello").await.expect("run");
        assert_eq!(outcome.text, "fixed");
        let requests = model.requests.lock().unwrap();
        match requests[1].messages.last() {
            Some(ChatMessage::Tool {
                content, is_error, ..
            }) => {
                assert!(is_error);
                assert!(content.contains("not valid JSON"), "{content}");
                // The raw text is caller data; it must not come back through
                // the tool message or the trace.
                assert!(!content.contains("{bad"), "{content}");
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }

    #[tokio::test]
    async fn no_arg_tools_reject_arguments() {
        let model = Arc::new(Scripted::new(vec![
            reply(None, vec![call("1", "status", serde_json::json!({"x": 1}))]),
            reply(Some("fixed"), Vec::new()),
        ]));
        let agent = Agent::new(
            model.clone(),
            Arc::new(Host::default()),
            AgentConfig::default(),
        );
        let outcome = agent.run("hello").await.expect("run");
        assert_eq!(outcome.text, "fixed");
        let requests = model.requests.lock().unwrap();
        match requests[1].messages.last() {
            Some(ChatMessage::Tool {
                content, is_error, ..
            }) => {
                assert!(is_error);
                assert!(content.contains("takes no arguments"), "{content}");
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }

    #[tokio::test]
    async fn failed_runs_keep_their_metrics() {
        let model = Arc::new(Scripted::new(vec![reply(
            None,
            vec![call("1", "describe", serde_json::json!({}))],
        )]));
        let agent = Agent::new(
            model,
            Arc::new(Host::default()),
            AgentConfig {
                max_turns: 1,
                ..AgentConfig::default()
            },
        );
        let (tx, mut rx) = mpsc::channel(32);
        let report = agent.run_with_events("hello", Some(tx)).await;
        assert!(report.error.is_some());
        assert_eq!(report.outcome.turns, 1);
        assert_eq!(report.outcome.tool_calls, 1);
        let mut saw_error = false;
        while let Some(event) = rx.recv().await {
            if let AgentEvent::Error {
                tool_calls, turns, ..
            } = event
            {
                assert_eq!(turns, 1);
                assert_eq!(tool_calls, 1);
                saw_error = true;
            }
        }
        assert!(saw_error, "failure must be in the trace");
    }

    #[tokio::test]
    async fn streaming_emits_fragments_before_the_full_text() {
        let model = Arc::new(Streaming {
            deltas: vec!["你".to_owned(), "好".to_owned()],
            reply: reply(Some("你好"), Vec::new()),
            requests: Mutex::new(0),
        });
        let agent = Agent::new(
            model.clone(),
            Arc::new(Host::default()),
            AgentConfig::default(),
        )
        .with_streaming();
        let (tx, mut rx) = mpsc::channel(32);
        let report = agent.run_with_events("hello", Some(tx)).await;
        assert_eq!(report.outcome.text, "你好");
        assert!(report.error.is_none());
        assert_eq!(*model.requests.lock().unwrap(), 1);

        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        let deltas: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(deltas, vec!["你", "好"]);
        let first_text = events
            .iter()
            .enumerate()
            .find_map(|(index, event)| matches!(event, AgentEvent::Text { .. }).then_some(index))
            .expect("full text event");
        let last_delta = events
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, event)| {
                matches!(event, AgentEvent::TextDelta { .. }).then_some(index)
            })
            .expect("delta events");
        assert!(last_delta < first_text, "deltas must precede the full text");
    }

    #[tokio::test]
    async fn a_failed_stream_does_not_send_a_second_request() {
        let model = Arc::new(BrokenStream {
            calls: Mutex::new(0),
        });
        let agent = Agent::new(
            model.clone(),
            Arc::new(Host::default()),
            AgentConfig::default(),
        )
        .with_streaming();
        let report = agent.run_with_events("hello", None).await;
        assert!(report.error.is_some());
        assert_eq!(report.outcome.text, "");
        assert_eq!(*model.calls.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn a_slow_stream_shares_the_model_timeout() {
        let agent = Agent::new(
            Arc::new(SlowStream),
            Arc::new(Host::default()),
            AgentConfig {
                model_timeout: Duration::from_millis(5),
                ..AgentConfig::default()
            },
        )
        .with_streaming();
        let report = agent.run_with_events("hello", None).await;
        assert_eq!(report.outcome.turns, 1);
        assert!(report.error.is_some());
    }

    #[tokio::test]
    async fn plain_runs_emit_no_text_deltas() {
        let model = Arc::new(Scripted::new(vec![reply(Some("done"), Vec::new())]));
        let agent = Agent::new(model, Arc::new(Host::default()), AgentConfig::default());
        let (tx, mut rx) = mpsc::channel(32);
        let _ = agent.run_with_events("hello", Some(tx)).await;
        while let Some(event) = rx.recv().await {
            assert!(!matches!(event, AgentEvent::TextDelta { .. }));
        }
    }

    #[tokio::test]
    async fn a_write_tool_outside_the_catalog_is_never_dispatched() {
        let model = Arc::new(Scripted::new(vec![reply(
            None,
            vec![call("1", "construct", serde_json::json!({}))],
        )]));
        let host = Arc::new(Host::default());
        let agent =
            Agent::new(model, host.clone(), AgentConfig::default()).with_tools(vec![ToolSpec {
                name: "query".to_owned(),
                description: "read one projection".to_owned(),
                parameters: serde_json::json!({"type": "object", "properties": {}}),
            }]);
        let report = agent.run_with_events("hello", None).await;
        assert!(report.error.is_some());
        assert!(
            host.calls.lock().unwrap().is_empty(),
            "a write call the catalog does not expose must not reach the host"
        );
    }

    #[tokio::test]
    async fn a_hung_model_times_out_as_a_failed_run() {
        let mut model = Scripted::new(vec![reply(Some("late"), Vec::new())]);
        model.delay = Duration::from_millis(50);
        let agent = Agent::new(
            Arc::new(model),
            Arc::new(Host::default()),
            AgentConfig {
                model_timeout: Duration::from_millis(5),
                ..AgentConfig::default()
            },
        );
        let report = agent.run_with_events("hello", None).await;
        assert!(report.error.is_some());
        assert_eq!(report.outcome.turns, 1);
    }

    #[test]
    fn truncation_respects_utf8_boundaries() {
        let text = "记忆库";
        let cut = truncate(text, 4);
        assert!(cut.starts_with('记'));
        assert!(cut.contains("truncated"));
    }
}
