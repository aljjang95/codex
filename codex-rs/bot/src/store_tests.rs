use super::*;
use chrono::TimeZone;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

fn test_home() -> (TempDir, BotHome) {
    let dir = TempDir::new().expect("create temp dir");
    let home = BotHome::new(dir.path().join("bot"));
    home.ensure_layout().expect("create layout");
    (dir, home)
}

fn sample_job(home: &BotHome, id: &str) -> JobRecord {
    let now = Utc.with_ymd_and_hms(2026, 8, 16, 10, 15, 30).unwrap();
    JobRecord {
        id: id.to_string(),
        prompt: "summarize the repo".to_string(),
        cwd: home.root().to_path_buf(),
        sandbox: BotSandboxMode::WorkspaceWrite,
        codex_args: vec!["-c".to_string(), "model=\"gpt-test\"".to_string()],
        source: "cli".to_string(),
        status: JobStatus::Starting,
        created_at: now,
        updated_at: now,
        started_at: None,
        finished_at: None,
        pid: None,
        thread_id: None,
        turns: 0,
        exit_code: None,
        error: None,
        last_message: None,
    }
}

#[test]
fn new_ids_are_lexicographically_ordered_by_time() {
    let earlier = Utc.with_ymd_and_hms(2026, 8, 16, 10, 15, 30).unwrap();
    let later = Utc.with_ymd_and_hms(2026, 8, 16, 10, 15, 31).unwrap();
    let earlier_id = new_id(earlier);
    let later_id = new_id(later);
    assert!(earlier_id.starts_with("jb-20260816-101530-"));
    assert!(earlier_id < later_id);
}

#[test]
fn job_record_round_trips_through_disk() {
    let (_dir, home) = test_home();
    let job = sample_job(&home, "jb-20260816-101530-abc123");
    save_job(&home, &job).expect("save job");
    let loaded = load_job(&home, &job.id).expect("load job");
    assert_eq!(loaded, job);
    assert_eq!(list_jobs(&home).expect("list jobs"), vec![job]);
}

#[test]
fn inbox_entries_list_in_fifo_order() {
    let (_dir, home) = test_home();
    let first = InboxEntry::NewJob {
        id: "jb-20260816-101530-aaaaaa".to_string(),
        prompt: "first".to_string(),
        cwd: home.root().to_path_buf(),
        sandbox: BotSandboxMode::default(),
        codex_args: Vec::new(),
        source: "cli".to_string(),
        created_at: Utc.with_ymd_and_hms(2026, 8, 16, 10, 15, 30).unwrap(),
    };
    let second = InboxEntry::FollowUp {
        id: "jb-20260816-101531-bbbbbb".to_string(),
        job_id: "jb-20260816-101530-aaaaaa".to_string(),
        prompt: "second".to_string(),
        created_at: Utc.with_ymd_and_hms(2026, 8, 16, 10, 15, 31).unwrap(),
    };
    // Save out of order; listing must still be FIFO by id.
    save_inbox_entry(&home, &second).expect("save second");
    save_inbox_entry(&home, &first).expect("save first");
    let entries: Vec<InboxEntry> = list_inbox(&home)
        .expect("list inbox")
        .into_iter()
        .map(|(_, entry)| entry)
        .collect();
    assert_eq!(entries, vec![first, second]);
}

#[test]
fn duplicate_inbox_entry_is_rejected() {
    let (_dir, home) = test_home();
    let entry = InboxEntry::FollowUp {
        id: "jb-20260816-101530-cccccc".to_string(),
        job_id: "jb-x".to_string(),
        prompt: "again".to_string(),
        created_at: Utc.with_ymd_and_hms(2026, 8, 16, 10, 15, 30).unwrap(),
    };
    save_inbox_entry(&home, &entry).expect("first save");
    assert!(save_inbox_entry(&home, &entry).is_err());
}

#[test]
fn last_message_excerpt_is_bounded() {
    let short = "all done";
    assert_eq!(last_message_excerpt(short), short);
    let long = "가".repeat(LAST_MESSAGE_EXCERPT_MAX_BYTES);
    let excerpt = last_message_excerpt(&long);
    assert!(excerpt.len() <= LAST_MESSAGE_EXCERPT_MAX_BYTES + '…'.len_utf8());
    assert!(excerpt.ends_with('…'));
}
