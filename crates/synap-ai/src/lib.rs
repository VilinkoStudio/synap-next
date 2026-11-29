//! Synap's agent runtime.
//!
//! Boundaries:
//! - The kernel never depends on this crate. Agents are callers.
//! - Models sit behind [`ChatModel`]; Rig is one implementation
//!   ([`RigModel`]), pinned to `rig-core` 0.44 for the workspace toolchain.
//! - Tools sit behind [`synap_tools::ToolHost`]; [`HttpToolHost`] is the
//!   reference transport, and a host can implement the same trait in-process.
//! - [`Agent`] owns only the turn loop: model call, tool calls, results.
//!   Approval, credentials and changeset review belong to the host.

pub mod agent;
pub mod error;
pub mod http;
pub mod model;
pub mod prompt;
pub mod rig_model;
pub mod trace;

pub use agent::{Agent, AgentConfig, AgentEvent, AgentOutcome};
pub use error::AiError;
pub use http::HttpToolHost;
pub use model::{
    ChatMessage, ChatModel, ModelError, ModelReply, ModelRequest, ModelToolCall, Usage,
};
pub use prompt::system_prompt;
pub use rig_model::RigModel;
