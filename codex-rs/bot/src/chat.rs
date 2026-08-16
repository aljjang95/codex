//! The always-on dispatcher window.
//!
//! `codex bot` opens ONE durable interactive thread and keeps reopening the
//! same thread on every launch. Memory, background jobs and routines all
//! attach to that thread:
//!
//! - The first launch seeds the thread with a dispatcher briefing so the
//!   model answers quickly in-thread and hands heavy work to background
//!   workers (`codex bot enqueue`) instead of blocking the chat.
//! - While the window is open, a background ticker (running outside the
//!   session sandbox) drains the inbox every few seconds, so enqueued work
//!   starts without approvals and without a second session.
//! - When the user comes back, the launcher injects a short status update
//!   about jobs that finished since their last visit — they just get the
//!   result, in the same thread.
//!
//! This module is deliberately TUI-free; the `codex` binary wires
//! [`prepare_chat_launch`] / [`record_chat_exit`] around its interactive UI.

use crate::dispatch::TickOptions;
use crate::dispatch::run_tick;
use crate::store::BotHome;
use crate::store::JobRecord;
use anyhow::Context;
use anyhow::Result;
use chrono::DateTime;
use chrono::Utc;
use serde::Deserialize;
use serde::Serialize;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Cap for finished jobs mentioned in one returning-visit status update.
const STATUS_BRIEF_MAX_JOBS: usize = 10;
/// Cap for each per-job excerpt inside the status update.
const STATUS_BRIEF_EXCERPT_MAX_CHARS: usize = 240;

/// First message of a fresh dispatcher thread. It turns the thread into the
/// dispatcher: quick answers inline, heavy work delegated to the worker bus.
const DISPATCHER_BRIEFING: &str = "You are the dispatcher of this always-on Codex window.

Operating rules:
1. This one thread is durable. The user always returns here; memory, background jobs and routines all attach to it. Never tell the user to open another Codex session or window.
2. Answer quick questions yourself, immediately.
3. Hand heavy or multi-step work to a background worker instead of doing it inline: run `codex bot enqueue \"<prompt>\"` with your shell tool, tell the user the job id, and keep the conversation going. A background dispatcher picks queued jobs up within seconds; the chat must never block on a worker.
4. A follow-up about an existing job goes to that same worker: `codex bot enqueue --follow-up <JOB_ID> \"<prompt>\"`. Never start a duplicate job for a follow-up.
5. When the user asks about progress, run `codex bot list` or `codex bot show <JOB_ID>` and summarize.
6. Recurring work belongs in routines (`routines.toml` in the bot directory), which the ticks pick up automatically.

Acknowledge these rules in one short sentence and wait for the user.";

/// Identity of the durable dispatcher thread plus the last visit time.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DispatcherState {
    pub thread_id: Option<String>,
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// Whether to reuse the stored dispatcher thread or start a fresh one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadChoice {
    Reuse,
    StartFresh,
}

/// What the interactive launcher should do for this visit.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatLaunch {
    /// Resume this thread; `None` starts a new dispatcher thread.
    pub resume_thread_id: Option<String>,
    /// Auto-submitted first message (briefing and/or job status update).
    pub initial_prompt: Option<String>,
}

fn dispatcher_state_file(home: &BotHome) -> PathBuf {
    home.root().join("state").join("dispatcher.json")
}

pub fn load_dispatcher_state(bot_dir: &Path) -> Result<DispatcherState> {
    let path = dispatcher_state_file(&BotHome::new(bot_dir.to_path_buf()));
    if !path.exists() {
        return Ok(DispatcherState::default());
    }
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&contents)
        .with_context(|| format!("invalid dispatcher state {}", path.display()))
}

fn save_dispatcher_state(home: &BotHome, state: &DispatcherState) -> Result<()> {
    let path = dispatcher_state_file(home);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let contents =
        serde_json::to_string_pretty(state).context("failed to serialize dispatcher state")?;
    std::fs::write(&path, contents).with_context(|| format!("failed to write {}", path.display()))
}

