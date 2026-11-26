//! Routines: jobs that repeat on a schedule (hourly, daily, weekdays, weekly at HH:MM local
//! time). Stored in `<state_dir>/routines.json`. The scheduler ticks every 30 s while the app
//! is open, catches up once after sleep, retries a failed run twice with backoff and pauses a
//! routine after 3 failed runs in a row (offline/network errors don't count).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

use crate::manager::JobManager;
use crate::store::atomic_write;
use crate::types::{JobEvent, JobId, JobSpec, JobStatus, RoutineId};

pub const TICK: Duration = Duration::from_secs(30);
/// Backoff before retry 1 and retry 2.
pub const RETRY_BACKOFF: [Duration; 2] = [Duration::from_secs(60), Duration::from_secs(5 * 60)];
pub const MAX_RETRIES: u32 = 2;
pub const PAUSE_AFTER_FAILS: u32 = 3;
/// A routine run's question or approval left unanswered this long is declined, so the
/// routine isn't stuck behind it.
pub const NEED_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    Hourly,
    Daily,
    Weekdays,
    Weekly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub kind: ScheduleKind,
    /// "HH:MM", 24-hour local time. Hourly routines use only the minutes.
    pub at: String,
    /// Weekly only: 0 = Sunday … 6 = Saturday.
    #[serde(default)]
    pub weekday: Option<u8>,
}

const WEEKDAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

impl Schedule {
    pub fn hh_mm(&self) -> Option<(u32, u32)> {
        let (h, m) = self.at.trim().split_once(':')?;
        let (h, m) = (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?);
        (h < 24 && m < 60).then_some((h, m))
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.hh_mm().is_none() {
            anyhow::bail!("time must be HH:MM (24-hour), got {:?}", self.at);
        }
        if self.kind == ScheduleKind::Weekly && !self.weekday.is_some_and(|d| d <= 6) {
            anyhow::bail!("weekly routines need a weekday 0-6 (0 = Sunday)");
        }
        Ok(())
    }

    /// "daily at 09:00", "every hour at :05", "weekly on Monday at 09:00".
    pub fn describe(&self) -> String {
        let (h, m) = self.hh_mm().unwrap_or((9, 0));
        match self.kind {
            ScheduleKind::Hourly => format!("every hour at :{m:02}"),
            ScheduleKind::Daily => format!("daily at {h:02}:{m:02}"),
            ScheduleKind::Weekdays => format!("weekdays at {h:02}:{m:02}"),
            ScheduleKind::Weekly => {
                let d = self.weekday.unwrap_or(1).min(6) as usize;
                format!("weekly on {} at {h:02}:{m:02}", WEEKDAY_NAMES[d])
            }
        }
    }

    fn day_matches(&self, d: NaiveDate) -> bool {
        let wd = d.weekday().num_days_from_sunday() as u8;
        match self.kind {
            ScheduleKind::Hourly | ScheduleKind::Daily => true,
            ScheduleKind::Weekdays => (1..=5).contains(&wd),
            ScheduleKind::Weekly => Some(wd) == self.weekday,
        }
    }
}

/// A local wall-clock time as an instant. In a DST gap (the clock jumps forward past it) the
/// run moves forward by the gap; in an overlap (the hour repeats) the first one is used.
fn resolve_local<Tz: TimeZone>(tz: &Tz, naive: NaiveDateTime) -> Option<DateTime<Tz>> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(t) => Some(t),
        LocalResult::Ambiguous(a, b) => Some(if a <= b { a } else { b }),
        LocalResult::None => {
            // Read the wall time with the offset in force just before the gap: 02:30 on a
            // spring-forward night (EST → EDT) becomes 03:30 EDT.
            let before = (1..=6).find_map(|k| tz.from_local_datetime(&(naive - chrono::Duration::hours(k))).earliest())?;
            let off = before.offset().fix().local_minus_utc() as i64;
            Some(tz.from_utc_datetime(&(naive - chrono::Duration::seconds(off))))
        }
    }
}

