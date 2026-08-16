//! Integration tests for the Grok Bot-style dispatcher (`codex bot`).
//!
//! The end-to-end tests spawn the real `codex` binary: `codex bot dispatch`
//! writes an inbox entry and starts a detached `codex bot worker`, which runs
//! `codex exec --json` against a mock model server. Follow-ups must be routed
//! back into the same thread via `codex exec resume`.

use anyhow::Context;
use anyhow::Result;
use codex_login::CODEX_API_KEY_ENV_VAR;
use core_test_support::responses;
use core_test_support::skip_if_no_network;
use predicates::boolean::PredicateBooleanExt;
use predicates::str::contains;
use serde_json::Value;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;
use tempfile::TempDir;
use wiremock::MockServer;

struct BotTestEnv {
    home: TempDir,
    cwd: TempDir,
}

impl BotTestEnv {
    fn new() -> Result<Self> {
        Ok(Self {
            home: TempDir::new()?,
            cwd: TempDir::new()?,
        })
    }

    fn cmd(&self) -> Result<assert_cmd::Command> {
        let mut cmd = assert_cmd::Command::new(codex_utils_cargo_bin::cargo_bin("codex")?);
        cmd.current_dir(self.cwd.path())
            .env("CODEX_HOME", self.home.path())
            .env("CODEX_SQLITE_HOME", self.home.path())
            .env(CODEX_API_KEY_ENV_VAR, "dummy");
        Ok(cmd)
    }

    fn cmd_with_server(&self, server: &MockServer) -> Result<assert_cmd::Command> {
        let mut cmd = self.cmd()?;
        let base = format!("{}/v1", server.uri());
        cmd.arg("-c")
            .arg(format!("openai_base_url={}", serde_json::to_string(&base)?));
        Ok(cmd)
    }

    fn bot_dir(&self) -> PathBuf {
        self.home.path().join("bot")
    }

    fn job_file(&self, job_id: &str) -> PathBuf {
        self.bot_dir().join("jobs").join(job_id).join("job.json")
    }
}

fn parse_dispatched_job_id(stdout: &[u8]) -> Result<String> {
    let stdout = String::from_utf8_lossy(stdout);
    let line = stdout
        .lines()
        .find(|line| line.starts_with("job ") && line.contains(": worker started"))
        .with_context(|| format!("no dispatch confirmation in output: {stdout}"))?;
    let job_id = line
        .trim_start_matches("job ")
        .split(':')
        .next()
        .unwrap_or_default();
    Ok(job_id.to_string())
}

fn read_job(path: &Path) -> Result<Value> {
    let contents = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&contents)?)
}

