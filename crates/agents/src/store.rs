//! Job state files: `<state_dir>/<id>.json`, written atomically.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::types::{JobSpec, JobSummary};

pub const RECORD_VERSION: u32 = 1;
pub const LOG_CAP: usize = 300;

/// What is saved per job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    #[serde(default = "version")]
    pub version: u32,
    pub summary: JobSummary,
    pub spec: JobSpec,
    #[serde(default)]
    pub thread_id: Option<String>,
    /// The first turn (with the task) was sent.
    #[serde(default)]
    pub started_initial: bool,
    #[serde(default)]
    pub follow_ups: Vec<String>,
    /// The next turn is a "continue" after a cut-off.
    #[serde(default)]
    pub resume_pending: bool,
    /// Answers given while the job was cut off, told to the agent on resume.
    #[serde(default)]
    pub offline_answers: Vec<String>,
    #[serde(default)]
    pub log: VecDeque<String>,
    #[serde(default)]
    pub final_message: String,
}

fn version() -> u32 {
    RECORD_VERSION
}

/// Ids we create are `[A-Za-z0-9-_]`; anything else is refused before touching the disk.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn record_path(state_dir: &Path, id: &str) -> Option<PathBuf> {
    valid_id(id).then(|| state_dir.join(format!("{id}.json")))
}

/// Write to a temp file in the same folder, fsync, then rename over the target.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent folder"))?;
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // Unique per write: two writers of the same file never share (or clobber) a temp file.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let tmp = dir.join(format!(".{name}.{}-{n}-{nanos}.tmp", std::process::id()));
    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Every job record in the folder (bad files are skipped with a warning).
pub fn load_all(state_dir: &Path) -> Vec<JobRecord> {
    let Ok(rd) = std::fs::read_dir(state_dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.filter_map(Result::ok) {
        let p = e.path();
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
        if p.extension().and_then(|x| x.to_str()) != Some("json") || stem == "routines" || !valid_id(stem) {
            continue;
        }
        match std::fs::read(&p).map_err(anyhow::Error::from).and_then(|b| serde_json::from_slice::<JobRecord>(&b).map_err(Into::into)) {
            Ok(r) if r.summary.id == stem => out.push(r),
            Ok(_) => tracing::warn!("agents: {} has a mismatched id; skipped", p.display()),
            Err(e) => tracing::warn!("agents: couldn't read {}: {e}", p.display()),
        }
    }
    out
}
