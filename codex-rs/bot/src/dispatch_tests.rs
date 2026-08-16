use super::*;
use crate::store::BotSandboxMode;
use crate::store::InboxEntry;
use crate::store::JobStatus;
use chrono::TimeZone;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

fn test_home() -> (TempDir, BotHome) {
    let dir = TempDir::new().expect("create temp dir");
    let home = BotHome::new(dir.path().join("bot"));
    home.ensure_layout().expect("create layout");
    (dir, home)
}

fn params(prompt: &str) -> NewJobParams {
    NewJobParams {
        prompt: prompt.to_string(),
        cwd: std::env::temp_dir(),
        sandbox: BotSandboxMode::WorkspaceWrite,
        codex_args: Vec::new(),
        source: "cli".to_string(),
    }
}

fn finished_job(home: &BotHome, id: &str, thread_id: Option<&str>) -> JobRecord {
    let now = Utc.with_ymd_and_hms(2026, 8, 16, 10, 0, 0).unwrap();
    let job = JobRecord {
        id: id.to_string(),
        prompt: "p".to_string(),
        cwd: std::env::temp_dir(),
        sandbox: BotSandboxMode::WorkspaceWrite,
        codex_args: Vec::new(),
        source: "cli".to_string(),
        status: JobStatus::Succeeded,
        created_at: now,
        updated_at: now,
        started_at: Some(now),
        finished_at: Some(now),
        pid: None,
        thread_id: thread_id.map(str::to_string),
        turns: 1,
        exit_code: Some(0),
        error: None,
        last_message: Some("done".to_string()),
    };
    save_job(home, &job).expect("save job");
    job
}

#[test]
fn enqueue_new_job_writes_inbox_entry() {
    let (_dir, home) = test_home();
    let entry = enqueue_new_job(&home, params("do the thing")).expect("enqueue");
    let listed = list_inbox(&home).expect("list inbox");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].1, entry);
}

#[test]
fn enqueue_follow_up_requires_existing_job() {
    let (_dir, home) = test_home();
    assert!(enqueue_follow_up(&home, "jb-missing", "more".to_string()).is_err());

    let job = finished_job(&home, "jb-20260816-100000-aaaaaa", Some("thread-1"));
    let entry = enqueue_follow_up(&home, &job.id, "more".to_string()).expect("enqueue follow-up");
    match entry {
        InboxEntry::FollowUp { job_id, prompt, .. } => {
            assert_eq!(
                (job_id.as_str(), prompt.as_str()),
                (job.id.as_str(), "more")
            );
        }
        InboxEntry::NewJob { .. } => panic!("expected follow-up entry"),
    }
}

#[test]
fn follow_up_waits_while_parent_is_mid_turn() {
    let (_dir, home) = test_home();
    let mut job = finished_job(&home, "jb-20260816-100000-bbbbbb", Some("thread-1"));
    job.status = JobStatus::Running;
    job.pid = Some(std::process::id());
    save_job(&home, &job).expect("save running job");

    let entry = enqueue_follow_up(&home, &job.id, "more".to_string()).expect("enqueue");
    let entry_path = home.inbox_dir().join(format!("{}.json", entry.id()));
    let outcome = start_entry(&home, &entry_path, &entry).expect("start entry");
    assert_eq!(
        outcome,
        StartOutcome::Waiting {
            reason: format!("job {} is mid-turn; follow-up stays queued", job.id),
        }
    );
    // Entry must stay queued for the next tick.
    assert_eq!(list_inbox(&home).expect("list inbox").len(), 1);
}

#[test]
fn follow_up_to_thread_less_job_is_rejected() {
    let (_dir, home) = test_home();
    let job = finished_job(&home, "jb-20260816-100000-cccccc", /*thread_id*/ None);
    let entry = enqueue_follow_up(&home, &job.id, "more".to_string()).expect("enqueue");
    let entry_path = home.inbox_dir().join(format!("{}.json", entry.id()));
    let outcome = start_entry(&home, &entry_path, &entry).expect("start entry");
    assert_eq!(
        outcome,
        StartOutcome::Rejected {
            reason: format!("job {} has no thread to resume", job.id),
        }
    );
    assert_eq!(list_inbox(&home).expect("list inbox").len(), 0);
}

