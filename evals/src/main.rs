//! `synap-eval`: the evaluation side of Synap, in Rust.
//!
//! `agent` runs a prompt against a node through the same tool surface an
//! external agent sees, `check` judges a finished run by looking at the
//! vault, and `batch` runs a set of scenarios, several attempts each, into
//! one directory. Task-specific checks are Rust functions under `src/tasks/`,
//! so a run needs no interpreter beyond this binary.

mod agent;
mod batch;
mod check;
mod meta;
mod model;
mod recall;
mod report;
mod session;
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
    /// Run scenarios, several attempts each, into one output directory.
    Batch(batch::BatchArgs),
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Agent(args) => agent::run(args).await,
        Command::Check(args) => check::run(args).await,
        Command::Batch(args) => batch::run(args).await,
    }
}