/// Computes what this visit to the dispatcher window should do and records
/// the visit time. Called by the `codex` binary right before it opens the
/// interactive UI.
pub fn prepare_chat_launch(bot_dir: &Path, thread_choice: ThreadChoice) -> Result<ChatLaunch> {
    let home = BotHome::new(bot_dir.to_path_buf());
    home.ensure_layout()?;
    let now = Utc::now();
    let mut state = load_dispatcher_state(bot_dir)?;
    if thread_choice == ThreadChoice::StartFresh {
        state.thread_id = None;
    }

    let jobs = crate::store::list_jobs(&home)?;
    let status = status_brief(&jobs, state.last_seen_at);
    let initial_prompt = match (&state.thread_id, status) {
        (None, Some(status)) => Some(format!("{DISPATCHER_BRIEFING}\n\n{status}")),
        (None, None) => Some(DISPATCHER_BRIEFING.to_string()),
        (Some(_), status) => status,
    };

    let resume_thread_id = state.thread_id.clone();
    state.last_seen_at = Some(now);
    save_dispatcher_state(&home, &state)?;
    Ok(ChatLaunch {
        resume_thread_id,
        initial_prompt,
    })
}

/// Persists the dispatcher thread id after the interactive UI exits, so the
/// next `codex bot` reopens the same thread.
pub fn record_chat_exit(bot_dir: &Path, thread_id: Option<String>) -> Result<()> {
    let Some(thread_id) = thread_id else {
        return Ok(());
    };
    let home = BotHome::new(bot_dir.to_path_buf());
    home.ensure_layout()?;
    let mut state = load_dispatcher_state(bot_dir)?;
    state.thread_id = Some(thread_id);
    save_dispatcher_state(&home, &state)
}

/// Short, bounded update about background jobs for a returning visit.
fn status_brief(jobs: &[JobRecord], last_seen_at: Option<DateTime<Utc>>) -> Option<String> {
    let newly_finished: Vec<&JobRecord> = jobs
        .iter()
        .filter(|job| match (job.finished_at, last_seen_at) {
            (Some(finished_at), Some(last_seen)) => finished_at > last_seen,
            (Some(_), None) => true,
            (None, _) => false,
        })
        .take(STATUS_BRIEF_MAX_JOBS)
        .collect();
    let running: Vec<&JobRecord> = jobs.iter().filter(|job| job.status.is_active()).collect();
    if newly_finished.is_empty() {
        return None;
    }

    let mut lines =
        vec!["[codex-bot] Background job update since the user's last visit:".to_string()];
    for job in &newly_finished {
        let detail = job
            .error
            .as_deref()
            .or(job.last_message.as_deref())
            .unwrap_or("(no output recorded)");
        lines.push(format!(
            "- {} {}: {}",
            job.id,
            job.status.label(),
            brief_excerpt(detail)
        ));
    }
    if !running.is_empty() {
        let ids: Vec<&str> = running.iter().map(|job| job.id.as_str()).collect();
        lines.push(format!("Still running: {}.", ids.join(", ")));
    }
    lines.push("Briefly report these results to the user.".to_string());
    Some(lines.join("\n"))
}

fn brief_excerpt(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = one_line.chars();
    let head: String = chars
        .by_ref()
        .take(STATUS_BRIEF_EXCERPT_MAX_CHARS)
        .collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Handle for the in-window background dispatcher loop. Dropping (or calling
/// [`BackgroundTicker::stop`]) stops the loop; detached workers it spawned
/// keep running on their own.
pub struct BackgroundTicker {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl BackgroundTicker {
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for BackgroundTicker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Ticks the inbox every `interval` while the dispatcher window is open, so
/// jobs the model enqueues in-thread start within seconds — outside the
/// session sandbox and without a second Codex session. `interval` of zero
/// disables the loop. Never writes to stdout/stderr (the UI owns the
/// terminal); errors are appended to `state/ticker.log`.
pub fn spawn_background_ticker(
    bot_dir: PathBuf,
    interval: Duration,
    max_parallel: usize,
) -> BackgroundTicker {
    let stop = Arc::new(AtomicBool::new(false));
    if interval.is_zero() {
        return BackgroundTicker { stop, handle: None };
    }
    let stop_flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        let home = BotHome::new(bot_dir);
        let options = TickOptions {
            dry_run: false,
            max_parallel,
        };
        while !stop_flag.load(Ordering::Relaxed) {
            if let Err(err) = run_tick(&home, options) {
                log_ticker_error(&home, &err);
            }
            let mut waited = Duration::ZERO;
            while waited < interval && !stop_flag.load(Ordering::Relaxed) {
                let slice = Duration::from_millis(250).min(interval - waited);
                std::thread::sleep(slice);
                waited += slice;
            }
        }
    });
    BackgroundTicker {
        stop,
        handle: Some(handle),
    }
}

fn log_ticker_error(home: &BotHome, err: &anyhow::Error) {
    let path = home.root().join("state").join("ticker.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{} tick failed: {err:#}", Utc::now().to_rfc3339());
    }
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
