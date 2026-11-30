//! `synap-eval`: the evaluation side of Synap, in Rust.
//!
//! `batch` runs task scenarios, each an ordered list of phases over one
//! temporary vault, several attempts each, into one directory. A write phase
//! sees the full tool catalog; a read phase is read-only and may be graded by
//! a quiz. Everything a run needs is in this binary.

mod batch;
mod meta;
mod model;
mod recall;
mod report;
mod session;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "synap-eval",
    version,
    about = "Run the Synap evaluation batch over phase-based task scenarios"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run task scenarios, several attempts each, into one output directory.
    Batch(batch::BatchArgs),
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Batch(args) => batch::run(args).await,
    }
}
