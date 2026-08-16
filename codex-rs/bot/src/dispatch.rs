//! Dispatcher logic: enqueue requests, tick the inbox, spawn detached workers.
//!
//! The dispatcher never blocks on model work. `dispatch` and `tick` only write
//! small files and spawn `codex bot worker` processes that run unattended in
//! the background; several independent jobs can run in parallel.

use crate::store::BotHome;
use crate::store::BotSandboxMode;
use crate::store::InboxEntry;
use crate::store::JobRecord;
use crate::store::JobStatus;
use crate::store::list_inbox;
use crate::store::list_jobs;
use crate::store::load_job;
use crate::store::new_id;
use crate::store::save_inbox_entry;
use crate::store::save_job;
use anyhow::Context;
use anyhow::Result;
use chrono::DateTime;
use chrono::Duration;
use chrono::Utc;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

/// A `Starting` job whose worker never reported in within this window is
/// considered dead and is failed by the next tick.
const STALE_STARTING_TIMEOUT_MINUTES: i64 = 10;

/// Parameters for a brand-new job.
#[derive(Debug, Clone)]
pub struct NewJobParams {
    pub prompt: String,
    pub cwd: PathBuf,
    pub sandbox: BotSandboxMode,
    pub codex_args: Vec<String>,
    pub source: String,
}

/// Writes a new-job request into the inbox and returns the entry.
pub fn enqueue_new_job(home: &BotHome, params: NewJobParams) -> Result<InboxEntry> {
    home.ensure_layout()?;
    let now = Utc::now();
    let entry = InboxEntry::NewJob {
        id: new_id(now),
        prompt: params.prompt,
        cwd: params.cwd,
        sandbox: params.sandbox,
        codex_args: params.codex_args,
        source: params.source,
        created_at: now,
    };
    save_inbox_entry(home, &entry)?;
    Ok(entry)
}

/// Writes a follow-up request for an existing job into the inbox.
///
/// The follow-up is delivered to that job's thread (`codex exec resume`), not
/// to a new worker. If the job is mid-turn the entry waits in the inbox until
/// the turn finishes.
pub fn enqueue_follow_up(home: &BotHome, job_id: &str, prompt: String) -> Result<InboxEntry> {
    home.ensure_layout()?;
    let job = load_job(home, job_id).with_context(|| format!("unknown job {job_id}"))?;
    let now = Utc::now();
    let entry = InboxEntry::FollowUp {
        id: new_id(now),
        job_id: job.id,
        prompt,
        created_at: now,
    };
    save_inbox_entry(home, &entry)?;
    Ok(entry)
}

/// Outcome of trying to act on one inbox entry.
#[derive(Debug, PartialEq, Eq)]
pub enum StartOutcome {
    /// A detached worker was spawned; the entry was consumed.
    Started { job_id: String, turn: u32 },
    /// The entry stays in the inbox for a later tick.
    Waiting { reason: String },
    /// The entry can never run; it was removed from the inbox.
    Rejected { reason: String },
    /// Another dispatcher (embedded ticker, scheduled tick, or a concurrent
    /// `dispatch`) claimed the entry first; nothing to do.
    AlreadyClaimed,
}

