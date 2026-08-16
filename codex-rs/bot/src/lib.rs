//! Grok Bot-style dispatcher/worker/inbox support for Codex.
//!
//! This crate turns Codex into ONE always-on dispatcher window plus invisible
//! background workers:
//!
//! - `codex bot` opens the durable dispatcher thread — the same thread every
//!   time. Memory, jobs, and routines attach to it; there is never a reason
//!   to open a second Codex session. While the window is open an embedded
//!   ticker drains the inbox, and when the user returns, results of finished
//!   jobs are delivered into the thread.
//! - `codex bot enqueue`/`dispatch` hand a prompt to a detached worker so
//!   the chat is never blocked by heavy work. Workers run the existing
//!   unattended path (`codex exec --json`, approvals `never`, sandboxed) and
//!   record their state under `$CODEX_HOME/bot`.
//! - `--follow-up <JOB_ID>` routes another prompt to the worker that owns
//!   the job (`codex exec resume <thread_id>`), never a new one.
//! - `codex bot tick` is the standalone heartbeat for schedulers: it picks up
//!   queued jobs and due routines from the inbox, spawns workers, and reaps
//!   dead ones.

mod chat;
mod cli;
mod dispatch;
mod routines;
mod store;
mod worker;

pub use chat::BackgroundTicker;
pub use chat::ChatLaunch;
pub use chat::ThreadChoice;
pub use chat::prepare_chat_launch;
pub use chat::record_chat_exit;
pub use chat::spawn_background_ticker;
pub use cli::BotCli;
pub use cli::BotSubcommand;
pub use cli::ChatArgs;

use crate::cli::DispatchArgs;
use crate::dispatch::NewJobParams;
use crate::dispatch::StartOutcome;
use crate::dispatch::TickOptions;
use crate::store::BotHome;
use crate::store::InboxEntry;
use anyhow::Context;
use anyhow::Result;
use std::io::Read;
use std::path::Path;

/// Entry point for the non-interactive `codex bot` subcommands (the worker
/// bus). The interactive dispatcher window (`codex bot` / `codex bot chat`)
/// is launched by the `codex` binary itself around its TUI.
/// `codex_home` is the resolved `$CODEX_HOME`.
pub fn run_main(cli: BotCli, codex_home: &Path) -> Result<()> {
    let BotCli {
        config_overrides,
        command,
    } = cli;
    let default_bot_dir = codex_home.join("bot");
    match command {
        None | Some(BotSubcommand::Chat(_)) => {
            anyhow::bail!(
                "the dispatcher window is launched by the codex binary; this is a wiring bug"
            );
        }
        Some(BotSubcommand::Dispatch(args)) => {
            let home = bot_home(args.bot_dir.as_deref(), &default_bot_dir);
            let entry = enqueue(&home, args, config_overrides.raw_overrides)?;
            let entry_path = home.inbox_dir().join(format!("{}.json", entry.id()));
            match dispatch::start_entry(&home, &entry_path, &entry)? {
                StartOutcome::Started { job_id, turn } => {
                    println!("job {job_id}: worker started (turn {turn})");
                    println!("follow up:   codex bot dispatch --follow-up {job_id} \"...\"");
                    println!("check on it: codex bot show {job_id}");
                }
                StartOutcome::Waiting { reason } => {
                    println!("queued {}: {reason}", entry.id());
                }
                StartOutcome::Rejected { reason } => {
                    anyhow::bail!("cannot dispatch {}: {reason}", entry.id());
                }
                StartOutcome::AlreadyClaimed => {
                    println!(
                        "{} was already picked up by the background dispatcher",
                        entry.id()
                    );
                }
            }
        }
        Some(BotSubcommand::Enqueue(args)) => {
            let home = bot_home(args.bot_dir.as_deref(), &default_bot_dir);
            let entry = enqueue(&home, args, config_overrides.raw_overrides)?;
            println!("queued {}: run `codex bot tick` to start it", entry.id());
        }
        Some(BotSubcommand::Tick(args)) => {
            let home = bot_home(args.bot_dir.as_deref(), &default_bot_dir);
            let report = dispatch::run_tick(
                &home,
                TickOptions {
                    dry_run: args.dry_run,
                    max_parallel: args.max_parallel,
                },
            )?;
            for line in report {
                println!("{line}");
            }
        }
        Some(BotSubcommand::List(args)) => {
            let home = bot_home(args.bot_dir.as_deref(), &default_bot_dir);
            print_list(&home)?;
        }
        Some(BotSubcommand::Show(args)) => {
            let home = bot_home(args.bot_dir.as_deref(), &default_bot_dir);
            let job = store::load_job(&home, &args.job_id)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&job).context("failed to render job record")?
            );
        }
        Some(BotSubcommand::Worker(args)) => {
            let home = BotHome::new(args.bot_dir);
            worker::run_worker(&home, &args.job_id, args.turn)?;
        }
    }
    Ok(())
}

