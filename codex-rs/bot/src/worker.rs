//! Worker supervisor: runs one turn of one job, unattended.
//!
//! `codex bot worker` is an internal command spawned (detached) by the
//! dispatcher. It owns `job.json` while it is alive:
//!
//! 1. marks the job running and records its own PID,
//! 2. spawns `codex exec --json` (or `codex exec resume <thread_id>` for
//!    follow-up turns) with the job's sandbox and passthrough args,
//! 3. streams the JSONL events into `events.jsonl`, capturing the thread id
//!    from `thread.started` so follow-ups can be routed to the same thread,
//! 4. records the final status, exit code and last agent message.
//!
//! Workers never prompt: `codex exec` runs with approvals set to `never`, so
//! anything the sandbox refuses simply fails instead of waiting on a human.

use crate::store::BotHome;
use crate::store::JobRecord;
use crate::store::JobStatus;
use crate::store::last_message_excerpt;
use crate::store::load_job;
use crate::store::save_job;
use anyhow::Context;
use anyhow::Result;
use chrono::Utc;
use serde_json::Value;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Write;
use std::process::Command;
use std::process::Stdio;

/// Runs one turn for `job_id` to completion. Returns the final job status.
pub fn run_worker(home: &BotHome, job_id: &str, turn: u32) -> Result<JobStatus> {
    let mut job = load_job(home, job_id)?;
    let now = Utc::now();
    job.status = JobStatus::Running;
    job.pid = Some(std::process::id());
    job.started_at = Some(now);
    job.finished_at = None;
    job.exit_code = None;
    job.error = None;
    job.turns = turn;
    job.updated_at = now;
    save_job(home, &job)?;

    let outcome = run_exec_turn(home, &mut job, turn);

    let now = Utc::now();
    job.pid = None;
    job.finished_at = Some(now);
    job.updated_at = now;
    match outcome {
        Ok(TurnOutcome {
            exit_code,
            error,
            last_message,
        }) => {
            job.exit_code = exit_code;
            job.last_message = last_message;
            if exit_code == Some(0) {
                job.status = JobStatus::Succeeded;
                job.error = None;
            } else {
                job.status = JobStatus::Failed;
                job.error = Some(
                    error.unwrap_or_else(|| format!("codex exec exited with status {exit_code:?}")),
                );
            }
        }
        Err(err) => {
            job.status = JobStatus::Failed;
            job.error = Some(format!("{err:#}"));
        }
    }
    save_job(home, &job)?;
    Ok(job.status)
}

struct TurnOutcome {
    exit_code: Option<i32>,
    error: Option<String>,
    last_message: Option<String>,
}

fn run_exec_turn(home: &BotHome, job: &mut JobRecord, turn: u32) -> Result<TurnOutcome> {
    let prompt_path = home.turn_prompt_file(&job.id, turn);
    let prompt = std::fs::read_to_string(&prompt_path)
        .with_context(|| format!("failed to read {}", prompt_path.display()))?;

    // Remove any previous turn's final message so a failed turn cannot
    // surface a stale `last_message`.
    let last_message_file = home.last_message_file(&job.id);
    if last_message_file.exists() {
        std::fs::remove_file(&last_message_file)
            .with_context(|| format!("failed to remove {}", last_message_file.display()))?;
    }

    let codex_bin = std::env::current_exe().context("failed to resolve current executable")?;
    let mut command = Command::new(codex_bin);
    command
        .arg("exec")
        .arg("--json")
        .arg("--skip-git-repo-check")
        .arg("--sandbox")
        .arg(job.sandbox.as_exec_flag())
        .arg("--cd")
        .arg(&job.cwd)
        .arg("--output-last-message")
        .arg(&last_message_file)
        .args(&job.codex_args);
    match (turn > 1, job.thread_id.clone()) {
        (true, Some(thread_id)) => {
            command.arg("resume").arg(thread_id);
        }
        (true, None) => anyhow::bail!("job {} has no thread id to resume", job.id),
        (false, _) => {}
    }
    // `-` reads the prompt from stdin, which avoids command-line length limits.
    command.arg("-");

    let stderr_log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.worker_log_file(&job.id))
        .context("failed to open worker log")?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(stderr_log))
        .spawn()
        .context("failed to spawn codex exec")?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(prompt.as_bytes())
            .context("failed to write prompt to codex exec stdin")?;
    }

    let stdout = child.stdout.take().context("codex exec stdout missing")?;
    let mut events_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.events_file(&job.id))
        .context("failed to open events log")?;

    let mut last_error: Option<String> = None;
    for line in BufReader::new(stdout).lines() {
        let line = line.context("failed to read codex exec stdout")?;
        writeln!(events_file, "{line}").context("failed to append event")?;
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("thread.started") => {
                if let Some(thread_id) = event.get("thread_id").and_then(Value::as_str) {
                    job.thread_id = Some(thread_id.to_string());
                    job.updated_at = Utc::now();
                    save_job(home, job)?;
                }
            }
            Some("error") => {
                last_error = event
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            Some("turn.failed") => {
                last_error = event
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            _ => {}
        }
    }

    let status = child.wait().context("failed to wait for codex exec")?;
    let last_message = std::fs::read_to_string(&last_message_file)
        .ok()
        .map(|message| last_message_excerpt(&message))
        .filter(|message| !message.is_empty());
    Ok(TurnOutcome {
        exit_code: status.code(),
        error: last_error,
        last_message,
    })
}