#[test]
fn tick_dry_run_reports_without_mutating() {
    let (_dir, home) = test_home();
    enqueue_new_job(&home, params("queued work")).expect("enqueue");
    std::fs::write(
        home.routines_file(),
        r#"
[[routines]]
name = "hourly"
prompt = "check things"
every = "1h"
"#,
    )
    .expect("write routines");

    let report = run_tick(
        &home,
        TickOptions {
            dry_run: true,
            max_parallel: 4,
        },
    )
    .expect("dry-run tick");

    assert!(
        report
            .iter()
            .any(|line| line.contains("would enqueue routine hourly")),
        "missing routine line: {report:?}"
    );
    assert!(
        report
            .iter()
            .any(|line| line.contains("would start worker for")),
        "missing job line: {report:?}"
    );
    // Nothing may change on disk in dry-run mode.
    assert_eq!(list_inbox(&home).expect("list inbox").len(), 1);
    assert_eq!(list_jobs(&home).expect("list jobs").len(), 0);
    assert!(!home.routines_state_file().exists());
}

#[test]
fn tick_respects_max_parallel() {
    let (_dir, home) = test_home();
    let mut busy = finished_job(&home, "jb-20260816-100000-dddddd", Some("thread-1"));
    busy.status = JobStatus::Running;
    busy.pid = Some(std::process::id());
    save_job(&home, &busy).expect("save running job");
    enqueue_new_job(&home, params("queued work")).expect("enqueue");

    let report = run_tick(
        &home,
        TickOptions {
            dry_run: false,
            max_parallel: 1,
        },
    )
    .expect("tick");
    assert!(
        report
            .iter()
            .any(|line| line.contains("stays queued: 1 of 1 workers busy")),
        "missing capacity line: {report:?}"
    );
    assert_eq!(list_inbox(&home).expect("list inbox").len(), 1);
}

#[test]
fn claimed_entries_cannot_be_started_twice() {
    let (_dir, home) = test_home();
    let job = finished_job(&home, "jb-20260816-100000-ffffff", Some("thread-1"));
    let entry = enqueue_follow_up(&home, &job.id, "more".to_string()).expect("enqueue");
    let entry_path = home.inbox_dir().join(format!("{}.json", entry.id()));

    // Simulate another dispatcher having claimed the entry first.
    let claimed = claim_entry(&entry_path).expect("claim").expect("claimable");
    assert_eq!(
        start_entry(&home, &entry_path, &entry).expect("start entry"),
        StartOutcome::AlreadyClaimed
    );
    // Second claim attempt also loses.
    assert_eq!(claim_entry(&entry_path).expect("claim"), None);
    std::fs::remove_file(claimed).expect("cleanup");
}

#[test]
fn waiting_follow_up_is_requeued_after_claim() {
    let (_dir, home) = test_home();
    let mut job = finished_job(&home, "jb-20260816-100000-gggggg", Some("thread-1"));
    job.status = JobStatus::Running;
    job.pid = Some(std::process::id());
    save_job(&home, &job).expect("save running job");

    let entry = enqueue_follow_up(&home, &job.id, "more".to_string()).expect("enqueue");
    let entry_path = home.inbox_dir().join(format!("{}.json", entry.id()));
    let outcome = start_entry(&home, &entry_path, &entry).expect("start entry");
    assert!(matches!(outcome, StartOutcome::Waiting { .. }));
    // The original inbox file is back in place for the next tick.
    assert!(entry_path.exists());
}

#[test]
fn concurrent_ticks_skip_when_lock_is_held() {
    let (_dir, home) = test_home();
    let lock = try_acquire_tick_lock(&home).expect("lock").expect("free");
    let report = run_tick(
        &home,
        TickOptions {
            dry_run: false,
            max_parallel: 4,
        },
    )
    .expect("tick");
    assert_eq!(
        report,
        vec!["another dispatcher tick is in progress; skipped".to_string()]
    );
    drop(lock);

    // Once released, ticks proceed normally.
    let report = run_tick(
        &home,
        TickOptions {
            dry_run: false,
            max_parallel: 4,
        },
    )
    .expect("tick");
    assert_eq!(report, vec!["nothing to do".to_string()]);
}

#[test]
fn reap_reason_detects_dead_and_stale_workers() {
    let now = Utc.with_ymd_and_hms(2026, 8, 16, 10, 0, 0).unwrap();
    let (_dir, home) = test_home();
    let mut job = finished_job(&home, "jb-20260816-100000-eeeeee", Some("thread-1"));

    job.status = JobStatus::Running;
    job.pid = Some(1234);
    assert_eq!(
        reap_reason(&job, now, |_| false),
        Some("worker process 1234 exited without recording a result".to_string())
    );
    assert_eq!(reap_reason(&job, now, |_| true), None);

    job.status = JobStatus::Starting;
    job.pid = None;
    job.updated_at = now - Duration::minutes(11);
    assert_eq!(
        reap_reason(&job, now, |_| true),
        Some("worker never reported in".to_string())
    );
    job.updated_at = now - Duration::minutes(1);
    assert_eq!(reap_reason(&job, now, |_| true), None);

    job.status = JobStatus::Succeeded;
    job.pid = None;
    assert_eq!(reap_reason(&job, now, |_| false), None);
}