/// Attempts to start one inbox entry immediately (used by `dispatch` and by
/// `tick` for each drained entry). Capacity limits are the caller's concern.
///
/// The entry is first *claimed* by atomically renaming its inbox file, so
/// concurrent dispatchers (the in-window ticker, a scheduled tick, and
/// `codex bot dispatch`) can never start the same entry twice.
pub fn start_entry(home: &BotHome, entry_path: &Path, entry: &InboxEntry) -> Result<StartOutcome> {
    let Some(claimed_path) = claim_entry(entry_path)? else {
        return Ok(StartOutcome::AlreadyClaimed);
    };
    match entry {
        InboxEntry::NewJob {
            id,
            prompt,
            cwd,
            sandbox,
            codex_args,
            source,
            created_at,
        } => {
            let now = Utc::now();
            let job = JobRecord {
                id: id.clone(),
                prompt: prompt.clone(),
                cwd: cwd.clone(),
                sandbox: *sandbox,
                codex_args: codex_args.clone(),
                source: source.clone(),
                status: JobStatus::Starting,
                created_at: *created_at,
                updated_at: now,
                started_at: None,
                finished_at: None,
                pid: None,
                thread_id: None,
                turns: 0,
                exit_code: None,
                error: None,
                last_message: None,
            };
            std::fs::create_dir_all(home.job_dir(id))
                .with_context(|| format!("failed to create job dir for {id}"))?;
            std::fs::write(home.turn_prompt_file(id, /*turn*/ 1), prompt)
                .with_context(|| format!("failed to write prompt for {id}"))?;
            save_job(home, &job)?;
            if let Err(err) = spawn_worker(home, id, /*turn*/ 1) {
                let mut failed = job;
                failed.status = JobStatus::Failed;
                failed.error = Some(format!("failed to spawn worker: {err:#}"));
                failed.updated_at = Utc::now();
                save_job(home, &failed)?;
                remove_entry(&claimed_path)?;
                return Err(err);
            }
            remove_entry(&claimed_path)?;
            Ok(StartOutcome::Started {
                job_id: id.clone(),
                turn: 1,
            })
        }
        InboxEntry::FollowUp { job_id, prompt, .. } => {
            let Ok(mut job) = load_job(home, job_id) else {
                remove_entry(&claimed_path)?;
                return Ok(StartOutcome::Rejected {
                    reason: format!("job {job_id} does not exist"),
                });
            };
            if job.status.is_active() {
                // Put the entry back so a later tick delivers it once the
                // current turn ends.
                std::fs::rename(&claimed_path, entry_path).with_context(|| {
                    format!("failed to requeue inbox entry {}", entry_path.display())
                })?;
                return Ok(StartOutcome::Waiting {
                    reason: format!("job {job_id} is mid-turn; follow-up stays queued"),
                });
            }
            if job.thread_id.is_none() {
                remove_entry(&claimed_path)?;
                return Ok(StartOutcome::Rejected {
                    reason: format!("job {job_id} has no thread to resume"),
                });
            }
            let turn = job.turns + 1;
            std::fs::write(home.turn_prompt_file(job_id, turn), prompt)
                .with_context(|| format!("failed to write prompt for {job_id}"))?;
            job.status = JobStatus::Starting;
            job.updated_at = Utc::now();
            save_job(home, &job)?;
            if let Err(err) = spawn_worker(home, job_id, turn) {
                job.status = JobStatus::Failed;
                job.error = Some(format!("failed to spawn worker: {err:#}"));
                job.updated_at = Utc::now();
                save_job(home, &job)?;
                remove_entry(&claimed_path)?;
                return Err(err);
            }
            remove_entry(&claimed_path)?;
            Ok(StartOutcome::Started {
                job_id: job_id.clone(),
                turn,
            })
        }
    }
}

/// Atomically claims an inbox entry by renaming it out of the inbox listing.
/// Returns `None` when another dispatcher claimed it first.
fn claim_entry(entry_path: &Path) -> Result<Option<PathBuf>> {
    let claimed = entry_path.with_extension("claimed");
    match std::fs::rename(entry_path, &claimed) {
        Ok(()) => Ok(Some(claimed)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("failed to claim {}", entry_path.display())),
    }
}

fn remove_entry(entry_path: &Path) -> Result<()> {
    std::fs::remove_file(entry_path)
        .with_context(|| format!("failed to remove inbox entry {}", entry_path.display()))
}

/// Spawns a detached `codex bot worker` process for one turn of one job.
fn spawn_worker(home: &BotHome, job_id: &str, turn: u32) -> Result<u32> {
    let codex_bin = std::env::current_exe().context("failed to resolve current executable")?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.worker_log_file(job_id))
        .context("failed to open worker log")?;
    let mut command = Command::new(codex_bin);
    command
        .arg("bot")
        .arg("worker")
        .arg("--bot-dir")
        .arg(home.root())
        .arg("--job-id")
        .arg(job_id)
        .arg("--turn")
        .arg(turn.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().context("failed to clone log")?))
        .stderr(Stdio::from(log));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Detach from the dispatcher's process group so Ctrl-C in an
        // interactive shell does not kill running workers.
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let child = command.spawn().context("failed to spawn worker")?;
    Ok(child.id())
}

#[derive(Debug, Clone, Copy)]
pub struct TickOptions {
    pub dry_run: bool,
    pub max_parallel: usize,
}

