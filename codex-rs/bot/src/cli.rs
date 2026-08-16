//! `codex bot` command-line surface.

use crate::store::BotSandboxMode;
use clap::Parser;
use codex_utils_cli::CliConfigOverrides;
use std::path::PathBuf;

/// Grok Bot-style work structure for Codex.
///
/// The interactive session (or you) acts as a dispatcher: heavy, multi-step
/// work is handed to detached background workers driven by `codex exec`, so
/// the chat window is never blocked. Follow-ups are routed to the worker that
/// owns the job. A local inbox plus `codex bot tick` (run manually, from
/// Windows Task Scheduler, or cron) picks up queued jobs and due routines.
#[derive(Debug, Parser)]
pub struct BotCli {
    #[clap(skip)]
    pub config_overrides: CliConfigOverrides,

    #[command(subcommand)]
    pub command: BotSubcommand,
}

#[derive(Debug, clap::Subcommand)]
pub enum BotSubcommand {
    /// Hand a prompt to a background worker right now and return immediately.
    Dispatch(DispatchArgs),

    /// Queue a prompt in the inbox; the next `tick` starts a worker for it.
    Enqueue(DispatchArgs),

    /// Pick up queued jobs and due routines, spawn workers, reap dead ones.
    Tick(TickArgs),

    /// List background jobs and queued inbox entries.
    List(ListArgs),

    /// Show one job's record and its latest agent message.
    Show(ShowArgs),

    /// Internal: worker supervisor spawned by dispatch/tick.
    #[clap(hide = true)]
    Worker(WorkerArgs),
}

#[derive(Debug, Parser)]
pub struct DispatchArgs {
    /// Override the bot state directory (default: `$CODEX_HOME/bot`).
    #[arg(long = "bot-dir", value_name = "DIR")]
    pub bot_dir: Option<PathBuf>,

    /// Send this prompt as a follow-up to an existing job instead of starting
    /// a new worker. Delivered to that job's thread after its current turn.
    #[arg(
        long = "follow-up",
        value_name = "JOB_ID",
        conflicts_with_all = ["cwd", "sandbox", "model"]
    )]
    pub follow_up: Option<String>,

    /// Working directory for the job (default: current directory).
    #[clap(long = "cd", short = 'C', value_name = "DIR")]
    pub cwd: Option<PathBuf>,

    /// Sandbox policy for the worker (default: workspace-write).
    #[arg(long = "sandbox", short = 's', value_enum)]
    pub sandbox: Option<BotSandboxMode>,

    /// Model the worker should use.
    #[arg(long = "model", short = 'm')]
    pub model: Option<String>,

    /// Prompt for the worker. If omitted (or `-`), the prompt is read from stdin.
    #[arg(value_name = "PROMPT")]
    pub prompt: Option<String>,
}

#[derive(Debug, Parser)]
pub struct TickArgs {
    /// Override the bot state directory (default: `$CODEX_HOME/bot`).
    #[arg(long = "bot-dir", value_name = "DIR")]
    pub bot_dir: Option<PathBuf>,

    /// Report what would happen without starting workers or writing state.
    #[arg(long = "dry-run", default_value_t = false)]
    pub dry_run: bool,

    /// Maximum number of workers running at the same time.
    #[arg(long = "max-parallel", value_name = "N", default_value_t = 4)]
    pub max_parallel: usize,
}

#[derive(Debug, Parser)]
pub struct ListArgs {
    /// Override the bot state directory (default: `$CODEX_HOME/bot`).
    #[arg(long = "bot-dir", value_name = "DIR")]
    pub bot_dir: Option<PathBuf>,
}

#[derive(Debug, Parser)]
pub struct ShowArgs {
    /// Override the bot state directory (default: `$CODEX_HOME/bot`).
    #[arg(long = "bot-dir", value_name = "DIR")]
    pub bot_dir: Option<PathBuf>,

    /// Job id to show.
    #[arg(value_name = "JOB_ID")]
    pub job_id: String,
}

#[derive(Debug, Parser)]
pub struct WorkerArgs {
    /// Bot state directory this worker operates on.
    #[arg(long = "bot-dir", value_name = "DIR")]
    pub bot_dir: PathBuf,

    /// Job to run.
    #[arg(long = "job-id", value_name = "JOB_ID")]
    pub job_id: String,

    /// Turn number to deliver (1 for the first turn).
    #[arg(long = "turn", value_name = "N")]
    pub turn: u32,
}
