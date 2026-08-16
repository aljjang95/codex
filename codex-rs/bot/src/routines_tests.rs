use super::*;
use chrono::TimeZone;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

#[test]
fn parse_interval_accepts_all_units() {
    assert_eq!(parse_interval("45s").unwrap(), Duration::seconds(45));
    assert_eq!(parse_interval("15m").unwrap(), Duration::minutes(15));
    assert_eq!(parse_interval("2h").unwrap(), Duration::hours(2));
    assert_eq!(parse_interval("1d").unwrap(), Duration::days(1));
}

#[test]
fn parse_interval_rejects_garbage() {
    for raw in ["", "10", "m", "-5m", "0h", "1w", "1.5h"] {
        assert!(parse_interval(raw).is_err(), "{raw:?} should be rejected");
    }
}

#[test]
fn due_routines_respects_state_and_enabled_flag() {
    let now = Utc.with_ymd_and_hms(2026, 8, 16, 10, 0, 0).unwrap();
    let file = RoutinesFile {
        routines: vec![
            Routine {
                name: "never-ran".to_string(),
                prompt: "p".to_string(),
                every: "1h".to_string(),
                cwd: None,
                sandbox: None,
                enabled: true,
            },
            Routine {
                name: "ran-recently".to_string(),
                prompt: "p".to_string(),
                every: "1h".to_string(),
                cwd: None,
                sandbox: None,
                enabled: true,
            },
            Routine {
                name: "overdue".to_string(),
                prompt: "p".to_string(),
                every: "15m".to_string(),
                cwd: None,
                sandbox: None,
                enabled: true,
            },
            Routine {
                name: "disabled".to_string(),
                prompt: "p".to_string(),
                every: "1m".to_string(),
                cwd: None,
                sandbox: None,
                enabled: false,
            },
        ],
    };
    let mut state = RoutinesState::default();
    state
        .last_enqueued
        .insert("ran-recently".to_string(), now - Duration::minutes(30));
    state
        .last_enqueued
        .insert("overdue".to_string(), now - Duration::minutes(20));
    state
        .last_enqueued
        .insert("disabled".to_string(), now - Duration::hours(5));

    let due: Vec<&str> = due_routines(&file, &state, now)
        .into_iter()
        .map(|routine| routine.name.as_str())
        .collect();
    assert_eq!(due, vec!["never-ran", "overdue"]);
}

#[test]
fn routines_file_round_trips_and_validates_intervals() {
    let dir = TempDir::new().expect("temp dir");
    let home = BotHome::new(dir.path().join("bot"));
    home.ensure_layout().expect("layout");

    // Missing file means no routines.
    assert_eq!(load_routines(&home).expect("load"), RoutinesFile::default());

    std::fs::write(
        home.routines_file(),
        r#"
[[routines]]
name = "morning-report"
prompt = "Summarize overnight CI failures."
every = "1h"
"#,
    )
    .expect("write routines");
    let file = load_routines(&home).expect("load routines");
    assert_eq!(
        file,
        RoutinesFile {
            routines: vec![Routine {
                name: "morning-report".to_string(),
                prompt: "Summarize overnight CI failures.".to_string(),
                every: "1h".to_string(),
                cwd: None,
                sandbox: None,
                enabled: true,
            }],
        }
    );

    std::fs::write(
        home.routines_file(),
        r#"
[[routines]]
name = "broken"
prompt = "p"
every = "1w"
"#,
    )
    .expect("write routines");
    assert!(load_routines(&home).is_err());

    let now = Utc.with_ymd_and_hms(2026, 8, 16, 10, 0, 0).unwrap();
    let mut state = RoutinesState::default();
    state
        .last_enqueued
        .insert("morning-report".to_string(), now);
    save_state(&home, &state).expect("save state");
    assert_eq!(load_state(&home).expect("load state"), state);
}
