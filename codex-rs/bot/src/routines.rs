//! Recurring routines, Grok Bot style.
//!
//! Users declare routines in `<bot-dir>/routines.toml`:
//!
//! ```toml
//! [[routines]]
//! name = "morning-report"
//! prompt = "Summarize overnight CI failures and open PR reviews."
//! every = "1h"
//! cwd = "/path/to/repo"        # optional, defaults to the tick's cwd
//! sandbox = "workspace-write"  # optional
//! enabled = true               # optional, defaults to true
//! ```
//!
//! `codex bot tick` enqueues a job for every routine whose interval has
//! elapsed since it was last enqueued; the schedule state is persisted in
//! `<bot-dir>/state/routines.json`.

use crate::store::BotHome;
use crate::store::BotSandboxMode;
use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use chrono::DateTime;
use chrono::Duration;
use chrono::Utc;
use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Routine {
    pub name: String,
    pub prompt: String,
    /// Interval between runs, e.g. "30s", "15m", "2h", "1d".
    pub every: String,
    pub cwd: Option<PathBuf>,
    pub sandbox: Option<BotSandboxMode>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RoutinesFile {
    #[serde(default)]
    pub routines: Vec<Routine>,
}

/// Last time each routine was enqueued, keyed by routine name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoutinesState {
    #[serde(default)]
    pub last_enqueued: HashMap<String, DateTime<Utc>>,
}

/// Parses intervals like "45s", "15m", "2h" or "1d" into a duration.
pub fn parse_interval(raw: &str) -> Result<Duration> {
    let trimmed = raw.trim();
    let Some(unit) = trimmed.chars().last() else {
        bail!("empty interval");
    };
    let value: i64 = trimmed[..trimmed.len() - unit.len_utf8()]
        .parse()
        .with_context(|| format!("invalid interval {trimmed:?}; expected e.g. 30s, 15m, 2h, 1d"))?;
    if value <= 0 {
        bail!("interval {trimmed:?} must be positive");
    }
    match unit {
        's' => Ok(Duration::seconds(value)),
        'm' => Ok(Duration::minutes(value)),
        'h' => Ok(Duration::hours(value)),
        'd' => Ok(Duration::days(value)),
        _ => bail!("invalid interval {trimmed:?}; expected a unit of s, m, h or d"),
    }
}

pub fn load_routines(home: &BotHome) -> Result<RoutinesFile> {
    let path = home.routines_file();
    if !path.exists() {
        return Ok(RoutinesFile::default());
    }
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let file: RoutinesFile = toml::from_str(&contents)
        .with_context(|| format!("invalid routines file {}", path.display()))?;
    for routine in &file.routines {
        parse_interval(&routine.every)
            .with_context(|| format!("routine {:?} has an invalid `every`", routine.name))?;
    }
    Ok(file)
}

pub fn load_state(home: &BotHome) -> Result<RoutinesState> {
    let path = home.routines_state_file();
    if !path.exists() {
        return Ok(RoutinesState::default());
    }
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&contents)
        .with_context(|| format!("invalid routines state {}", path.display()))
}

pub fn save_state(home: &BotHome, state: &RoutinesState) -> Result<()> {
    let path = home.routines_state_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let contents =
        serde_json::to_string_pretty(state).context("failed to serialize routines state")?;
    std::fs::write(&path, contents).with_context(|| format!("failed to write {}", path.display()))
}

/// Enabled routines whose interval has elapsed since they were last enqueued.
pub fn due_routines<'a>(
    file: &'a RoutinesFile,
    state: &RoutinesState,
    now: DateTime<Utc>,
) -> Vec<&'a Routine> {
    file.routines
        .iter()
        .filter(|routine| {
            if !routine.enabled {
                return false;
            }
            let Ok(interval) = parse_interval(&routine.every) else {
                return false;
            };
            match state.last_enqueued.get(&routine.name) {
                Some(last) => now - *last >= interval,
                None => true,
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "routines_tests.rs"]
mod tests;
