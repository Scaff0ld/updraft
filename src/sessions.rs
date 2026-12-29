//! Per-build session log backing `updraft report sessions|timings|rebuilds`.
//!
//! Every build writes a tiny JSON file to `<target>/updraft/sessions/<id>.json`
//! (the newest `MAX_SESSIONS` are kept). Session ids are millisecond unix
//! timestamps, so they sort chronologically.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

const MAX_SESSIONS: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub profile: String,
    pub phase: String,
    pub duration_ms: u64,
    pub units: usize,
    pub cache_hits: usize,
    pub success: bool,
    pub rebuilt: Vec<String>,
    pub timing_report: Option<PathBuf>,
}

fn dir(updraft_dir: &Path) -> PathBuf {
    updraft_dir.join("sessions")
}

pub fn new_id() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    millis.to_string()
}

pub fn record(updraft_dir: &Path, session: &Session) {
    let write = || -> Result<()> {
        let dir = dir(updraft_dir);
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join(format!("{}.json", session.id)),
            serde_json::to_vec_pretty(session)?,
        )?;
        let mut ids = list_ids(updraft_dir);
        while ids.len() > MAX_SESSIONS {
            if let Some(oldest) = ids.pop() {
                let _ = fs::remove_file(dir.join(format!("{oldest}.json")));
            }
        }
        Ok(())
    };
    let _ = write();
}

/// Session ids, most recent first.
pub fn list_ids(updraft_dir: &Path) -> Vec<String> {
    let mut ids: Vec<String> = fs::read_dir(dir(updraft_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.strip_suffix(".json").map(str::to_owned)
        })
        .collect();
    ids.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| b.cmp(a)));
    ids
}

pub fn load(updraft_dir: &Path, id: &str) -> Result<Session> {
    let path = dir(updraft_dir).join(format!("{id}.json"));
    if !path.is_file() {
        bail!("session `{id}` was not found (run `updraft report sessions` to list them)");
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}