fn bot_home(override_dir: Option<&Path>, default_dir: &Path) -> BotHome {
    BotHome::new(override_dir.unwrap_or(default_dir).to_path_buf())
}

fn enqueue(home: &BotHome, args: DispatchArgs, raw_overrides: Vec<String>) -> Result<InboxEntry> {
    let DispatchArgs {
        bot_dir: _,
        follow_up,
        cwd,
        sandbox,
        model,
        prompt,
    } = args;
    let prompt = read_prompt(prompt)?;
    if let Some(job_id) = follow_up {
        return dispatch::enqueue_follow_up(home, &job_id, prompt);
    }
    let current_dir = std::env::current_dir().context("failed to resolve current dir")?;
    let cwd = match cwd {
        Some(dir) if dir.is_absolute() => dir,
        Some(dir) => current_dir.join(dir),
        None => current_dir,
    };
    let mut codex_args = Vec::new();
    for raw in raw_overrides {
        codex_args.push("-c".to_string());
        codex_args.push(raw);
    }
    if let Some(model) = model {
        codex_args.push("--model".to_string());
        codex_args.push(model);
    }
    dispatch::enqueue_new_job(
        home,
        NewJobParams {
            prompt,
            cwd,
            sandbox: sandbox.unwrap_or_default(),
            codex_args,
            source: "cli".to_string(),
        },
    )
}

fn read_prompt(prompt: Option<String>) -> Result<String> {
    let prompt = match prompt {
        Some(prompt) if prompt != "-" => prompt,
        _ => {
            let mut buffer = String::new();
            std::io::stdin()
                .read_to_string(&mut buffer)
                .context("failed to read prompt from stdin")?;
            buffer
        }
    };
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        anyhow::bail!("prompt is empty");
    }
    Ok(trimmed.to_string())
}

fn print_list(home: &BotHome) -> Result<()> {
    let jobs = store::list_jobs(home)?;
    if jobs.is_empty() {
        println!("no jobs yet: start one with `codex bot dispatch \"...\"`");
    } else {
        println!(
            "{:<28} {:<10} {:>5}  {:<20}  {:<16} PROMPT",
            "JOB ID", "STATUS", "TURNS", "UPDATED", "SOURCE"
        );
        for job in &jobs {
            println!(
                "{:<28} {:<10} {:>5}  {:<20}  {:<16} {}",
                job.id,
                job.status.label(),
                job.turns,
                job.updated_at.format("%Y-%m-%dT%H:%M:%SZ"),
                job.source,
                truncate_prompt(&job.prompt)
            );
        }
    }
    let inbox = store::list_inbox(home)?;
    if !inbox.is_empty() {
        println!();
        println!("queued in inbox:");
        for (_, entry) in inbox {
            match entry {
                InboxEntry::NewJob { id, prompt, .. } => {
                    println!("  {id} (new job) {}", truncate_prompt(&prompt));
                }
                InboxEntry::FollowUp {
                    id, job_id, prompt, ..
                } => {
                    println!(
                        "  {id} (follow-up -> {job_id}) {}",
                        truncate_prompt(&prompt)
                    );
                }
            }
        }
    }
    Ok(())
}

fn truncate_prompt(prompt: &str) -> String {
    let one_line = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = one_line.chars();
    let head: String = chars.by_ref().take(48).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}
