//! The model side of the loop.
//!
//! This is the only boundary a provider has to satisfy: one completion per
//! turn, with the tool catalog attached. Rig is one implementation; a host
//! with an on-device model can provide another without touching the loop.

use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use synap_tools::ToolSpec;

/// Tokens used by one model turn. Providers that do not report a number leave
/// it at zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens.
    pub input_tokens: u64,
    /// Completion tokens.
    pub output_tokens: u64,
}

impl Usage {
    /// Add another turn's usage.
    pub fn add(&mut self, other: Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
    }

    /// Prompt plus completion tokens.
    pub fn total(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// A tool call the model asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelToolCall {
    /// Provider call id, echoed back with the result.
    pub id: String,
    /// Tool name from the catalog.
    pub name: String,
    /// Arguments, already parsed as JSON.
    pub arguments: Value,
}

/// One message in the conversation. This is the loop's own shape so it does
/// not depend on a provider's wire types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ChatMessage {
    /// Instructions.
    System {
        /// Instruction text.
        content: String,
    },
    /// The user's turn.
    User {
        /// User text.
        content: String,
    },
    /// The model's turn; text and/or tool calls.
    Assistant {
        /// Visible text, when the model produced any.
        content: Option<String>,
        /// Calls the model requested.
        tool_calls: Vec<ModelToolCall>,
    },
    /// A tool result answering one call.
    Tool {
        /// The call being answered.
        call_id: String,
        /// Tool name.
        name: String,
        /// Result text (JSON or a plain message).
        content: String,
        /// Whether the tool failed.
        is_error: bool,
    },
}

impl ChatMessage {
    /// A user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self::User {
            content: content.into(),
        }
    }

    /// A system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self::System {
            content: content.into(),
        }
    }
}

/// One completion request.
#[derive(Debug, Clone)]
pub struct ModelRequest {
    /// Full conversation, system message first.
    pub messages: Vec<ChatMessage>,
    /// Tools the model may call.
    pub tools: Vec<ToolSpec>,
    /// Sampling temperature, when the provider supports it.
    pub temperature: Option<f64>,
}

/// One completion reply.
#[derive(Debug, Clone, Default)]
pub struct ModelReply {
    /// Visible text.
    pub text: Option<String>,
    /// Tool calls, in provider order.
    pub tool_calls: Vec<ModelToolCall>,
    /// Token usage for this turn.
    pub usage: Usage,
}

/// One update while a model turn is still in flight.
#[derive(Debug, Clone)]
pub enum ModelUpdate {
    /// A fragment of visible text, exactly as the provider streamed it.
    Text(String),
    /// The turn is complete; no further updates follow.
    Done(ModelReply),
}

/// A streamed model turn. Errors end the stream; a turn that ends without a
/// [`ModelUpdate::Done`] is a provider failure.
pub type ModelStream<'a> = Pin<Box<dyn Stream<Item = Result<ModelUpdate, ModelError>> + Send + 'a>>;

/// A provider failure. Kept as text so provider crates stay behind the trait.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct ModelError(pub String);

impl ModelError {
    /// A message from the provider or transport.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// One model, one turn at a time.
#[async_trait]
pub trait ChatModel: Send + Sync {
    /// Complete the conversation.
    async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelError>;

    /// Complete the conversation, streaming visible text as it arrives.
    ///
    /// The default has no upstream stream to report, so it makes the same
    /// single request as [`Self::complete`] and emits only the finished
    /// reply. Providers that stream override this; they must not send the
    /// request twice.
    fn complete_streaming<'a>(&'a self, request: ModelRequest) -> ModelStream<'a> {
        Box::pin(futures::stream::once(async move {
            self.complete(request).await.map(ModelUpdate::Done)
        }))
    }

    /// A stable name for traces: provider and model.
    fn name(&self) -> &str;
}
