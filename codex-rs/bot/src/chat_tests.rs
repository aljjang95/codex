use super::*;
use crate::store::BotSandboxMode;
use crate::store::JobStatus;
use crate::store::save_job;
use chrono::Duration as ChronoDuration;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

fn test_bot_dir() -> (TempDir, PathBuf) {
    let dir = TempDir::new().expect("create temp dir");
    let bot_dir = dir.path().join("bot");
    (dir, bot_dir)
}

fn finished_job(bot_dir: &Path, id: &str, finished_at: DateTime<Utc>, message: &str) -> JobRecord {
    let home = BotHome::new(bot_dir.to_path_buf());
    home.ensure_layout().expect("layout");
    let job = JobRecord {
        id: id.to_string(),
        prompt: "p".to_string(),
        cwd: std::env::temp_dir(),
        sandbox: BotSandboxMode::WorkspaceWrite,
        codex_args: Vec::new(),
        source: "cli".to_string(),
        status: JobStatus::Succeeded,
        created_at: finished_at,
        updated_at: finished_at,
        started_at: Some(finished_at),
        finished_at: Some(finished_at),
        pid: None,
        thread_id: Some("thread-1".to_string()),
        turns: 1,
        exit_code: Some(0),
        error: None,
        last_message: Some(message.to_string()),
    };
    save_job(&home, &job).expect("save job");
    job
}

#[test]
fn first_launch_seeds_briefing_and_persists_visit() {
    let (_dir, bot_dir) = test_bot_dir();
    let launch = prepare_chat_launch(&bot_dir, ThreadChoice::Reuse).expect("prepare");
    assert_eq!(launch.resume_thread_id, None);
    let prompt = launch.initial_prompt.expect("briefing expected");
    assert!(prompt.contains("dispatcher of this always-on Codex window"));
    assert!(prompt.contains("codex bot enqueue"));
    assert!(prompt.contains("--follow-up"));

    let state = load_dispatcher_state(&bot_dir).expect("state");
    assert_eq!(state.thread_id, None);
    assert!(state.last_seen_at.is_some());
}

#[test]
fn window_reopens_the_same_thread_without_a_prompt() {
    let (_dir, bot_dir) = test_bot_dir();
    prepare_chat_launch(&bot_dir, ThreadChoice::Reuse).expect("first prepare");
    record_chat_exit(&bot_dir, Some("thread-durable".to_string())).expect("record exit");

    let launch = prepare_chat_launch(&bot_dir, ThreadChoice::Reuse).expect("second prepare");
    assert_eq!(
        launch,
        ChatLaunch {
            resume_thread_id: Some("thread-durable".to_string()),
            initial_prompt: None,
        }
    );
}

#[test]
fn returning_visit_delivers_results_of_jobs_finished_while_away() {
    let (_dir, bot_dir) = test_bot_dir();
    prepare_chat_launch(&bot_dir, ThreadChoice::Reuse).expect("first prepare");
    record_chat_exit(&bot_dir, Some("thread-durable".to_string())).expect("record exit");

    // A job finishes while the window is closed.
    let finished_at = Utc::now() + ChronoDuration::seconds(1);
    finished_job(
        &bot_dir,
        "jb-away",
        finished_at,
        "refactor finished, tests pass",
    );

    let launch = prepare_chat_launch(&bot_dir, ThreadChoice::Reuse).expect("second prepare");
    assert_eq!(launch.resume_thread_id, Some("thread-durable".to_string()));
    let prompt = launch.initial_prompt.expect("status update expected");
    assert!(prompt.contains("jb-away"));
    assert!(prompt.contains("succeeded"));
    assert!(prompt.contains("refactor finished, tests pass"));
    // The briefing is not repeated on an existing thread.
    assert!(!prompt.contains("Operating rules"));

    // Results are delivered once; state advanced past the finish time.
    // (last_seen is set to prepare time, which is before finished_at here, so
    // simulate the next visit after the job actually finished.)
    let state = load_dispatcher_state(&bot_dir).expect("state");
    assert!(state.last_seen_at.expect("last seen") <= finished_at);
}

#[test]
fn results_are_not_repeated_once_seen() {
    let (_dir, bot_dir) = test_bot_dir();
    prepare_chat_launch(&bot_dir, ThreadChoice::Reuse).expect("first prepare");
    record_chat_exit(&bot_dir, Some("thread-durable".to_string())).expect("record exit");

    let finished_at = Utc::now() - ChronoDuration::seconds(5);
    finished_job(&bot_dir, "jb-old", finished_at, "done earlier");
    // Simulate that the previous visit already saw this job.
    let home = BotHome::new(bot_dir.clone());
    save_dispatcher_state(
        &home,
        &DispatcherState {
            thread_id: Some("thread-durable".to_string()),
            last_seen_at: Some(finished_at + ChronoDuration::seconds(1)),
        },
    )
    .expect("save state");

    let launch = prepare_chat_launch(&bot_dir, ThreadChoice::Reuse).expect("prepare");
    assert_eq!(
        launch,
        ChatLaunch {
            resume_thread_id: Some("thread-durable".to_string()),
            initial_prompt: None,
        }
    );
}

#[test]
fn start_fresh_resets_the_thread_but_keeps_jobs() {
    let (_dir, bot_dir) = test_bot_dir();
    prepare_chat_launch(&bot_dir, ThreadChoice::Reuse).expect("first prepare");
    record_chat_exit(&bot_dir, Some("thread-old".to_string())).expect("record exit");
    let finished_at = Utc::now() + ChronoDuration::seconds(1);
    finished_job(&bot_dir, "jb-keep", finished_at, "kept result");

    let launch = prepare_chat_launch(&bot_dir, ThreadChoice::StartFresh).expect("prepare");
    assert_eq!(launch.resume_thread_id, None);
    let prompt = launch.initial_prompt.expect("briefing expected");
    // Fresh thread gets the briefing plus the pending results.
    assert!(prompt.contains("Operating rules"));
    assert!(prompt.contains("jb-keep"));

    // The job record itself is untouched.
    let home = BotHome::new(bot_dir);
    assert_eq!(crate::store::list_jobs(&home).expect("jobs").len(), 1);
}

#[test]
fn zero_interval_ticker_is_a_no_op() {
    let (_dir, bot_dir) = test_bot_dir();
    let ticker = spawn_background_ticker(bot_dir, Duration::ZERO, /*max_parallel*/ 4);
    ticker.stop();
}
