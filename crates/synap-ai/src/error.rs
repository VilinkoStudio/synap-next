//! Errors from the agent runtime.

/// Something the agent could not do.
#[derive(Debug, thiserror::Error)]
pub enum AiError {
    /// The model call failed.
    #[error("model: {0}")]
    Model(String),
    /// A tool answered with an error and the loop could not continue.
    #[error("tool `{name}`: {message}")]
    Tool {
        /// Tool name.
        name: String,
        /// What the tool said.
        message: String,
    },
    /// The agent hit its turn or tool budget without finishing.
    #[error("agent stopped: {0}")]
    Stopped(String),
    /// The trace could not be written.
    #[error("trace: {0}")]
    Trace(String),
}

impl From<synap_tools::ToolError> for AiError {
    fn from(error: synap_tools::ToolError) -> Self {
        Self::Tool {
            name: "request".to_owned(),
            message: error.message,
        }
    }
}
