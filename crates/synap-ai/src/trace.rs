//! JSONL trace of an agent run.
//!
//! One event per line. The evaluation harness reads this next to the node's
//! own call trace; nothing here is written into the vault.

use std::path::Path;

use tokio::io::AsyncWriteExt;

use crate::agent::AgentEvent;

/// Append one event to `path`, creating the file if needed.
pub async fn append(path: &Path, event: &AgentEvent) -> std::io::Result<()> {
    let line = serde_json::to_string(event)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;
    file.write_all(line.as_bytes()).await?;
    file.write_all(b"\n").await?;
    Ok(())
}
