//! `synap-eval`: the evaluation side of Synap, in Rust.
//!
//! Two commands share one binary: `agent` runs a prompt against a node through
//! the same tool surface an external agent sees, and `check` judges a finished
//! run by looking at the vault. Task-specific checks are Rust functions under
//! `src/tasks/`, so a run needs no interpreter beyond this binary.

mod agent;
mod check;
mod meta;
mod tasks;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "synap-eval",
    version,
    about = "Run the Synap evaluation agent and task checkers"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run a prompt against a node through the same tool surface external agents use.
    Agent(agent::AgentArgs),
    /// Check a finished run's vault against a task's checker.
    Check(check::CheckArgs),
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Agent(args) => agent::run(args).await,
        Command::Check(args) => check::run(args).await,
    }
}