/// Polls `job.json` until the job reaches a terminal state.
fn wait_for_job_to_finish(job_file: &Path, timeout: Duration) -> Result<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        if job_file.exists()
            && let Ok(job) = read_job(job_file)
        {
            match job.get("status").and_then(Value::as_str) {
                Some("succeeded") | Some("failed") => return Ok(job),
                _ => {}
            }
        }
        if Instant::now() >= deadline {
            let job = job_file
                .exists()
                .then(|| read_job(job_file))
                .transpose()?
                .unwrap_or(Value::Null);
            anyhow::bail!("job did not finish before timeout; latest record: {job}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn exec_sse_response(index: usize, text: &str) -> String {
    responses::sse(vec![
        responses::ev_response_created(&format!("resp-bot-{index}")),
        responses::ev_assistant_message(&format!("msg-bot-{index}"), text),
        responses::ev_completed(&format!("resp-bot-{index}")),
    ])
}

#[test]
fn bot_help_documents_dispatcher_worker_tick_flow() -> Result<()> {
    let env = BotTestEnv::new()?;
    env.cmd()?
        .arg("bot")
        .arg("--help")
        .assert()
        .success()
        .stdout(contains("always-on dispatcher window"))
        .stdout(contains("durable thread"))
        .stdout(contains("background workers"))
        .stdout(contains("chat"))
        .stdout(contains("tick"))
        .stdout(contains("dispatch"))
        .stdout(contains("enqueue"));
    Ok(())
}

/// `codex bot` with no subcommand IS the always-on window: it must route to
/// the interactive UI (which refuses to start without a terminal) after
/// preparing the durable dispatcher state — never require a second session or
/// a separate command.
#[test]
fn bot_without_subcommand_opens_the_dispatcher_window() -> Result<()> {
    let env = BotTestEnv::new()?;
    env.cmd()?
        // Pin TERM so the refusal message is the stdin TTY check regardless
        // of the environment running the tests.
        .env("TERM", "xterm-256color")
        .arg("bot")
        .assert()
        .failure()
        .stderr(contains("not a terminal").or(contains("not a TTY")));

    // The launcher prepared the durable dispatcher state before the UI
    // refused to start without a TTY.
    let state_file = env.bot_dir().join("state").join("dispatcher.json");
    let state: Value = serde_json::from_str(&std::fs::read_to_string(&state_file)?)?;
    assert!(state.get("last_seen_at").is_some_and(|v| !v.is_null()));
    Ok(())
}

#[test]
fn bot_enqueue_queues_job_and_dry_run_tick_reports_it() -> Result<()> {
    let env = BotTestEnv::new()?;
    env.cmd()?
        .arg("bot")
        .arg("enqueue")
        .arg("summarize the repository")
        .assert()
        .success()
        .stdout(contains("queued jb-"));

    let inbox = env.bot_dir().join("inbox");
    let entries: Vec<_> = std::fs::read_dir(&inbox)?.collect();
    assert_eq!(entries.len(), 1, "expected exactly one inbox entry");

    env.cmd()?
        .arg("bot")
        .arg("tick")
        .arg("--dry-run")
        .assert()
        .success()
        .stdout(contains("would start worker for jb-"));

    // Dry-run must not consume the entry or create a job.
    let entries: Vec<_> = std::fs::read_dir(&inbox)?.collect();
    assert_eq!(entries.len(), 1, "dry-run must leave the inbox untouched");
    assert!(
        !env.bot_dir().join("jobs").exists() || {
            std::fs::read_dir(env.bot_dir().join("jobs"))?
                .next()
                .is_none()
        }
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_dispatch_runs_worker_and_follow_up_resumes_same_thread() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let env = BotTestEnv::new()?;
    let server = MockServer::start().await;
    let response_mock = responses::mount_sse_sequence(
        &server,
        vec![
            exec_sse_response(/*index*/ 0, "first turn done"),
            exec_sse_response(/*index*/ 1, "follow-up done"),
        ],
    )
    .await;

    let first_marker = "bot-first-turn-marker";
    let output = env
        .cmd_with_server(&server)?
        .arg("bot")
        .arg("dispatch")
        .arg(format!("echo {first_marker}"))
        .output()?;
    assert!(
        output.status.success(),
        "dispatch failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let job_id = parse_dispatched_job_id(&output.stdout)?;

    let job_file = env.job_file(&job_id);
    let job = wait_for_job_to_finish(&job_file, Duration::from_secs(120))?;
    assert_eq!(job["status"], "succeeded", "job record: {job}");
    assert_eq!(job["turns"], 1);
    assert_eq!(job["last_message"], "first turn done");
    let thread_id = job["thread_id"]
        .as_str()
        .context("job should record its thread id")?
        .to_string();

    // The events log must contain the JSONL stream from `codex exec --json`.
    let events = std::fs::read_to_string(
        env.bot_dir()
            .join("jobs")
            .join(&job_id)
            .join("events.jsonl"),
    )?;
    assert!(events.contains("thread.started"), "events: {events}");

    // Follow-up goes to THAT worker's thread, not a new one.
    let follow_up_marker = "bot-follow-up-marker";
    env.cmd_with_server(&server)?
        .arg("bot")
        .arg("dispatch")
        .arg("--follow-up")
        .arg(&job_id)
        .arg(format!("echo {follow_up_marker}"))
        .assert()
        .success();

    let deadline = Instant::now() + Duration::from_secs(120);
    let job = loop {
        let job = wait_for_job_to_finish(&job_file, Duration::from_secs(120))?;
        if job["turns"] == 2 {
            break job;
        }
        if Instant::now() >= deadline {
            anyhow::bail!("follow-up turn never finished; latest record: {job}");
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(job["status"], "succeeded", "job record: {job}");
    assert_eq!(
        job["thread_id"],
        thread_id.as_str(),
        "follow-up must reuse the thread"
    );
    assert_eq!(job["last_message"], "follow-up done");

    // The resumed request must carry the first turn's history plus the follow-up.
    let requests = response_mock.requests();
    assert_eq!(requests.len(), 2, "expected exactly two model requests");
    let resumed_request = requests[1].body_json().to_string();
    assert!(resumed_request.contains(first_marker));
    assert!(resumed_request.contains(follow_up_marker));

    env.cmd()?
        .arg("bot")
        .arg("list")
        .assert()
        .success()
        .stdout(contains(job_id.as_str()))
        .stdout(contains("succeeded"));
    Ok(())
}
