//! JSONL trace of an agent run.
//!
//! One event per line, one open file per run. The evaluation harness reads
//! this next to the node's own call trace; nothing here is written into the
//! vault.

use std::path::Path;

use tokio::io::AsyncWriteExt;

use crate::agent::AgentEvent;

/// An append-only event log.
pub struct Trace {
    file: tokio::fs::File,
}

impl Trace {
    /// Create or truncate `path`.
    pub async fn create(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)
            .await?;
        Ok(Self { file })
    }

    /// Append one event.
    pub async fn event(&mut self, event: &AgentEvent) -> std::io::Result<()> {
        let line = serde_json::to_string(event)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        self.file.write_all(line.as_bytes()).await?;
        self.file.write_all(b"\n").await?;
        Ok(())
    }
}
