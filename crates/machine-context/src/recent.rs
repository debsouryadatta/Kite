//! `RecentApps`: apps used in the last 30 days, tracked locally in a small JSON file.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const WINDOW_SECS: u64 = 30 * 24 * 3600;
const MAX_ENTRIES: usize = 400;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Entry {
    bundle: String,
    name: String,
    /// Unix seconds of the last activation.
    last: u64,
    count: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    apps: Vec<Entry>,
}

/// Rolling 30-day record of app activations. Thread-safe; every `record` rewrites the file
/// atomically (write temp + rename). Load errors start empty (never panics).
pub struct RecentApps {
    path: PathBuf,
    state: Mutex<Store>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl RecentApps {
    pub fn open(path: PathBuf) -> Self {
        let store = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice::<Store>(&b).unwrap_or_else(|e| {
                tracing::warn!("recent apps file unreadable, starting fresh: {e}");
                Store::default()
            }),
            Err(_) => Store::default(),
        };
        RecentApps { path, state: Mutex::new(store) }
    }

    /// Note that the app `bundle` (display `name`) was just activated.
    pub fn record(&self, bundle: &str, name: &str) {
        self.record_at(bundle, name, now_secs());
    }

    /// App names used in the last 30 days, most recent first.
    pub fn top(&self, n: usize) -> Vec<String> {
        self.top_at(n, now_secs())
    }

    fn record_at(&self, bundle: &str, name: &str, now: u64) {
        let bundle = bundle.trim();
        if bundle.is_empty() {
            return;
        }
        let name = if name.trim().is_empty() { bundle } else { name.trim() };
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        prune(&mut st, now);
        match st.apps.iter_mut().find(|e| e.bundle == bundle) {
            Some(e) => {
                e.last = e.last.max(now);
                e.count = e.count.saturating_add(1);
                e.name = name.to_string();
            }
            None => st.apps.push(Entry { bundle: bundle.to_string(), name: name.to_string(), last: now, count: 1 }),
        }
        st.apps.sort_by_key(|e| std::cmp::Reverse(e.last));
        st.apps.truncate(MAX_ENTRIES);
        st.version = 1;
        if let Err(e) = self.save(&st) {
            tracing::warn!("couldn't save recent apps: {e}");
        }
    }

    fn top_at(&self, n: usize, now: u64) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows: Vec<&Entry> = st.apps.iter().filter(|e| now.saturating_sub(e.last) <= WINDOW_SECS).collect();
        rows.sort_by(|a, b| b.last.cmp(&a.last).then(b.count.cmp(&a.count)));
        let mut out: Vec<String> = Vec::new();
        for e in rows {
            if out.len() >= n {
                break;
            }
            if !out.contains(&e.name) {
                out.push(e.name.clone());
            }
        }
        out
    }

    fn save(&self, st: &Store) -> anyhow::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(st)?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

fn prune(st: &mut Store, now: u64) {
    st.apps.retain(|e| now.saturating_sub(e.last) <= WINDOW_SECS);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mc-recent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("sub").join("recent_apps.json")
    }

    #[test]
    fn records_orders_and_persists() {
        let p = tmp("basic");
        let r = RecentApps::open(p.clone());
        let t0 = 1_800_000_000;
        r.record_at("com.apple.Safari", "Safari", t0);
        r.record_at("com.apple.TextEdit", "TextEdit", t0 + 10);
        r.record_at("com.apple.Preview", "Preview", t0 + 20);
        r.record_at("com.apple.Safari", "Safari", t0 + 30);
        assert_eq!(r.top_at(10, t0 + 40), vec!["Safari", "Preview", "TextEdit"]);
        assert_eq!(r.top_at(2, t0 + 40), vec!["Safari", "Preview"]);
        // Reopen from disk.
        let r2 = RecentApps::open(p.clone());
        assert_eq!(r2.top_at(10, t0 + 40), vec!["Safari", "Preview", "TextEdit"]);
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn rolls_off_after_30_days() {
        let p = tmp("roll");
        let r = RecentApps::open(p.clone());
        let t0 = 1_800_000_000;
        r.record_at("old.app", "Old", t0);
        r.record_at("new.app", "New", t0 + WINDOW_SECS);
        assert_eq!(r.top_at(10, t0 + WINDOW_SECS), vec!["New", "Old"]);
        assert_eq!(r.top_at(10, t0 + WINDOW_SECS + 1), vec!["New"]);
        // A later record prunes the old entry from the file too.
        r.record_at("new.app", "New", t0 + WINDOW_SECS + 5);
        let raw = std::fs::read_to_string(&p).unwrap();
        assert!(!raw.contains("old.app"));
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn tolerates_garbage_and_empty_bundle() {
        let p = tmp("garbage");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"{not json").unwrap();
        let r = RecentApps::open(p.clone());
        assert!(r.top(5).is_empty());
        r.record("", "Nothing");
        assert!(r.top(5).is_empty());
        r.record("com.x", "");
        assert_eq!(r.top(5), vec!["com.x"]);
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }
}
