//! Model options shared by the `agent` and `batch` subcommands.
//!
//! One definition, one set of environment variables (`SYNAP_AI_MODEL` and
//! friends): both commands flatten this into their own arguments.

use clap::Args;

/// Which model to call. Required for real runs; `--dry-agent` skips it.
#[derive(Debug, Clone, Args)]
pub struct ModelArgs {
    /// Model id, e.g. `gpt-4.1` or a gateway's model name.
    #[arg(long, env = "SYNAP_AI_MODEL")]
    pub model: Option<String>,
    /// OpenAI-compatible base URL. Defaults to the provider default.
    #[arg(long, env = "SYNAP_AI_BASE_URL")]
    pub base_url: Option<String>,
    /// API key. Prefer `SYNAP_AI_API_KEY` or `OPENAI_API_KEY`.
    #[arg(long, env = "SYNAP_AI_API_KEY", hide_env_values = true)]
    pub api_key: Option<String>,
    /// Sampling temperature.
    #[arg(long)]
    pub temperature: Option<f64>,
}

impl ModelArgs {
    /// Explicit `--api-key`, else the environment fallback.
    pub fn resolve_api_key(&self) -> Option<String> {
        self.api_key
            .clone()
            .or_else(|| std::env::var("OPENAI_API_KEY").ok())
    }
}