/// One pass over the inbox and routines. Returns human-readable report lines.
pub fn run_tick(home: &BotHome, options: TickOptions) -> Result<Vec<String>> {
    home.ensure_layout()?;
    let _lock = if options.dry_run {
        None
    } else {
        match try_acquire_tick_lock(home)? {
            Some(lock) => Some(lock),
            None => {
                return Ok(vec![
                    "another dispatcher tick is in progress; skipped".to_string(),
                ]);
            }
        }
    };
    let now = Utc::now();
    let mut report = Vec::new();

    // 1) Reap workers that died without recording a result.
    for job in list_jobs(home)? {
        if let Some(reason) = reap_reason(&job, now, pid_alive) {
            if options.dry_run {
                report.push(format!("would mark {} failed: {reason}", job.id));
                continue;
            }
            let mut failed = job;
            failed.status = JobStatus::Failed;
            failed.error = Some(reason.clone());
            failed.pid = None;
            failed.updated_at = now;
            save_job(home, &failed)?;
            report.push(format!("marked {} failed: {reason}", failed.id));
        }
    }

    // 2) Enqueue due routines.
    let routines_file = crate::routines::load_routines(home)?;
    let mut routines_state = crate::routines::load_state(home)?;
    let mut routines_changed = false;
    for routine in crate::routines::due_routines(&routines_file, &routines_state, now) {
        if options.dry_run {
            report.push(format!("would enqueue routine {}", routine.name));
            continue;
        }
        let cwd = match &routine.cwd {
            Some(cwd) => cwd.clone(),
            None => std::env::current_dir().context("failed to resolve current dir")?,
        };
        let entry = enqueue_new_job(
            home,
            NewJobParams {
                prompt: routine.prompt.clone(),
                cwd,
                sandbox: routine.sandbox.unwrap_or_default(),
                codex_args: Vec::new(),
                source: format!("routine:{}", routine.name),
            },
        )?;
        routines_state
            .last_enqueued
            .insert(routine.name.clone(), now);
        routines_changed = true;
        report.push(format!(
            "enqueued routine {} as {}",
            routine.name,
            entry.id()
        ));
    }
    if routines_changed {
        crate::routines::save_state(home, &routines_state)?;
    }

    // 3) Drain the inbox while respecting the parallelism cap.
    let mut active = list_jobs(home)?
        .iter()
        .filter(|job| job.status.is_active())
        .count();
    for (entry_path, entry) in list_inbox(home)? {
        if active >= options.max_parallel {
            report.push(format!(
                "{} stays queued: {} of {} workers busy",
                entry.id(),
                active,
                options.max_parallel
            ));
            continue;
        }
        if options.dry_run {
            report.push(dry_run_line(home, &entry));
            continue;
        }
        match start_entry(home, &entry_path, &entry)? {
            StartOutcome::Started { job_id, turn } => {
                active += 1;
                report.push(format!("started worker for {job_id} (turn {turn})"));
            }
            StartOutcome::Waiting { reason } => report.push(format!("{}: {reason}", entry.id())),
            StartOutcome::Rejected { reason } => {
                report.push(format!("rejected {}: {reason}", entry.id()));
            }
            StartOutcome::AlreadyClaimed => {
                report.push(format!("{} was claimed by another dispatcher", entry.id()));
            }
        }
    }

    if report.is_empty() {
        report.push("nothing to do".to_string());
    }
    Ok(report)
}

fn dry_run_line(home: &BotHome, entry: &InboxEntry) -> String {
    match entry {
        InboxEntry::NewJob { id, .. } => format!("would start worker for {id} (turn 1)"),
        InboxEntry::FollowUp { id, job_id, .. } => match load_job(home, job_id) {
            Ok(job) if job.status.is_active() => {
                format!("{id}: job {job_id} is mid-turn; follow-up stays queued")
            }
            Ok(job) => format!(
                "would resume job {job_id} (turn {turn})",
                turn = job.turns + 1
            ),
            Err(_) => format!("would reject {id}: job {job_id} does not exist"),
        },
    }
}

/// Holds `state/tick.lock` while a non-dry tick runs, so the in-window
/// ticker and scheduled ticks never process routines concurrently.
struct TickLock {
    path: PathBuf,
}

impl Drop for TickLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Tries to take the tick lock. Returns `None` when another live process
/// holds it; a lock left behind by a dead process is replaced.
fn try_acquire_tick_lock(home: &BotHome) -> Result<Option<TickLock>> {
    let path = home.root().join("state").join("tick.lock");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    for _ in 0..2 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                let _ = write!(file, "{}", std::process::id());
                return Ok(Some(TickLock { path }));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let holder = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|contents| contents.trim().parse::<u32>().ok());
                match holder {
                    Some(pid) if pid_alive(pid) => return Ok(None),
                    _ => {
                        // Stale lock from a dead process; remove and retry.
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to create tick lock {}", path.display()));
            }
        }
    }
    Ok(None)
}

/// Decides whether a job's worker died without recording a result.
/// `pid_alive` is injected so tests can simulate dead processes.
fn reap_reason(
    job: &JobRecord,
    now: DateTime<Utc>,
    pid_alive: impl Fn(u32) -> bool,
) -> Option<String> {
    match (job.status, job.pid) {
        (JobStatus::Running, Some(pid)) if !pid_alive(pid) => Some(format!(
            "worker process {pid} exited without recording a result"
        )),
        (JobStatus::Starting, None)
            if now - job.updated_at > Duration::minutes(STALE_STARTING_TIMEOUT_MINUTES) =>
        {
            Some("worker never reported in".to_string())
        }
        _ => None,
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    let ret = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if ret == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::STILL_ACTIVE;
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(test)]
#[path = "dispatch_tests.rs"]
mod tests;
