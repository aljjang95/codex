//! On-disk layout for the Grok Bot-style dispatcher.
//!
//! Everything lives under a single "bot dir" (default: `$CODEX_HOME/bot`):
//!
//! ```text
//! <bot-dir>/
//!   inbox/<entry-id>.json       pending dispatch requests (new jobs / follow-ups)
//!   jobs/<job-id>/job.json      persistent job record owned by the worker
//!   jobs/<job-id>/events.jsonl  JSONL event stream from `codex exec --json`
//!   jobs/<job-id>/turn-<n>.prompt.txt   prompt delivered on turn <n>
//!   jobs/<job-id>/last-message.txt      final agent message of the latest turn
//!   jobs/<job-id>/worker.log    worker supervisor + exec stderr
//!   routines.toml               user-defined recurring routines
//!   state/routines.json         last-enqueued timestamps per routine
//! ```
//!
//! Write ownership is deliberately simple: the dispatcher (`enqueue`/`tick`)
//! creates `job.json` once before spawning a worker, the worker owns all
//! writes while it is alive, and `tick` only touches the record again when the
//! worker's process is gone (reaping).

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use chrono::DateTime;
use chrono::Utc;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use std::path::PathBuf;

pub const JOB_FILE_NAME: &str = "job.json";
pub const EVENTS_FILE_NAME: &str = "events.jsonl";
pub const LAST_MESSAGE_FILE_NAME: &str = "last-message.txt";
pub const WORKER_LOG_FILE_NAME: &str = "worker.log";
/// Hard cap for the `last_message` excerpt copied into `job.json`.
pub const LAST_MESSAGE_EXCERPT_MAX_BYTES: usize = 4096;

/// Root of the bot state directory plus path helpers for its layout.
#[derive(Debug, Clone)]
pub struct BotHome {
    root: PathBuf,
}

impl BotHome {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn inbox_dir(&self) -> PathBuf {
        self.root.join("inbox")
    }

    pub fn jobs_dir(&self) -> PathBuf {
        self.root.join("jobs")
    }

    pub fn routines_file(&self) -> PathBuf {
        self.root.join("routines.toml")
    }

    pub fn routines_state_file(&self) -> PathBuf {
        self.root.join("state").join("routines.json")
    }

    pub fn job_dir(&self, job_id: &str) -> PathBuf {
        self.jobs_dir().join(job_id)
    }

    pub fn job_file(&self, job_id: &str) -> PathBuf {
        self.job_dir(job_id).join(JOB_FILE_NAME)
    }

    pub fn events_file(&self, job_id: &str) -> PathBuf {
        self.job_dir(job_id).join(EVENTS_FILE_NAME)
    }

    pub fn last_message_file(&self, job_id: &str) -> PathBuf {
        self.job_dir(job_id).join(LAST_MESSAGE_FILE_NAME)
    }

    pub fn worker_log_file(&self, job_id: &str) -> PathBuf {
        self.job_dir(job_id).join(WORKER_LOG_FILE_NAME)
    }

    pub fn turn_prompt_file(&self, job_id: &str, turn: u32) -> PathBuf {
        self.job_dir(job_id).join(format!("turn-{turn}.prompt.txt"))
    }

    pub fn ensure_layout(&self) -> Result<()> {
        for dir in [
            self.root.clone(),
            self.inbox_dir(),
            self.jobs_dir(),
            self.root.join("state"),
        ] {
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }
        Ok(())
    }
}

/// Sandbox level a worker runs with. Mirrors `codex exec --sandbox` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[value(rename_all = "kebab-case")]
pub enum BotSandboxMode {
    ReadOnly,
    #[default]
    WorkspaceWrite,
    /// No sandbox. Only for jobs you would trust with your whole machine.
    DangerFullAccess,
}

impl BotSandboxMode {
    pub fn as_exec_flag(self) -> &'static str {
        match self {
            BotSandboxMode::ReadOnly => "read-only",
            BotSandboxMode::WorkspaceWrite => "workspace-write",
            BotSandboxMode::DangerFullAccess => "danger-full-access",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobStatus {
    /// `job.json` written, worker spawned but it has not reported in yet.
    Starting,
    /// Worker process is executing a turn.
    Running,
    Succeeded,
    Failed,
}

impl JobStatus {
    pub fn is_active(self) -> bool {
        matches!(self, JobStatus::Starting | JobStatus::Running)
    }

    pub fn label(self) -> &'static str {
        match self {
            JobStatus::Starting => "starting",
            JobStatus::Running => "running",
            JobStatus::Succeeded => "succeeded",
            JobStatus::Failed => "failed",
        }
    }
}

/// Persistent record for one background job (one `codex exec` thread).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    /// Prompt of the first turn. Follow-up prompts live in `turn-<n>.prompt.txt`.
    pub prompt: String,
    pub cwd: PathBuf,
    pub sandbox: BotSandboxMode,
    /// Extra args passed through to `codex exec` (e.g. `-c key=value`, `--model`).
    pub codex_args: Vec<String>,
    /// `cli` or `routine:<name>`.
    pub source: String,
    pub status: JobStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// PID of the worker supervisor process while it is alive.
    pub pid: Option<u32>,
    /// Thread id reported by `codex exec` (`thread.started`); used for `exec resume`.
    pub thread_id: Option<String>,
    /// Number of turns delivered to this job so far.
    pub turns: u32,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    /// Bounded excerpt of the latest final agent message.
    pub last_message: Option<String>,
}

