//! The agent loop: model turn, tool calls, tool results, repeat.
//!
//! The loop is intentionally small and provider-agnostic. It owns no policy
//! about what a write means; it only runs the tools it is given. Changeset
//! review, auto-apply thresholds and credentials belong to the host.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use synap_tools::{specs, ToolHost, ToolSpec};
use tokio::sync::mpsc;

use crate::error::AiError;
use crate::model::{ChatMessage, ChatModel, ModelReply, ModelRequest, Usage};

/// Limits and prompt for one run.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// System prompt, usually built from `describe` plus host instructions.
    pub system_prompt: String,
    /// Maximum model turns before the run is stopped.
    pub max_turns: usize,
    /// Maximum tool calls across the whole run.
    pub max_tool_calls: usize,
    /// Longest tool result kept in context, in bytes.
    pub max_tool_output_bytes: usize,
    /// Sampling temperature.
    pub temperature: Option<f64>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            max_turns: 24,
            max_tool_calls: 64,
            max_tool_output_bytes: 32 * 1024,
            temperature: None,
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
    /// The run failed.
    Error {
        /// Why.
        message: String,
    },
}

/// Result of a completed run.
#[derive(Debug, Clone)]
pub struct AgentOutcome {
    /// Final visible text.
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
}

impl Agent {
    /// Build an agent.
    pub fn new(model: Arc<dyn ChatModel>, host: Arc<dyn ToolHost>, config: AgentConfig) -> Self {
        Self {
            model,
            host,
            config,
        }
    }

    /// The tool catalog this agent exposes.
    pub fn tools(&self) -> Vec<ToolSpec> {
        specs()
    }

    /// Run a prompt to completion, emitting events as they happen.
    pub async fn run_with_events(
        &self,
        prompt: impl Into<String>,
        events: Option<mpsc::Sender<AgentEvent>>,
    ) -> Result<AgentOutcome, AiError> {
        let mut messages = vec![
            ChatMessage::system(self.config.system_prompt.clone()),
            ChatMessage::user(prompt),
        ];
        let mut usage = Usage::default();
        let mut tool_calls = 0usize;

        for turn in 1..=self.config.max_turns {
            emit(&events, AgentEvent::Turn { turn }).await;
            let reply = match self
                .model
                .complete(ModelRequest {
                    messages: messages.clone(),
                    tools: self.tools(),
                    temperature: self.config.temperature,
                })
                .await
            {
                Ok(reply) => reply,
                Err(error) => {
                    let error = AiError::Model(error.to_string());
                    emit(
                        &events,
                        AgentEvent::Error {
                            message: error.to_string(),
                        },
                    )
                    .await;
                    return Err(error);
                }
            };
            usage.add(reply.usage);
            self.record_reply(&mut messages, &reply, &events).await;

            if reply.tool_calls.is_empty() {
                let text = reply.text.unwrap_or_default();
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
                return Ok(AgentOutcome {
                    text,
                    turns: turn,
                    tool_calls,
                    usage,
                });
            }

            for call in reply.tool_calls {
                tool_calls += 1;
                if tool_calls > self.config.max_tool_calls {
                    let error = AiError::Stopped(format!(
                        "tool call budget ({}) exhausted",
                        self.config.max_tool_calls
                    ));
                    emit(
                        &events,
                        AgentEvent::Error {
                            message: error.to_string(),
                        },
                    )
                    .await;
                    return Err(error);
                }
                emit(
                    &events,
                    AgentEvent::ToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    },
                )
                .await;
                let (content, ok) = match self.host.dispatch(&call.name, call.arguments).await {
                    Ok(value) => (
                        truncate(
                            &synap_tools::value_preview(&value),
                            self.config.max_tool_output_bytes,
                        ),
                        true,
                    ),
                    Err(error) => (
                        truncate(&error.message, self.config.max_tool_output_bytes),
                        false,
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

        let error = AiError::Stopped(format!("turn budget ({}) exhausted", self.config.max_turns));
        emit(
            &events,
            AgentEvent::Error {
                message: error.to_string(),
            },
        )
        .await;
        Err(error)
    }

    /// Run without an event stream.
    pub async fn run(&self, prompt: impl Into<String>) -> Result<AgentOutcome, AiError> {
        self.run_with_events(prompt, None).await
    }

    async fn record_reply(
        &self,
        messages: &mut Vec<ChatMessage>,
        reply: &ModelReply,
        events: &Option<mpsc::Sender<AgentEvent>>,
    ) {
        if let Some(text) = &reply.text {
            emit(events, AgentEvent::Text { text: text.clone() }).await;
        }
        messages.push(ChatMessage::Assistant {
            content: reply.text.clone(),
            tool_calls: reply.tool_calls.clone(),
        });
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
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use synap_tools::{CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs, ToolError};

    struct Scripted {
        replies: Mutex<VecDeque<ModelReply>>,
        requests: Mutex<Vec<ModelRequest>>,
    }

    #[async_trait]
    impl ChatModel for Scripted {
        async fn complete(
            &self,
            request: ModelRequest,
        ) -> Result<ModelReply, crate::model::ModelError> {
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

    #[tokio::test]
    async fn runs_tool_calls_until_the_model_stops() {
        let model = Arc::new(Scripted {
            replies: Mutex::new(VecDeque::from(vec![
                ModelReply {
                    text: None,
                    tool_calls: vec![call("1", "describe", serde_json::json!({}))],
                    usage: Usage::default(),
                },
                ModelReply {
                    text: Some("done".to_owned()),
                    tool_calls: Vec::new(),
                    usage: Usage::default(),
                },
            ])),
            requests: Mutex::new(Vec::new()),
        });
        let host = Arc::new(Host::default());
        let agent = Agent::new(model.clone(), host.clone(), AgentConfig::default());
        let outcome = agent.run("hello").await.expect("run");
        assert_eq!(outcome.text, "done");
        assert_eq!(outcome.turns, 2);
        assert_eq!(outcome.tool_calls, 1);
        assert_eq!(*host.calls.lock().unwrap(), vec!["describe"]);
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].tools.len(), 7);
        assert!(matches!(
            requests[1].messages.last(),
            Some(ChatMessage::Tool {
                is_error: false,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn tool_errors_go_back_to_the_model_instead_of_aborting() {
        let model = Arc::new(Scripted {
            replies: Mutex::new(VecDeque::from(vec![
                ModelReply {
                    text: None,
                    tool_calls: vec![call("1", "query", serde_json::json!({"projection": "x"}))],
                    usage: Usage::default(),
                },
                ModelReply {
                    text: Some("recovered".to_owned()),
                    tool_calls: Vec::new(),
                    usage: Usage::default(),
                },
            ])),
            requests: Mutex::new(Vec::new()),
        });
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

    #[test]
    fn truncation_respects_utf8_boundaries() {
        let text = "记忆库";
        let cut = truncate(text, 4);
        assert!(cut.starts_with('记'));
        assert!(cut.contains("truncated"));
    }
}
