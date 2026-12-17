//! Rig-backed model. Only this module knows about Rig; the rest of the crate
//! speaks `ChatModel`.
//!
//! Pinned to `rig-core` 0.44 because the workspace toolchain is
//! `nightly-2026-02-28` (1.95). Newer Rig releases require a newer compiler.

use async_trait::async_trait;
use futures::StreamExt;
use rig_core::completion::message::{CallId, ToolName, ToolResult, ToolResultContent, UserContent};
use rig_core::completion::{
    AssistantContent, AssistantMessage, CompletionRequest, CompletionResponse, Message,
    ToolDefinition,
};
use rig_core::driver::Model as RigHandle;
use rig_core::providers::openai::{wire::Chat, OpenAIConfig};
use rig_core::streaming::{Item, StreamEvent};
use serde_json::Value;

use crate::model::{
    ChatMessage, ChatModel, ModelError, ModelReply, ModelRequest, ModelStream, ModelUpdate, Usage,
};

/// OpenAI-compatible model on the shared Rig HTTP transport.
pub struct RigModel {
    handle: RigHandle<Chat>,
    name: String,
}

impl std::fmt::Debug for RigModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RigModel")
            .field("name", &self.name)
            .finish()
    }
}

impl RigModel {
    /// A model at `base_url` (or the provider default) with `api_key`.
    pub fn openai_compatible(
        api_key: impl Into<String>,
        base_url: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        let model = model.into();
        let mut config = OpenAIConfig::new(api_key.into());
        if let Some(base_url) = base_url {
            config = config.with_base_url(base_url);
        }
        let handle = config.client().chat(model.clone());
        Self {
            handle,
            name: format!("openai-compatible/{model}"),
        }
    }
}

#[async_trait]
impl ChatModel for RigModel {
    async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelError> {
        let response = self
            .handle
            .call(to_rig_request(&request)?)
            .await
            .map_err(|error| ModelError::new(error.to_string()))?;
        Ok(reply_from_response(response))
    }

    /// Stream the provider's own deltas: one request, one stream. Text
    /// fragments are relayed as they arrive; tool calls and usage come from
    /// the response the same stream folds at its end.
    fn complete_streaming<'a>(&'a self, request: ModelRequest) -> ModelStream<'a> {
        let rig_request = match to_rig_request(&request) {
            Ok(rig_request) => rig_request,
            Err(error) => {
                return Box::pin(futures::stream::once(async move {
                    Err::<ModelUpdate, ModelError>(error)
                }));
            }
        };
        let stream = match self.handle.stream(rig_request) {
            Ok(stream) => stream,
            Err(error) => {
                let error = ModelError::new(error.to_string());
                return Box::pin(futures::stream::once(async move {
                    Err::<ModelUpdate, ModelError>(error)
                }));
            }
        };
        Box::pin(futures::stream::unfold(
            StreamState::Reading(Box::new(stream)),
            |state| async move {
                let StreamState::Reading(mut stream) = state else {
                    return None;
                };
                loop {
                    let item = stream.next().await;
                    match item {
                        Some(Ok(Item::Event(StreamEvent::Text { text, .. })))
                            if !text.is_empty() =>
                        {
                            return Some((
                                Ok(ModelUpdate::Text(text)),
                                StreamState::Reading(stream),
                            ));
                        }
                        Some(Ok(_)) => {}
                        Some(Err(error)) => {
                            let error = ModelError::new(error.to_string());
                            return Some((Err(error), StreamState::Done));
                        }
                        None => {
                            let reply = stream
                                .finish()
                                .await
                                .map(reply_from_response)
                                .map(ModelUpdate::Done)
                                .map_err(|error| ModelError::new(error.to_string()));
                            return Some((reply, StreamState::Done));
                        }
                    }
                }
            },
        ))
    }

    fn name(&self) -> &str {
        &self.name
    }
}

enum StreamState {
    Reading(Box<rig_core::streaming::CompletionStream>),
    Done,
}

fn to_rig_request(request: &ModelRequest) -> Result<CompletionRequest, ModelError> {
    // `new` seeds one user message; the whole conversation replaces it
    // before the request is sent.
    let mut rig_request = CompletionRequest::new("synap");
    rig_request.chat_history = request
        .messages
        .iter()
        .map(to_rig_message)
        .collect::<Result<Vec<_>, _>>()?;
    rig_request.tools = request
        .tools
        .iter()
        .map(|tool| {
            let name = ToolName::new(tool.name.clone())
                .map_err(|_| ModelError::new(format!("empty tool name `{}`", tool.name)))?;
            Ok(ToolDefinition::new(
                name,
                tool.description.clone(),
                tool.parameters.clone(),
            ))
        })
        .collect::<Result<Vec<_>, ModelError>>()?;
    rig_request.temperature = request.temperature;
    Ok(rig_request)
}

fn reply_from_response(response: CompletionResponse) -> ModelReply {
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    for block in response.choice {
        match block {
            AssistantContent::Text(block) => text.push_str(block.text()),
            AssistantContent::ToolCall(call) => {
                let arguments = match call.function.invalid_arguments {
                    Some(invalid) => Value::String(invalid),
                    None => Value::Object(call.function.arguments.clone()),
                };
                tool_calls.push(crate::model::ModelToolCall {
                    id: call.id.to_string(),
                    name: call.function.name.to_string(),
                    arguments,
                });
            }
            _ => {}
        }
    }

    ModelReply {
        text: (!text.is_empty()).then_some(text),
        tool_calls,
        usage: Usage {
            input_tokens: response.usage.input_tokens.unwrap_or(0),
            output_tokens: response.usage.output_tokens.unwrap_or(0),
        },
    }
}

fn to_rig_message(message: &ChatMessage) -> Result<Message, ModelError> {
    Ok(match message {
        ChatMessage::System { content } => Message::System {
            content: content.clone(),
        },
        ChatMessage::User { content } => Message::user(content.clone()),
        ChatMessage::Assistant {
            content,
            tool_calls,
        } => {
            let mut blocks = Vec::with_capacity(tool_calls.len() + 1);
            if let Some(text) = content {
                blocks.push(AssistantContent::text(text.clone()));
            }
            for call in tool_calls {
                let name = ToolName::new(call.name.clone())
                    .map_err(|_| ModelError::new(format!("empty tool name `{}`", call.name)))?;
                blocks.push(AssistantContent::tool_call(
                    call.id.clone(),
                    name,
                    call.arguments.clone(),
                ));
            }
            if blocks.is_empty() {
                blocks.push(AssistantContent::text(""));
            }
            Message::Assistant(AssistantMessage::new(blocks))
        }
        ChatMessage::Tool {
            call_id,
            name,
            content,
            is_error,
        } => {
            let name = ToolName::new(name.clone())
                .map_err(|_| ModelError::new(format!("empty tool name `{name}`")))?;
            Message::User {
                content: vec![UserContent::ToolResult(ToolResult {
                    call: CallId::from_wire(call_id.clone()),
                    name,
                    content: vec![ToolResultContent::text(content.clone())],
                    is_error: *is_error,
                })],
            }
        }
    })
}
