//! Errors from the agent runtime.

/// Something the agent could not do.
#[derive(Debug, Clone, thiserror::Error)]
pub enum AiError {
    /// The model call failed or timed out.
    #[error("model: {0}")]
    Model(String),
    /// The agent hit its turn or tool budget without finishing.
    #[error("agent stopped: {0}")]
    Stopped(String),
    /// The caller cancelled the run before completion.
    #[error("agent cancelled")]
    Cancelled,
}