/// A pending request in the inbox, waiting for `tick` (or `dispatch`) to act.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum InboxEntry {
    /// Start a brand-new job (a new `codex exec` thread).
    NewJob {
        id: String,
        prompt: String,
        cwd: PathBuf,
        sandbox: BotSandboxMode,
        codex_args: Vec<String>,
        source: String,
        created_at: DateTime<Utc>,
    },
    /// Deliver another prompt to an existing job's thread (`codex exec resume`).
    FollowUp {
        id: String,
        job_id: String,
        prompt: String,
        created_at: DateTime<Utc>,
    },
}

impl InboxEntry {
    pub fn id(&self) -> &str {
        match self {
            InboxEntry::NewJob { id, .. } | InboxEntry::FollowUp { id, .. } => id,
        }
    }
}

/// Generates sortable ids like `jb-20260816-101530-1a2b3c` so lexicographic
/// inbox order matches FIFO order.
pub fn new_id(now: DateTime<Utc>) -> String {
    let stamp = now.format("%Y%m%d-%H%M%S");
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let short = &suffix[..6];
    format!("jb-{stamp}-{short}")
}

/// Atomically writes `contents` to `path` via a sibling temp file + rename.
fn write_atomically(path: &Path, contents: &str) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("failed to create {}", parent.display()))?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string()),
        std::process::id()
    ));
    std::fs::write(&tmp, contents).with_context(|| format!("failed to write {}", tmp.display()))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("failed to replace {}", path.display()));
    }
    Ok(())
}

pub fn save_job(home: &BotHome, job: &JobRecord) -> Result<()> {
    let contents = serde_json::to_string_pretty(job).context("failed to serialize job record")?;
    write_atomically(&home.job_file(&job.id), &contents)
}

pub fn load_job(home: &BotHome, job_id: &str) -> Result<JobRecord> {
    let path = home.job_file(job_id);
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&contents).with_context(|| format!("invalid job record {job_id}"))
}

/// All job records sorted by id (== creation order).
pub fn list_jobs(home: &BotHome) -> Result<Vec<JobRecord>> {
    let jobs_dir = home.jobs_dir();
    if !jobs_dir.exists() {
        return Ok(Vec::new());
    }
    let mut ids: Vec<String> = std::fs::read_dir(&jobs_dir)
        .with_context(|| format!("failed to read {}", jobs_dir.display()))?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let is_dir = entry.file_type().ok()?.is_dir();
            let has_record = entry.path().join(JOB_FILE_NAME).is_file();
            (is_dir && has_record).then(|| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    ids.sort();
    ids.iter().map(|id| load_job(home, id)).collect()
}

pub fn save_inbox_entry(home: &BotHome, entry: &InboxEntry) -> Result<PathBuf> {
    let path = home.inbox_dir().join(format!("{}.json", entry.id()));
    if path.exists() {
        bail!("inbox entry {} already exists", entry.id());
    }
    let contents =
        serde_json::to_string_pretty(entry).context("failed to serialize inbox entry")?;
    write_atomically(&path, &contents)?;
    Ok(path)
}

/// Pending inbox entries with their file paths, in FIFO (filename) order.
pub fn list_inbox(home: &BotHome) -> Result<Vec<(PathBuf, InboxEntry)>> {
    let inbox_dir = home.inbox_dir();
    if !inbox_dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&inbox_dir)
        .with_context(|| format!("failed to read {}", inbox_dir.display()))?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension().is_some_and(|ext| ext == "json")
                && !path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with('.')))
            .then_some(path)
        })
        .collect();
    paths.sort();
    let mut entries = Vec::with_capacity(paths.len());
    for path in paths {
        let contents = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let entry: InboxEntry = serde_json::from_str(&contents)
            .with_context(|| format!("invalid inbox entry {}", path.display()))?;
        entries.push((path, entry));
    }
    Ok(entries)
}

/// Truncates a final agent message to the bounded excerpt stored in `job.json`.
pub fn last_message_excerpt(message: &str) -> String {
    let trimmed = message.trim();
    if trimmed.len() <= LAST_MESSAGE_EXCERPT_MAX_BYTES {
        return trimmed.to_string();
    }
    let mut cut = LAST_MESSAGE_EXCERPT_MAX_BYTES;
    while !trimmed.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &trimmed[..cut])
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
