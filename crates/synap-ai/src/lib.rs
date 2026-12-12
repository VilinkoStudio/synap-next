//! Synap's agent runtime.
//!
//! Boundaries:
//! - The kernel never depends on this crate. Agents are callers.
//! - Models sit behind [`ChatModel`]; Rig is one implementation
//!   ([`RigModel`]), pinned to `rig-core` 0.44 for the workspace toolchain.
//! - Tools sit behind [`synap_tools::ToolHost`]; [`HttpToolHost`] is the HTTP
//!   transport, [`LibraryToolHost`] calls an in-process [`synap_surface::Library`],
//!   and [`PolicyToolHost`] enforces per-harness guardrails without adding
//!   policy to the kernel.
//! - [`Agent`] owns the one-shot turn loop; [`AgentSession`] adds multi-turn
//!   conversation state, sticky drafts and cancellation; [`SceneQueueWorker`]
//!   drains asynchronous per-scene input queues in the background.

pub mod agent;
pub mod error;
pub mod harness;
pub mod http;
pub mod library;
pub mod model;
pub mod policy;
pub mod prompt;
pub mod rig_model;
pub mod session;
pub mod trace;
pub mod worker;

#[cfg(test)]
mod redaction_tests;

pub use agent::{Agent, AgentConfig, AgentEvent, AgentOutcome, AgentRun};
pub use error::AiError;
pub use harness::{summarize_describe, HarnessProfile, SceneContext};
pub use http::HttpToolHost;
pub use library::LibraryToolHost;
pub use model::{
    ChatMessage, ChatModel, ModelError, ModelReply, ModelRequest, ModelToolCall, Usage,
};
pub use policy::{
    ApplyGate, DraftPolicy, PluginAccess, PolicyObservation, PolicyToolHost, ToolPolicy,
};
pub use prompt::system_prompt;
pub use rig_model::RigModel;
pub use session::AgentSession;
pub use worker::{
    IntentHint, ItemOutcome, QueueItem, QueueStore, SceneQueueWorker, WorkerConfig, WorkerEvent,
};