/// The first run strictly after `after`.
pub fn next_after<Tz: TimeZone>(s: &Schedule, after: &DateTime<Tz>) -> Option<DateTime<Tz>> {
    let (h, m) = s.hh_mm()?;
    let tz = after.timezone();
    if s.kind == ScheduleKind::Hourly {
        // Work on instants: the local top of this hour, plus the minutes. Adding real hours
        // keeps one run per elapsed hour across DST changes.
        let into_hour = chrono::Duration::seconds(after.minute() as i64 * 60 + after.second() as i64)
            + chrono::Duration::nanoseconds(after.nanosecond() as i64 % 1_000_000_000);
        let top = after.clone() - into_hour;
        let mut cand = top + chrono::Duration::minutes(m as i64);
        while cand <= *after {
            cand += chrono::Duration::hours(1);
        }
        return Some(cand);
    }
    let start = after.naive_local().date();
    for d in 0..=8 {
        let day = start + chrono::Duration::days(d);
        if !s.day_matches(day) {
            continue;
        }
        let naive = day.and_hms_opt(h, m, 0)?;
        if let Some(t) = resolve_local(&tz, naive)
            && t > *after
        {
            return Some(t);
        }
    }
    None
}

fn next_after_ms(s: &Schedule, now_ms: i64) -> Option<i64> {
    let now = Local.timestamp_millis_opt(now_ms).single()?;
    next_after(s, &now).map(|t| t.timestamp_millis())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Routine {
    /// Empty on a new routine (`save` assigns one).
    #[serde(default)]
    pub id: RoutineId,
    pub title: String,
    pub task: String,
    pub schedule: Schedule,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Unix milliseconds.
    #[serde(default)]
    pub last_run: Option<i64>,
    #[serde(default)]
    pub next_run: Option<i64>,
    /// Failed runs in a row (offline errors excluded).
    #[serde(default)]
    pub fails: u32,
    #[serde(default)]
    pub paused_reason: Option<String>,
    #[serde(default)]
    pub last_job: Option<JobId>,
    #[serde(default)]
    pub last_error: Option<String>,
    /// Retries used for the current run.
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub retry_at: Option<i64>,
    /// Scheduled runs skipped in a row because the previous run was still going (or waiting
    /// for the user). Shown with `last_error`.
    #[serde(default)]
    pub skipped: u32,
}

fn yes() -> bool {
    true
}

impl Routine {
    pub fn new(title: &str, task: &str, schedule: Schedule) -> Self {
        Routine {
            id: String::new(),
            title: title.to_owned(),
            task: task.to_owned(),
            schedule,
            enabled: true,
            last_run: None,
            next_run: None,
            fails: 0,
            paused_reason: None,
            last_job: None,
            last_error: None,
            attempt: 0,
            retry_at: None,
            skipped: 0,
        }
    }

    fn schedulable(&self) -> bool {
        self.enabled && self.paused_reason.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunKind {
    Scheduled,
    /// The run time passed more than a tick ago (the Mac slept or the app was closed).
    CatchUp,
    Retry,
}

/// One scheduler pass over `list` at `now_ms`: updates `next_run`/`retry_at` and returns the
/// routines to run. `busy` maps routines whose last job is still going to that job's status;
/// a run skipped because of it is recorded in `skipped` / `last_error`.
pub fn plan_tick(list: &mut [Routine], busy: &HashMap<RoutineId, JobStatus>, now_ms: i64) -> Vec<(RoutineId, RunKind)> {
    let mut due = Vec::new();
    for r in list.iter_mut() {
        if !r.schedulable() {
            continue;
        }
        let busy_as = busy.get(&r.id).copied();
        let is_busy = busy_as.is_some();
        let mut ran = false;
        if let Some(t) = r.retry_at
            && t <= now_ms && !is_busy
        {
            r.retry_at = None;
            due.push((r.id.clone(), RunKind::Retry));
            ran = true;
        }
        match r.next_run {
            None => r.next_run = next_after_ms(&r.schedule, now_ms),
            Some(n) if n <= now_ms => {
                if !is_busy && !ran {
                    let late = now_ms - n > 2 * TICK.as_millis() as i64;
                    r.attempt = 0;
                    r.retry_at = None;
                    r.skipped = 0;
                    due.push((r.id.clone(), if late { RunKind::CatchUp } else { RunKind::Scheduled }));
                } else if let Some(st) = busy_as {
                    // Don't miss runs silently: say why this one didn't happen.
                    r.skipped += 1;
                    let why = if st == JobStatus::NeedsYou { "the previous run is waiting for your answer" } else { "the previous run is still going" };
                    let at = Local.timestamp_millis_opt(n).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default();
                    r.last_error = Some(if r.skipped == 1 {
                        format!("Skipped the {at} run: {why}.")
                    } else {
                        format!("Skipped {} runs in a row (last at {at}): {why}.", r.skipped)
                    });
                }
                // Missed runs collapse into this one: the next run is computed from now.
                r.next_run = next_after_ms(&r.schedule, now_ms);
            }
            Some(_) => {}
        }
    }
    due
}

/// Network/offline errors (these don't count toward pausing a routine).
pub fn is_offline_error(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    [
        "offline",
        "network",
        "internet",
        "connection",
        "connect error",
        "timed out",
        "timeout",
        "dns",
        "could not resolve",
        "failed to resolve",
        "unreachable",
        "stream disconnected",
        "error sending request",
        "socket",
        "502",
        "503",
        "504",
        "codex exited",
        "codex stopped",
        "not running",
    ]
    .iter()
    .any(|k| e.contains(k))
}

/// The result of a routine's job, applied to the routine.
pub fn apply_outcome(r: &mut Routine, status: JobStatus, error: Option<&str>, now_ms: i64) {
    match status {
        JobStatus::Done => {
            r.fails = 0;
            r.attempt = 0;
            r.retry_at = None;
            r.last_error = None;
        }
        JobStatus::Failed => {
            let err = error.unwrap_or("the run failed").to_owned();
            let offline = is_offline_error(&err);
            r.last_error = Some(err.clone());
            if r.attempt < MAX_RETRIES {
                let wait = RETRY_BACKOFF[r.attempt as usize];
                r.attempt += 1;
                r.retry_at = Some(now_ms + wait.as_millis() as i64);
            } else {
                r.attempt = 0;
                r.retry_at = None;
                if !offline {
                    r.fails += 1;
                    if r.fails >= PAUSE_AFTER_FAILS {
                        r.paused_reason = Some(format!("Paused after {} failed runs in a row. Last error: {}", r.fails, crate::result::truncate_chars(&err, 200)));
                    }
                }
            }
        }
        // Cancelled by the user or cut off by a restart: not the routine's fault.
        _ => {
            r.attempt = 0;
            r.retry_at = None;
        }
    }
}

pub struct Routines {
    path: PathBuf,
    pub(crate) list: Mutex<Vec<Routine>>,
    /// Entries this build couldn't read (e.g. a schedule kind from a newer build): kept and
    /// written back unchanged so nothing is lost.
    unknown: Vec<serde_json::Value>,
    /// False when routines.json couldn't be read at all: automatic writes are refused (the
    /// file stays as it was, with a `.bad-<ts>` copy) until the user saves a routine.
    writable: AtomicBool,
    mgr: Weak<JobManager>,
    me: Weak<Routines>,
    started: AtomicBool,
    /// Serialises routines.json writes (tokio mutex: held across the blocking write).
    write_lock: tokio::sync::Mutex<()>,
}

impl Routines {
    pub(crate) fn new(path: PathBuf, mgr: Weak<JobManager>) -> Arc<Self> {
        let (list, unknown, writable) = load_file(&path);
        Arc::new_cyclic(|me| Self {
            path,
            list: Mutex::new(list),
            unknown,
            writable: AtomicBool::new(writable),
            mgr,
            me: me.clone(),
            started: AtomicBool::new(false),
            write_lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn list(&self) -> Vec<Routine> {
        self.list.lock().unwrap().clone()
    }

    pub fn get(&self, id: &str) -> Option<Routine> {
        self.list.lock().unwrap().iter().find(|r| r.id == id).cloned()
    }

    /// Add (empty `id`) or update a routine. Run history (last run, failures) is kept; the next
    /// run is recomputed when the schedule or enabled state changes. Clearing
    /// `paused_reason` (or saving with `enabled` switched on) un-pauses it.
    pub fn save(&self, mut r: Routine) -> anyhow::Result<Routine> {
        r.schedule.validate()?;
        if r.task.trim().is_empty() {
            anyhow::bail!("a routine needs a task");
        }
        if r.title.trim().is_empty() {
            r.title = crate::manager::title_from_task(&r.task);
        }
        let now = now_ms();
        self.writable.store(true, Ordering::SeqCst); // the user's own change: write it
        let saved = {
            let mut list = self.list.lock().unwrap();
            match list.iter_mut().find(|x| !r.id.is_empty() && x.id == r.id) {
                Some(cur) => {
                    let resched = cur.schedule != r.schedule || cur.enabled != r.enabled || cur.next_run.is_none();
                    let unpause = (cur.paused_reason.is_some() && r.paused_reason.is_none()) || (!cur.enabled && r.enabled);
                    cur.title = r.title.trim().to_owned();
                    cur.task = r.task.trim().to_owned();
                    cur.schedule = r.schedule.clone();
                    cur.enabled = r.enabled;
                    if unpause {
                        cur.paused_reason = None;
                        cur.fails = 0;
                        cur.attempt = 0;
                        cur.retry_at = None;
                    }
                    if resched || unpause {
                        cur.next_run = next_after_ms(&cur.schedule, now);
                    }
                    cur.clone()
                }
                None => {
                    if r.id.is_empty() {
                        r.id = format!("r-{}", crate::manager::new_id_suffix());
                    }
                    r.title = r.title.trim().to_owned();
                    r.task = r.task.trim().to_owned();
                    r.fails = 0;
                    r.attempt = 0;
                    r.retry_at = None;
                    r.paused_reason = None;
                    r.next_run = next_after_ms(&r.schedule, now);
                    list.push(r.clone());
                    r
                }
            }
        };
        self.changed();
        Ok(saved)
    }

    pub fn remove(&self, id: &str) -> bool {
        self.writable.store(true, Ordering::SeqCst);
        let removed = {
            let mut list = self.list.lock().unwrap();
            let before = list.len();
            list.retain(|r| r.id != id);
            before != list.len()
        };
        if removed {
            self.changed();
        }
        removed
    }

    /// Switch a routine on or off. Switching on clears a pause and its failure count.
    pub fn set_enabled(&self, id: &str, on: bool) -> Option<Routine> {
        self.writable.store(true, Ordering::SeqCst);
        let r = {
            let mut list = self.list.lock().unwrap();
            let r = list.iter_mut().find(|r| r.id == id)?;
            r.enabled = on;
            if on {
                r.paused_reason = None;
                r.fails = 0;
                r.attempt = 0;
                r.retry_at = None;
                r.next_run = next_after_ms(&r.schedule, now_ms());
            }
            r.clone()
        };
        self.changed();
        Some(r)
    }

    /// Run a routine now (doesn't move its schedule).
    pub async fn run_now(&self, id: &str) -> anyhow::Result<JobId> {
        let r = self.get(id).ok_or_else(|| anyhow::anyhow!("no routine {id}"))?;
        if self.busy().contains_key(id) {
            anyhow::bail!("this routine is already running");
        }
        self.launch(&r, RunKind::Scheduled).await
    }

    /// Start the 30-second scheduler loop (once).
    pub fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut ticks: u64 = 0;
            let mut iv = tokio::time::interval(TICK);
            iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                iv.tick().await;
                let Some(r) = me.upgrade() else { break };
                r.tick().await;
                // Forget old jobs every ~6 h.
                if ticks.is_multiple_of(720)
                    && let Some(m) = r.mgr.upgrade()
                {
                    m.prune();
                }
                ticks += 1;
            }
        });
    }

    /// One scheduler pass (public for tests and manual checks).
    pub async fn tick(&self) {
        // Questions a routine run has left unanswered too long: decline them.
        if let Some(m) = self.mgr.upgrade() {
            for (routine, hours) in m.expire_routine_needs(NEED_TIMEOUT).await {
                let mut list = self.list.lock().unwrap();
                if let Some(r) = list.iter_mut().find(|r| r.id == routine) {
                    r.last_error = Some(format!("A run waited {hours} h for your answer, so Kite said no and let it finish."));
                }
            }
        }
        let busy = self.busy();
        let (due, changed) = {
            let mut list = self.list.lock().unwrap();
            let before = list.clone();
            let due = plan_tick(&mut list, &busy, now_ms());
            let due: Vec<(Routine, RunKind)> =
                due.into_iter().filter_map(|(id, k)| list.iter().find(|r| r.id == id).cloned().map(|r| (r, k))).collect();
            (due, *list != before)
        };
        for (r, kind) in &due {
            if *kind == RunKind::CatchUp {
                tracing::info!("routine {}: catching up a missed run", r.id);
            }
            if let Err(e) = self.launch(r, *kind).await {
                tracing::warn!("routine {}: couldn't start: {e:#}", r.id);
            }
        }
        if changed && due.is_empty() {
            self.changed();
        }
    }

    async fn launch(&self, r: &Routine, kind: RunKind) -> anyhow::Result<JobId> {
        let mgr = self.mgr.upgrade().ok_or_else(|| anyhow::anyhow!("job manager is gone"))?;
        let last = r.last_run.and_then(|t| Local.timestamp_millis_opt(t).single()).map(|t| t.format("%Y-%m-%d %H:%M").to_string());
        let mut task = crate::prompt::routine_task(&r.title, &r.schedule.describe(), &r.task, last.as_deref());
        if kind == RunKind::Retry {
            task.push_str("\n\n(This is a retry: the previous attempt failed.)");
        }
        let spec = JobSpec { title: r.title.clone(), task, context: mgr.host_memory_block(), routine: Some(r.id.clone()), ..Default::default() };
        // Record the job before it exists: a job that fails at once ends (and reports its
        // outcome through on_job_end) before spawn even returns.
        let id = crate::manager::new_job_id();
        let before = {
            let mut list = self.list.lock().unwrap();
            list.iter_mut().find(|x| x.id == r.id).map(|x| {
                let before = (x.last_run, x.last_job.clone());
                x.last_run = Some(now_ms());
                x.last_job = Some(id.clone());
                before
            })
        };
        if let Err(e) = mgr.spawn_with_id(spec, id.clone()).await {
            let mut list = self.list.lock().unwrap();
            if let (Some(x), Some((run, job))) = (list.iter_mut().find(|x| x.id == r.id && x.last_job.as_deref() == Some(id.as_str())), before) {
                x.last_run = run;
                x.last_job = job;
            }
            drop(list);
            self.changed();
            return Err(e);
        }
        self.changed();
        Ok(id)
    }

    /// Routines whose last job hasn't finished, with that job's status.
    fn busy(&self) -> HashMap<RoutineId, JobStatus> {
        let Some(mgr) = self.mgr.upgrade() else { return HashMap::new() };
        let list = self.list();
        list.into_iter()
            .filter_map(|r| {
                let s = r.last_job.as_ref().and_then(|j| mgr.status_of(j))?;
                matches!(s, JobStatus::Queued | JobStatus::Running | JobStatus::NeedsYou).then_some((r.id, s))
            })
            .collect()
    }

    /// Called by the job manager when a routine's job ends.
    pub(crate) fn on_job_end(&self, routine: &str, job: &str, status: JobStatus, error: Option<&str>) {
        let changed = {
            let mut list = self.list.lock().unwrap();
            match list.iter_mut().find(|r| r.id == routine && r.last_job.as_deref() == Some(job)) {
                Some(r) => {
                    apply_outcome(r, status, error, now_ms());
                    true
                }
                None => false,
            }
        };
        if changed {
            self.changed();
        }
    }

    /// Persist (atomically, off the runtime) and tell the UI.
    fn changed(&self) {
        let list = self.list();
        if let Some(m) = self.mgr.upgrade() {
            m.emit(JobEvent::Routines { routines: list });
        }
        match (tokio::runtime::Handle::try_current(), self.me.upgrade()) {
            (Ok(h), Some(me)) => {
                h.spawn(async move { me.flush().await });
            }
            _ => {
                if let Some(bytes) = self.file_bytes() {
                    let _ = atomic_write(&self.path, &bytes);
                }
            }
        }
    }

    /// What routines.json should hold: our routines plus the entries we couldn't read.
    /// `None` while writes are refused (the file couldn't be read at all).
    fn file_bytes(&self) -> Option<Vec<u8>> {
        if !self.writable.load(Ordering::SeqCst) {
            tracing::warn!("routines: not overwriting routines.json, which couldn't be read (a .bad copy is next to it); save a routine to replace it");
            return None;
        }
        let mut all: Vec<serde_json::Value> = self.list().iter().filter_map(|r| serde_json::to_value(r).ok()).collect();
        all.extend(self.unknown.iter().cloned());
        serde_json::to_vec_pretty(&all).ok()
    }

    /// Write routines.json now (each write takes the newest list, so order doesn't matter).
    pub async fn flush(&self) {
        let _g = self.write_lock.lock().await;
        let Some(bytes) = self.file_bytes() else { return };
        let path = self.path.clone();
        let _ = tokio::task::spawn_blocking(move || atomic_write(&path, &bytes)).await;
    }
}

/// Read routines.json: `(routines, unreadable entries, writable)`. One bad entry doesn't lose
/// the others (it is kept as-is and written back). A file that isn't a JSON list at all is
/// copied to `routines.json.bad-<ts>` and left alone (`writable = false`).
fn load_file(path: &std::path::Path) -> (Vec<Routine>, Vec<serde_json::Value>, bool) {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), Vec::new(), true),
        Err(e) => {
            tracing::warn!("routines: can't read {}: {e}; leaving it alone", path.display());
            return (Vec::new(), Vec::new(), false);
        }
    };
    let keep_copy = || {
        let bad = path.with_file_name(format!("{}.bad-{}", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(), now_ms()));
        match std::fs::write(&bad, &bytes) {
            Ok(()) => tracing::warn!("routines: kept a copy of the unreadable entries in {}", bad.display()),
            Err(e) => tracing::warn!("routines: couldn't keep a copy in {}: {e}", bad.display()),
        }
    };
    match serde_json::from_slice::<Vec<serde_json::Value>>(&bytes) {
        Ok(items) => {
            let (mut list, mut unknown) = (Vec::new(), Vec::new());
            for v in items {
                match serde_json::from_value::<Routine>(v.clone()) {
                    Ok(r) if !r.id.is_empty() && list.iter().all(|x: &Routine| x.id != r.id) => list.push(r),
                    Ok(r) => {
                        tracing::warn!("routines: duplicate or id-less routine {:?} kept as-is but not scheduled", r.title);
                        unknown.push(v);
                    }
                    Err(e) => {
                        tracing::warn!("routines: an entry this version can't read is kept as-is: {e}");
                        unknown.push(v);
                    }
                }
            }
            if !unknown.is_empty() {
                keep_copy();
            }
            (list, unknown, true)
        }
        Err(e) => {
            tracing::warn!("routines: {} is not valid ({e})", path.display());
            keep_copy();
            (Vec::new(), Vec::new(), false)
        }
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    fn sched(kind: ScheduleKind, at: &str, weekday: Option<u8>) -> Schedule {
        Schedule { kind, at: at.into(), weekday }
    }

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn daily_and_weekdays() {
        let s = sched(ScheduleKind::Daily, "09:00", None);
        assert_eq!(next_after(&s, &utc("2026-11-26T08:59:00Z")).unwrap(), utc("2026-11-26T09:00:00Z"));
        assert_eq!(next_after(&s, &utc("2026-11-26T09:00:00Z")).unwrap(), utc("2026-11-27T09:00:00Z"));
        // 2026-11-27 is a Friday → next weekday after Friday 10:00 is Monday.
        let w = sched(ScheduleKind::Weekdays, "09:00", None);
        assert_eq!(next_after(&w, &utc("2026-11-27T10:00:00Z")).unwrap(), utc("2026-11-30T09:00:00Z"));
        assert_eq!(next_after(&w, &utc("2026-11-28T10:00:00Z")).unwrap(), utc("2026-11-30T09:00:00Z"));
    }

    #[test]
    fn weekly_and_hourly() {
        // Weekly on Sunday (0) at 18:30. 2026-11-26 is a Thursday.
        let s = sched(ScheduleKind::Weekly, "18:30", Some(0));
        assert_eq!(next_after(&s, &utc("2026-11-26T12:00:00Z")).unwrap(), utc("2026-11-29T18:30:00Z"));
        assert_eq!(next_after(&s, &utc("2026-11-29T18:30:00Z")).unwrap(), utc("2026-12-06T18:30:00Z"));
        let h = sched(ScheduleKind::Hourly, "00:15", None);
        assert_eq!(next_after(&h, &utc("2026-11-26T10:14:59Z")).unwrap(), utc("2026-11-26T10:15:00Z"));
        assert_eq!(next_after(&h, &utc("2026-11-26T10:15:00Z")).unwrap(), utc("2026-11-26T11:15:00Z"));
        assert_eq!(next_after(&h, &utc("2026-11-26T23:50:00Z")).unwrap(), utc("2026-11-27T00:15:00Z"));
    }

    #[test]
    fn local_offsets() {
        // A fixed +05:30 zone: "09:00" means 09:00 there (03:30 UTC).
        let ist = FixedOffset::east_opt(5 * 3600 + 1800).unwrap();
        let s = sched(ScheduleKind::Daily, "09:00", None);
        let after = ist.with_ymd_and_hms(2026, 11, 26, 10, 0, 0).unwrap();
        let next = next_after(&s, &after).unwrap();
        assert_eq!(next, ist.with_ymd_and_hms(2026, 11, 27, 9, 0, 0).unwrap());
        assert_eq!(next.with_timezone(&Utc), utc("2026-11-27T03:30:00Z"));
        // Hourly at :00 in a half-hour zone fires on the local hour.
        let h = sched(ScheduleKind::Hourly, "00:00", None);
        assert_eq!(next_after(&h, &after).unwrap(), ist.with_ymd_and_hms(2026, 11, 26, 11, 0, 0).unwrap());
    }

    #[test]
    fn validation() {
        assert!(sched(ScheduleKind::Daily, "24:00", None).validate().is_err());
        assert!(sched(ScheduleKind::Daily, "9:5", None).validate().is_ok());
        assert!(sched(ScheduleKind::Daily, "nine", None).validate().is_err());
        assert!(sched(ScheduleKind::Weekly, "09:00", None).validate().is_err());
        assert!(sched(ScheduleKind::Weekly, "09:00", Some(7)).validate().is_err());
        assert_eq!(sched(ScheduleKind::Weekly, "09:00", Some(1)).describe(), "weekly on Monday at 09:00");
        assert_eq!(sched(ScheduleKind::Hourly, "00:05", None).describe(), "every hour at :05");
    }

    /// DST in a real zone, through the process-wide TZ (only this test touches TZ).
    #[test]
    fn dst_gap_and_overlap_new_york() {
        // SAFETY: no other test reads or writes TZ; chrono re-reads TZ when it changes.
        unsafe { std::env::set_var("TZ", "America/New_York") };
        // Spring forward 2026-03-08: 02:00 → 03:00. A 02:30 daily run moves to 03:30 (EDT).
        let s = sched(ScheduleKind::Daily, "02:30", None);
        let after = Local.with_ymd_and_hms(2026, 3, 8, 0, 0, 0).unwrap();
        let next = next_after(&s, &after).unwrap();
        assert_eq!(next.with_timezone(&Utc), utc("2026-03-08T07:30:00Z"));
        // Daily 09:00 stays 09:00 local across the change (14:00Z before, 13:00Z after).
        let nine = sched(ScheduleKind::Daily, "09:00", None);
        let before = Local.with_ymd_and_hms(2026, 3, 7, 10, 0, 0).unwrap();
        let n1 = next_after(&nine, &before).unwrap();
        assert_eq!(n1.with_timezone(&Utc), utc("2026-03-08T13:00:00Z"));
        // Fall back 2026-11-01: 01:30 happens twice; the first (EDT, 05:30Z) is used.
        let s = sched(ScheduleKind::Daily, "01:30", None);
        let after = Local.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap();
        assert_eq!(next_after(&s, &after).unwrap().with_timezone(&Utc), utc("2026-11-01T05:30:00Z"));
        // Hourly keeps firing once per real hour through the repeated hour.
        let h = sched(ScheduleKind::Hourly, "00:00", None);
        let a = DateTime::parse_from_rfc3339("2026-11-01T05:10:00Z").unwrap().with_timezone(&Local);
        let n = next_after(&h, &a).unwrap();
        assert_eq!(n.with_timezone(&Utc), utc("2026-11-01T06:00:00Z"));
        assert_eq!(next_after(&h, &n).unwrap().with_timezone(&Utc), utc("2026-11-01T07:00:00Z"));
    }

    fn routine(id: &str) -> Routine {
        let mut r = Routine::new("Brief", "Do it", sched(ScheduleKind::Hourly, "00:00", None));
        r.id = id.into();
        r
    }

    #[test]
    fn tick_runs_due_and_catches_up_once() {
        let now = utc("2026-11-26T10:00:10Z").timestamp_millis();
        let mut list = vec![routine("a"), routine("b"), routine("c"), routine("d")];
        list[0].next_run = Some(now - 10_000); // just due
        list[1].next_run = Some(now - 5 * 3_600_000); // slept through 5 runs
        list[2].next_run = Some(now + 60_000); // not yet
        list[3].next_run = Some(now - 10_000);
        list[3].paused_reason = Some("paused".into());
        let due = plan_tick(&mut list, &HashMap::new(), now);
        assert_eq!(due, vec![("a".to_string(), RunKind::Scheduled), ("b".to_string(), RunKind::CatchUp)]);
        // Rescheduled from now, so the missed runs don't fire again.
        assert!(list[1].next_run.unwrap() > now);
        assert!(plan_tick(&mut list, &HashMap::new(), now + 1000).is_empty());
        // A busy routine skips its slot but is rescheduled, and the skip is recorded.
        list[0].next_run = Some(now);
        let busy: HashMap<String, JobStatus> = [("a".to_string(), JobStatus::NeedsYou)].into();
        assert!(plan_tick(&mut list, &busy, now + 1000).is_empty());
        assert!(list[0].next_run.unwrap() > now + 1000);
        assert_eq!(list[0].skipped, 1);
        assert!(list[0].last_error.as_deref().unwrap().contains("waiting for your answer"), "{:?}", list[0].last_error);
        let n = list[0].next_run.unwrap();
        plan_tick(&mut list, &busy, n + 1);
        assert_eq!(list[0].skipped, 2);
        assert!(list[0].last_error.as_deref().unwrap().starts_with("Skipped 2 runs"));
        // Once free, the next slot runs and the counter resets.
        let n = list[0].next_run.unwrap();
        assert!(plan_tick(&mut list, &HashMap::new(), n + 1).contains(&("a".to_string(), RunKind::Scheduled)));
        assert_eq!(list[0].skipped, 0);
    }

    #[test]
    fn unreadable_routines_are_never_wiped() {
        let d = std::env::temp_dir().join(format!("kite-routines-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("routines.json");
        // One entry from a newer build (unknown schedule kind) next to a good one.
        let good = serde_json::to_value({
            let mut r = routine("good");
            r.title = "Good".into();
            r
        })
        .unwrap();
        let future = serde_json::json!({"id": "r-new", "title": "Future", "task": "t", "schedule": {"kind": "monthly", "at": "09:00"}});
        std::fs::write(&path, serde_json::to_vec(&vec![good, future.clone()]).unwrap()).unwrap();
        let r = Routines::new(path.clone(), Weak::new());
        assert_eq!(r.list().len(), 1);
        r.changed(); // no runtime: writes synchronously
        let back: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(back.len(), 2, "the unreadable entry is kept");
        assert!(back.contains(&future));
        // A file that isn't a list at all: left alone (with a .bad copy) until the user saves.
        std::fs::write(&path, b"{oops").unwrap();
        let r = Routines::new(path.clone(), Weak::new());
        assert!(r.list().is_empty());
        r.changed();
        assert_eq!(std::fs::read(&path).unwrap(), b"{oops");
        assert!(std::fs::read_dir(&d).unwrap().filter_map(Result::ok).any(|e| e.file_name().to_string_lossy().starts_with("routines.json.bad-")));
        r.save(Routine::new("New", "do it", sched(ScheduleKind::Daily, "09:00", None))).unwrap();
        let back: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(back.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn retries_then_pauses_but_not_offline() {
        let now = 1_000_000;
        let mut r = routine("a");
        // Fail, retry, retry → one counted failure.
        for i in 0..3 {
            apply_outcome(&mut r, JobStatus::Failed, Some("model said no"), now);
            if i < 2 {
                assert_eq!(r.attempt, i + 1);
                assert_eq!(r.retry_at, Some(now + RETRY_BACKOFF[i as usize].as_millis() as i64));
            }
        }
        assert_eq!((r.fails, r.attempt, r.retry_at), (1, 0, None));
        // Two more failed runs → paused.
        for _ in 0..6 {
            apply_outcome(&mut r, JobStatus::Failed, Some("model said no"), now);
        }
        assert_eq!(r.fails, 3);
        assert!(r.paused_reason.as_deref().unwrap().contains("model said no"));
        // Offline failures never count.
        let mut o = routine("o");
        for _ in 0..12 {
            apply_outcome(&mut o, JobStatus::Failed, Some("stream disconnected before completion: error sending request"), now);
        }
        assert_eq!(o.fails, 0);
        assert!(o.paused_reason.is_none());
        // Success resets.
        r.paused_reason = None;
        apply_outcome(&mut r, JobStatus::Done, None, now);
        assert_eq!(r.fails, 0);
        // A due retry runs even before the next slot.
        let mut list = vec![routine("x")];
        list[0].next_run = Some(now + 3_600_000);
        list[0].retry_at = Some(now - 1);
        assert_eq!(plan_tick(&mut list, &HashMap::new(), now), vec![("x".to_string(), RunKind::Retry)]);
        assert_eq!(list[0].retry_at, None);
    }

    #[test]
    fn offline_detection() {
        assert!(is_offline_error("Network is unreachable"));
        assert!(is_offline_error("request timed out"));
        assert!(!is_offline_error("The model refused"));
    }
}
