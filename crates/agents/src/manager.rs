//! The job manager: background Codex jobs, their event pump, "needs you" requests,
//! follow-ups, persistence and resume.
//!
//! Locking: `st` is a std mutex and is never held across an `.await` or while calling the
//! host. Effects (UI events, saves, starting turns) are collected in [`Fx`] and applied after
//! the lock is released.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use codex_rpc::{CodexClient, Notification, ServerRequest, ThreadOptions, TurnOptions, WebSearch};
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, OnceCell, broadcast, mpsc};

use crate::approvals::{self, M_TOOL_CALL};
use crate::folder;
use crate::prompt::{self, ToolHints};
use crate::result::{self, truncate_chars};
use crate::routines::{Routines, now_ms};
use crate::rpc;
use crate::status;
use crate::store::{self, JobRecord, LOG_CAP};
use crate::suggest;
use crate::types::*;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(250);

/// A server request Codex is waiting on us to answer.
#[derive(Debug, Clone)]
struct Pending {
    rpc_id: Value,
    method: String,
    params: Value,
    /// Which Codex client (process) sent it.
    cgen: u64,
}

struct Job {
    rec: JobRecord,
    /// The live turn, once known.
    turn_id: Option<String>,
    /// Turns we interrupted: their completion is ignored.
    ignore_turns: HashSet<String>,
    /// Turns that already completed.
    done_turns: HashSet<String>,
    /// Client generation the thread is loaded on (0 = not loaded in this process).
    loaded_gen: u64,
    pending: HashMap<String, Pending>,
    /// fileChange item id → the files it touches (for approval cards).
    items: HashMap<String, String>,
    /// reasoning item id → summary text so far (for the status line).
    reasoning: HashMap<String, String>,
    /// The last agent message of the current turn.
    turn_text: String,
    /// A non-retried error seen during the turn.
    last_error: Option<String>,
    /// `run_turn` is between taking the input and getting the turn id.
    starting: bool,
    cancel_requested: bool,
    /// Bumped by every `run_turn`; an older run that sees a newer number stops quietly.
    run_seq: u64,
}

impl Job {
    fn new(rec: JobRecord) -> Self {
        Job {
            rec,
            turn_id: None,
            ignore_turns: HashSet::new(),
            done_turns: HashSet::new(),
            loaded_gen: 0,
            pending: HashMap::new(),
            items: HashMap::new(),
            reasoning: HashMap::new(),
            turn_text: String::new(),
            last_error: None,
            starting: false,
            cancel_requested: false,
            run_seq: 0,
        }
    }

    fn status(&self) -> JobStatus {
        self.rec.summary.status
    }

    fn dir(&self) -> PathBuf {
        PathBuf::from(&self.rec.summary.folder)
    }

    /// Add a live-log line; returns the event for the UI.
    fn log(&mut self, text: impl Into<String>) -> JobEvent {
        let text = text.into();
        if self.rec.log.len() >= LOG_CAP {
            self.rec.log.pop_front();
        }
        self.rec.log.push_back(text.clone());
        JobEvent::JobLog { id: self.rec.summary.id.clone(), text }
    }

    fn set_line(&mut self, line: impl Into<String>) -> bool {
        let line = line.into();
        if self.rec.summary.status_line != line {
            self.rec.summary.status_line = line;
            true
        } else {
            false
        }
    }

    /// Needs left → needs_you; none → running.
    fn refresh_needs_status(&mut self) {
        let s = &mut self.rec.summary;
        if s.status.is_active() {
            if s.needs.is_empty() {
                if s.status == JobStatus::NeedsYou {
                    s.status = JobStatus::Running;
                    s.status_line = "Working".into();
                }
            } else {
                s.status = JobStatus::NeedsYou;
                s.status_line = format!("Needs you: {}", truncate_chars(&s.needs[0].text, 80));
            }
        }
    }

    fn cap_turn_sets(&mut self) {
        if self.done_turns.len() > 64 {
            self.done_turns.clear();
        }
        if self.ignore_turns.len() > 64 {
            self.ignore_turns.clear();
        }
    }
}

#[derive(Default)]
struct State {
    jobs: HashMap<JobId, Job>,
    /// Codex thread id → job id.
    threads: HashMap<String, JobId>,
    queue: VecDeque<JobId>,
}

/// Effects collected under the lock and applied after it.
#[derive(Default)]
struct Fx {
    events: Vec<JobEvent>,
    dirty: Vec<JobId>,
    start_turn: Vec<JobId>,
    pump: bool,
    routine_end: Vec<(RoutineId, JobId, JobStatus, Option<String>)>,
    respond: Vec<(u64, Value, Value)>,
}

impl Fx {
    fn job(&mut self, j: &Job) {
        self.events.push(JobEvent::Job { job: j.rec.summary.clone() });
        self.dirty.push(j.rec.summary.id.clone());
    }
}

/// End a job's current run (done / failed / cancelled / cut off).
fn finish(j: &mut Job, status: JobStatus, error: Option<String>, fx: &mut Fx) {
    let s = &mut j.rec.summary;
    s.status = status;
    s.finished_at = Some(now_ms());
    s.error = error.clone();
    s.status_line = match status {
        JobStatus::Done => "Done".into(),
        JobStatus::Failed => format!("Failed: {}", truncate_chars(error.as_deref().unwrap_or("unknown error"), 80)),
        JobStatus::Cancelled => "Cancelled".into(),
        JobStatus::CutOff => "Cut off: press Resume to continue".into(),
        _ => s.status_line.clone(),
    };
    if status == JobStatus::CutOff {
        for n in &mut s.needs {
            n.stale = true;
        }
    } else {
        s.needs.clear();
    }
    j.pending.clear();
    j.turn_id = None;
    j.items.clear();
    j.reasoning.clear();
    fx.job(j);
    fx.pump = true;
    if let Some(r) = &j.rec.summary.routine {
        fx.routine_end.push((r.clone(), j.rec.summary.id.clone(), status, error));
    }
}

pub struct JobManager {
    host: Arc<dyn Host>,
    jobs_root: PathBuf,
    state_dir: PathBuf,
    cfg: RwLock<AgentCfg>,
    st: Mutex<State>,
    /// Serialises getting a Codex client.
    client_slot: tokio::sync::Mutex<()>,
    client: Mutex<Option<(Arc<CodexClient>, u64)>>,
    cgen: AtomicU64,
    dirty: Mutex<HashSet<JobId>>,
    removed: Mutex<HashSet<JobId>>,
    save_wake: Arc<Notify>,
    saver_started: AtomicBool,
    flush_lock: tokio::sync::Mutex<()>,
    routines: Arc<Routines>,
    hints: OnceCell<ToolHints>,
    req_seq: AtomicU64,
    me: Weak<JobManager>,
}

impl JobManager {
    pub fn new(host: Arc<dyn Host>, jobs_root: PathBuf, state_dir: PathBuf, cfg: AgentCfg) -> Arc<Self> {
        Arc::new_cyclic(|me: &Weak<JobManager>| JobManager {
            host,
            routines: Routines::new(state_dir.join("routines.json"), me.clone()),
            jobs_root,
            state_dir,
            cfg: RwLock::new(cfg),
            st: Mutex::new(State::default()),
            client_slot: tokio::sync::Mutex::new(()),
            client: Mutex::new(None),
            cgen: AtomicU64::new(0),
            dirty: Mutex::new(HashSet::new()),
            removed: Mutex::new(HashSet::new()),
            save_wake: Arc::new(Notify::new()),
            saver_started: AtomicBool::new(false),
            flush_lock: tokio::sync::Mutex::new(()),
            hints: OnceCell::new(),
            req_seq: AtomicU64::new(1),
            me: me.clone(),
        })
    }

    pub fn cfg(&self) -> AgentCfg {
        self.cfg.read().unwrap().clone()
    }

    /// New settings (model, MCP servers, apps…) for jobs started from now on.
    pub fn set_cfg(&self, cfg: AgentCfg) {
        *self.cfg.write().unwrap() = cfg;
        self.pump_queue();
    }

    pub fn routines(&self) -> Arc<Routines> {
        self.routines.clone()
    }

    pub fn jobs_root(&self) -> &Path {
        &self.jobs_root
    }

    pub(crate) fn emit(&self, ev: JobEvent) {
        self.host.emit(ev);
    }

    pub(crate) fn host_memory_block(&self) -> Option<String> {
        self.host.memory_block()
    }

    pub(crate) fn status_of(&self, id: &str) -> Option<JobStatus> {
        self.st.lock().unwrap().jobs.get(id).map(Job::status)
    }

    // ---- queries ------------------------------------------------------------------------

    /// All jobs, newest first.
    pub fn list(&self) -> Vec<JobSummary> {
        let st = self.st.lock().unwrap();
        let mut v: Vec<JobSummary> = st.jobs.values().map(|j| j.rec.summary.clone()).collect();
        v.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));
        v
    }

    pub fn get(&self, id: &str) -> Option<JobDetail> {
        let st = self.st.lock().unwrap();
        let j = st.jobs.get(id)?;
        Some(JobDetail {
            summary: j.rec.summary.clone(),
            task: j.rec.spec.task.clone(),
            context: j.rec.spec.context.clone(),
            log: j.rec.log.iter().cloned().collect(),
            final_message: j.rec.final_message.clone(),
            thread_id: j.rec.thread_id.clone(),
            pending_follow_ups: j.rec.follow_ups.clone(),
        })
    }

    /// Past and current jobs whose title, task or answer mention every word of `query`.
    pub fn search(&self, query: &str, max: usize) -> Vec<JobSummary> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut hits: Vec<JobSummary> = {
            let st = self.st.lock().unwrap();
            st.jobs
                .values()
                .filter(|j| {
                    let hay = format!("{} {} {}", j.rec.summary.title, j.rec.spec.task, j.rec.final_message).to_lowercase();
                    words.iter().all(|w| hay.contains(w))
                })
                .map(|j| j.rec.summary.clone())
                .collect()
        };
        hits.sort_by_key(|h| std::cmp::Reverse(h.created_at));
        hits.truncate(max);
        hits
    }

    // ---- lifecycle ----------------------------------------------------------------------

    /// Queue a new job; it starts as soon as a slot is free.
    pub async fn spawn(&self, spec: JobSpec) -> anyhow::Result<JobId> {
        self.spawn_with_id(spec, new_job_id()).await
    }

    /// [`JobManager::spawn`] with an id chosen by the caller (from [`new_job_id`]), so the
    /// caller can record it before the job can possibly end (routines).
    pub async fn spawn_with_id(&self, spec: JobSpec, id: JobId) -> anyhow::Result<JobId> {
        if !store::valid_id(&id) || self.st.lock().unwrap().jobs.contains_key(&id) {
            anyhow::bail!("bad or duplicate job id");
        }
        let mut spec = spec;
        spec.task = spec.task.trim().to_owned();
        if spec.task.is_empty() {
            anyhow::bail!("a job needs a task");
        }
        if spec.title.trim().is_empty() {
            spec.title = title_from_task(&spec.task);
        }
        spec.title = truncate_chars(spec.title.trim(), 80);
        let date = chrono::Local::now().format("%Y-%m-%d").to_string();
        let (root, title) = (self.jobs_root.clone(), spec.title.clone());
        let dir = tokio::task::spawn_blocking(move || folder::create_job_dir(&root, &date, &title)).await??;
        let summary = JobSummary {
            id: id.clone(),
            title: spec.title.clone(),
            status: JobStatus::Queued,
            created_at: now_ms(),
            started_at: None,
            finished_at: None,
            status_line: "Waiting to start".into(),
            plan: Vec::new(),
            folder: dir.to_string_lossy().into_owned(),
            needs: Vec::new(),
            result: None,
            routine: spec.routine.clone(),
            error: None,
        };
        let rec = JobRecord {
            version: store::RECORD_VERSION,
            summary,
            spec,
            thread_id: None,
            started_initial: false,
            follow_ups: Vec::new(),
            resume_pending: false,
            offline_answers: Vec::new(),
            log: VecDeque::new(),
            final_message: String::new(),
        };
        let mut fx = Fx::default();
        {
            let mut st = self.st.lock().unwrap();
            let j = Job::new(rec);
            fx.job(&j);
            st.jobs.insert(id.clone(), j);
            st.queue.push_back(id.clone());
        }
        fx.pump = true;
        tracing::info!("agents: job {id} queued");
        self.apply(fx);
        Ok(id)
    }

    /// Stop a job: interrupts its turn (or takes it out of the queue).
    pub async fn cancel(&self, id: &str) {
        let mut fx = Fx::default();
        let mut interrupt = None;
        {
            let mut st = self.st.lock().unwrap();
            let st = &mut *st;
            let Some(j) = st.jobs.get_mut(id) else { return };
            match j.status() {
                JobStatus::Queued | JobStatus::CutOff => {
                    st.queue.retain(|q| q != id);
                    finish(j, JobStatus::Cancelled, None, &mut fx);
                }
                JobStatus::Running | JobStatus::NeedsYou => {
                    j.cancel_requested = true;
                    for (_, p) in j.pending.drain() {
                        fx.respond.push((p.cgen, p.rpc_id.clone(), approvals::cancel_response(&p.method, &p.params)));
                    }
                    if let (Some(t), Some(turn)) = (j.rec.thread_id.clone(), j.turn_id.take()) {
                        j.ignore_turns.insert(turn.clone());
                        interrupt = Some((t, turn));
                    }
                    let ev = j.log("■ cancelled by you");
                    fx.events.push(ev);
                    finish(j, JobStatus::Cancelled, None, &mut fx);
                }
                _ => return,
            }
        }
        tracing::info!("agents: job {id} cancelled");
        let client = self.current_client();
        self.apply(fx);
        if let (Some((t, turn)), Some((c, _))) = (interrupt, client)
            && let Err(e) = c.interrupt_turn(&t, &turn).await
        {
            tracing::debug!("agents: interrupt {id}: {e}");
        }
    }

    /// Send the user's follow-up: steers the running turn when possible, otherwise runs it as
    /// the next turn on the same thread.
    pub async fn follow_up(&self, id: &str, text: String) -> anyhow::Result<()> {
        let text = text.trim().to_owned();
        if text.is_empty() {
            anyhow::bail!("empty follow-up");
        }
        let mut fx = Fx::default();
        let mut steer = None;
        let mut resume = false;
        {
            let mut st = self.st.lock().unwrap();
            let st = &mut *st;
            let j = st.jobs.get_mut(id).ok_or_else(|| anyhow::anyhow!("no job {id}"))?;
            let ev = j.log(format!("→ you: {}", truncate_chars(&text, 300)));
            fx.events.push(ev);
            match j.status() {
                JobStatus::Running | JobStatus::NeedsYou => match (&j.rec.thread_id, &j.turn_id, j.starting) {
                    (Some(t), Some(turn), false) => steer = Some((t.clone(), turn.clone())),
                    _ => j.rec.follow_ups.push(text.clone()),
                },
                JobStatus::Queued => j.rec.follow_ups.push(text.clone()),
                JobStatus::CutOff => {
                    j.rec.follow_ups.push(text.clone());
                    resume = true;
                }
                JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled => {
                    j.rec.follow_ups.push(text.clone());
                    requeue(st, id, &mut fx);
                }
            }
            if let Some(j) = st.jobs.get(id) {
                fx.dirty.push(j.rec.summary.id.clone());
            }
        }
        self.apply(fx);
        if resume {
            return self.resume(id).await;
        }
        if let Some((thread, turn)) = steer {
            let client = self.current_client();
            let ok = match &client {
                Some((c, _)) => match rpc::turn_steer(c, &thread, &turn, &text).await {
                    Ok(_) => true,
                    Err(e) => {
                        tracing::debug!("agents: steer {id} failed ({}); queueing", rpc::error_text(&e));
                        false
                    }
                },
                None => false,
            };
            if !ok {
                // The turn may have ended meanwhile: run it as the next turn.
                let mut fx = Fx::default();
                {
                    let mut st = self.st.lock().unwrap();
                    let st = &mut *st;
                    if let Some(j) = st.jobs.get_mut(id) {
                        j.rec.follow_ups.push(text);
                        fx.dirty.push(id.to_owned());
                        if j.status().is_terminal() {
                            requeue(st, id, &mut fx);
                        }
                    }
                }
                self.apply(fx);
            }
        }
        Ok(())
    }

    /// Answer a "needs you" request.
    pub async fn answer(&self, id: &str, request: &str, answer: Answer) {
        self.answer_as(id, request, answer, None).await
    }

    /// Decline the needs of routine jobs that have waited longer than `max_age` (so the
    /// routine isn't stuck behind one unanswered card). Returns `(routine, hours waited)`.
    pub async fn expire_routine_needs(&self, max_age: Duration) -> Vec<(RoutineId, u64)> {
        let cutoff = now_ms() - max_age.as_millis() as i64;
        let expired: Vec<(JobId, String, RoutineId)> = {
            let st = self.st.lock().unwrap();
            st.jobs
                .values()
                .filter(|j| j.status() == JobStatus::NeedsYou)
                .filter_map(|j| j.rec.summary.routine.clone().map(|r| (j, r)))
                .flat_map(|(j, r)| {
                    j.rec.summary.needs.iter().filter(|n| !n.stale && n.shown_at > 0 && n.shown_at < cutoff).map(move |n| (j.rec.summary.id.clone(), n.request.clone(), r.clone()))
                })
                .collect()
        };
        let hours = (max_age.as_secs() / 3600).max(1);
        let mut out: Vec<(RoutineId, u64)> = Vec::new();
        for (job, request, routine) in expired {
            tracing::info!("agents: routine job {job}: no answer to {request} after {hours} h; declining");
            self.answer_as(&job, &request, Answer::Deny, Some(format!("⏱ no answer after {hours} h, so Kite said no"))).await;
            if !out.iter().any(|(r, _)| *r == routine) {
                out.push((routine, hours));
            }
        }
        out
    }

    async fn answer_as(&self, id: &str, request: &str, answer: Answer, note: Option<String>) {
        let mut fx = Fx::default();
        let mut external = false;
        let mut resume = false;
        {
            let mut st = self.st.lock().unwrap();
            let Some(j) = st.jobs.get_mut(id) else { return };
            if let Some(p) = j.pending.remove(request) {
                j.rec.summary.needs.retain(|n| n.request != request);
                let resp = approvals::response_for(&p.method, &p.params, &answer);
                fx.respond.push((p.cgen, p.rpc_id, resp));
                let ev = j.log(note.clone().unwrap_or_else(|| format!("→ you answered: {}", truncate_chars(&answer.words(), 200))));
                fx.events.push(ev);
                j.refresh_needs_status();
                fx.job(j);
            } else if let Some(pos) = j.rec.summary.needs.iter().position(|n| n.request == request) {
                let need = j.rec.summary.needs.remove(pos);
                if need.stale {
                    j.rec.offline_answers.push(format!("While you were stopped, the user answered your pending request \"{}\": {}", need.text, answer.words()));
                    resume = j.status() == JobStatus::CutOff;
                } else {
                    external = true;
                    j.refresh_needs_status();
                }
                fx.job(j);
            } else {
                return;
            }
        }
        self.apply(fx);
        if external {
            self.host.on_answer(&id.to_owned(), request, &answer);
        }
        if resume
            && let Err(e) = self.resume(id).await
        {
            tracing::warn!("agents: resume {id} after answer: {e:#}");
        }
    }

    /// Continue a cut-off (or failed) job: `thread/resume`, then a "continue" turn.
    pub async fn resume(&self, id: &str) -> anyhow::Result<()> {
        let mut fx = Fx::default();
        {
            let mut st = self.st.lock().unwrap();
            let st = &mut *st;
            let j = st.jobs.get_mut(id).ok_or_else(|| anyhow::anyhow!("no job {id}"))?;
            match j.status() {
                JobStatus::CutOff | JobStatus::Failed | JobStatus::Cancelled => {}
                other => anyhow::bail!("job is {}; only cut-off or failed jobs can be resumed", other.as_str()),
            }
            j.rec.resume_pending = j.rec.started_initial && j.rec.thread_id.is_some();
            let stale: Vec<Need> = j.rec.summary.needs.drain(..).filter(|n| n.stale).collect();
            for n in stale {
                j.rec.offline_answers.push(format!("Your earlier request \"{}\" was not answered; ask again if you still need it.", n.text));
            }
            requeue(st, id, &mut fx);
        }
        self.apply(fx);
        Ok(())
    }

    /// Forget a job (its folder stays).
    pub async fn delete(&self, id: &str) {
        self.delete_with_folder(id, false).await;
    }

    /// Forget a job; with `remove_folder`, also delete its folder (only if it is inside the
    /// jobs root).
    pub async fn delete_with_folder(&self, id: &str, remove_folder: bool) {
        self.cancel(id).await;
        let removed = {
            let mut st = self.st.lock().unwrap();
            st.queue.retain(|q| q != id);
            let j = st.jobs.remove(id);
            if let Some(t) = j.as_ref().and_then(|j| j.rec.thread_id.clone()) {
                st.threads.remove(&t);
            }
            j
        };
        let Some(j) = removed else { return };
        self.dirty.lock().unwrap().remove(id);
        self.removed.lock().unwrap().insert(id.to_owned());
        self.wake_saver();
        if remove_folder {
            let dir = j.dir();
            let root = self.jobs_root.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let (Ok(d), Ok(r)) = (dir.canonicalize(), root.canonicalize())
                    && d.starts_with(&r) && d != r
                {
                    let _ = std::fs::remove_dir_all(&d);
                }
            })
            .await;
        }
        if let (Some(t), Some((c, _))) = (j.rec.thread_id.clone(), self.current_client()) {
            let _ = rpc::thread_archive(&c, &t).await;
        }
        self.host.emit(JobEvent::Jobs { jobs: self.list() });
    }

    /// At startup: load saved jobs. Jobs that were queued, running or waiting on the user are
    /// marked `cut_off` (their questions are kept). Old finished jobs are pruned. Starts the
    /// routine scheduler.
    pub async fn restore(&self) {
        let dir = self.state_dir.clone();
        let recs = tokio::task::spawn_blocking(move || store::load_all(&dir)).await.unwrap_or_default();
        let mut fx = Fx::default();
        let n = recs.len();
        {
            let mut st = self.st.lock().unwrap();
            for rec in recs {
                let id = rec.summary.id.clone();
                if st.jobs.contains_key(&id) {
                    continue;
                }
                let mut j = Job::new(rec);
                if matches!(j.status(), JobStatus::Queued | JobStatus::Running | JobStatus::NeedsYou) {
                    let mut tmp = Fx::default();
                    finish(&mut j, JobStatus::CutOff, Some("Kite closed before this job finished.".into()), &mut tmp);
                    fx.dirty.push(id.clone());
                }
                if let Some(t) = &j.rec.thread_id {
                    st.threads.insert(t.clone(), id.clone());
                }
                st.jobs.insert(id, j);
            }
        }
        tracing::info!("agents: restored {n} jobs");
        self.apply(fx);
        self.prune();
        self.host.emit(JobEvent::Jobs { jobs: self.list() });
        self.host.emit(JobEvent::Routines { routines: self.routines.list() });
        if tokio::runtime::Handle::try_current().is_ok() {
            self.routines.start();
        }
    }

    /// Forget finished (and cut-off) jobs older than `keep_days`. Folders stay.
    pub fn prune(&self) -> usize {
        let keep_ms = self.cfg.read().unwrap().keep_days.max(1) as i64 * 86_400_000;
        let cutoff = now_ms() - keep_ms;
        let gone: Vec<JobId> = {
            let mut st = self.st.lock().unwrap();
            let old: Vec<JobId> = st
                .jobs
                .values()
                .filter(|j| {
                    let s = &j.rec.summary;
                    (s.status.is_terminal() || s.status == JobStatus::CutOff) && s.finished_at.unwrap_or(s.created_at) < cutoff
                })
                .map(|j| j.rec.summary.id.clone())
                .collect();
            for id in &old {
                if let Some(j) = st.jobs.remove(id)
                    && let Some(t) = j.rec.thread_id
                {
                    st.threads.remove(&t);
                }
            }
            old
        };
        if !gone.is_empty() {
            {
                let mut d = self.dirty.lock().unwrap();
                let mut r = self.removed.lock().unwrap();
                for id in &gone {
                    d.remove(id);
                    r.insert(id.clone());
                }
            }
            self.wake_saver();
            tracing::info!("agents: pruned {} old jobs", gone.len());
        }
        gone.len()
    }

    /// Show a need the host owns (`mac_step`, `folder`) on a job's card. Answers come back
    /// through `Host::on_answer`.
    pub fn add_need(&self, id: &str, mut need: Need) -> bool {
        let mut fx = Fx::default();
        {
            let mut st = self.st.lock().unwrap();
            let Some(j) = st.jobs.get_mut(id) else { return false };
            need.stale = false;
            need.shown_at = now_ms();
            j.rec.summary.needs.retain(|n| n.request != need.request);
            j.rec.summary.needs.push(need);
            j.refresh_needs_status();
            fx.job(j);
        }
        self.apply(fx);
        true
    }

    /// Remove a host-owned need (e.g. the consent card was answered elsewhere).
    pub fn resolve_need(&self, id: &str, request: &str) {
        let mut fx = Fx::default();
        {
            let mut st = self.st.lock().unwrap();
            let Some(j) = st.jobs.get_mut(id) else { return };
            let before = j.rec.summary.needs.len();
            j.rec.summary.needs.retain(|n| n.request != request);
            if before == j.rec.summary.needs.len() {
                return;
            }
            j.refresh_needs_status();
            fx.job(j);
        }
        self.apply(fx);
    }

    /// Three task ideas from the user's memory (an ephemeral, read-only, toolless thread).
    pub async fn daily_suggestions(&self, memory_block: String) -> anyhow::Result<Vec<Suggestion>> {
        let (c, _) = self.client().await?;
        let cfg = self.cfg();
        let cwd = self.state_dir.join("suggest-cwd");
        let cwd2 = cwd.clone();
        tokio::task::spawn_blocking(move || std::fs::create_dir_all(cwd2)).await??;
        let mut o = ThreadOptions::toolless(cwd);
        o.model = Some(cfg.model.clone());
        o.developer_instructions = Some(prompt::SUGGEST_INSTRUCTIONS.into());
        // This thread runs with approvalPolicy "never" and its prompt comes from memory that
        // jobs (and so web pages) can write to: no connector apps, none of the user's MCP
        // servers or plugins (fail closed if they can't be listed).
        let user_mcp = self.user_mcp(&c).await?;
        o.disable_mcp = user_mcp.servers.clone();
        if let Some(off) = user_mcp.plugins_table(None) {
            o.config_overrides.insert("plugins".into(), off);
        }
        o.apps_enabled = Some(false);
        let thread = c.start_thread(&o).await?;
        let today = chrono::Local::now().format("%A %Y-%m-%d").to_string();
        let turn = c
            .start_turn(&thread, vec![rpc::text_item(&prompt::suggest_prompt(&memory_block, &today))], &TurnOptions { model: Some(cfg.model), effort: Some("low".into()), service_tier: None })
            .await?;
        let text = turn.collect_text(Duration::from_secs(120)).await;
        c.archive_or_forget(&thread).await;
        let list = suggest::parse_suggestions(&text?);
        if list.is_empty() {
            anyhow::bail!("no suggestions in the reply");
        }
        Ok(list)
    }

    // ---- server requests ----------------------------------------------------------------

    /// Route one server→client request. Returns it back untouched when it isn't for a job
    /// thread, so the app's other handlers (talk mode's dynamic tool) still get it.
    pub fn handle_server_request(&self, req: ServerRequest) -> Option<ServerRequest> {
        let Some(tid) = approvals::request_thread_id(&req.params).map(str::to_owned) else { return Some(req) };
        let mut fx = Fx::default();
        let mut tool_call = None;
        let mut reject = None;
        {
            let mut st = self.st.lock().unwrap();
            let st = &mut *st;
            let Some(id) = st.threads.get(&tid).cloned() else { return Some(req) };
            let Some(j) = st.jobs.get_mut(&id) else { return Some(req) };
            let cgen = self.current_client().map(|(_, g)| g).unwrap_or(0);
            if !j.status().is_active() {
                reject = Some((cgen, approvals::cancel_response(&req.method, &req.params)));
            } else if req.method == M_TOOL_CALL && approvals::is_builtin(&req.params, approvals::SET_PLAN) {
                let args = req.params.get("arguments").cloned().unwrap_or(Value::Null);
                j.rec.summary.plan = approvals::parse_plan(&args);
                fx.job(j);
                let text = if j.rec.summary.plan.is_empty() { "No steps given; send {\"steps\": [{\"step\", \"status\"}]}." } else { "Plan shown to the user." };
                fx.respond.push((cgen, req.id.clone(), approvals::tool_response(vec![json!({"type": "inputText", "text": text})], !j.rec.summary.plan.is_empty())));
            } else if req.method == M_TOOL_CALL && !approvals::is_ask_user(&req.params) {
                let tool = req.params.get("tool").and_then(Value::as_str).unwrap_or("").to_owned();
                let args = req.params.get("arguments").cloned().unwrap_or(Value::Null);
                tool_call = Some((id.clone(), tool, args));
            } else {
                let key = format!("req-{}", self.req_seq.fetch_add(1, Ordering::SeqCst));
                let hint = req.params.get("itemId").and_then(Value::as_str).and_then(|i| j.items.get(i)).cloned();
                match approvals::need_for(&req.method, &req.params, &key, hint.as_deref()) {
                    Some(mut need) => {
                        need.shown_at = now_ms();
                        let ev = j.log(format!("? {}", need.text));
                        fx.events.push(ev);
                        j.pending.insert(key, Pending { rpc_id: req.id.clone(), method: req.method.clone(), params: req.params.clone(), cgen });
                        j.rec.summary.needs.push(need);
                        j.refresh_needs_status();
                        fx.job(j);
                    }
                    None => reject = Some((cgen, Value::Null)),
                }
            }
        }
        let client = self.current_client();
        if let Some((cgen, resp)) = reject
            && let Some((c, g)) = &client
            && *g == cgen
        {
            if resp.is_null() {
                c.respond_error(&req.id, -32601, "Kite jobs don't handle this request");
            } else {
                c.respond(&req.id, resp);
            }
        }
        if let (Some((id, tool, args)), Some((c, _))) = (tool_call, client) {
            let host = self.host.clone();
            let rpc_id = req.id.clone();
            tokio::spawn(async move {
                let out = host.call_tool(&id, &tool, args).await;
                c.respond(&rpc_id, approvals::normalize_tool_output(out));
            });
        }
        self.apply(fx);
        None
    }

    // ---- internals ----------------------------------------------------------------------

    fn current_client(&self) -> Option<(Arc<CodexClient>, u64)> {
        self.client.lock().unwrap().clone().filter(|(c, _)| c.is_alive())
    }

    /// The Codex client, with our event pump attached (one pump per client).
    async fn client(&self) -> anyhow::Result<(Arc<CodexClient>, u64)> {
        let _g = self.client_slot.lock().await;
        if let Some(c) = self.current_client() {
            return Ok(c);
        }
        let c = self.host.codex().await?;
        if !c.is_alive() {
            anyhow::bail!("Codex isn't running");
        }
        let cgen = self.cgen.fetch_add(1, Ordering::SeqCst) + 1;
        let rx = c.subscribe();
        *self.client.lock().unwrap() = Some((c.clone(), cgen));
        self.start_pump(rx, cgen);
        Ok((c, cgen))
    }

    fn start_pump(&self, mut rx: broadcast::Receiver<Notification>, cgen: u64) {
        let me = self.me.clone();
        tokio::spawn(async move {
            loop {
                let n = match rx.recv().await {
                    Ok(n) => n,
                    Err(broadcast::error::RecvError::Lagged(k)) => {
                        tracing::warn!("agents: event pump lagged by {k}; reconciling");
                        if let Some(m) = me.upgrade() {
                            tokio::spawn(async move { m.reconcile().await });
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        if let Some(m) = me.upgrade() {
                            m.on_server_exit(cgen);
                        }
                        break;
                    }
                };
                let Some(m) = me.upgrade() else { break };
                if n.method == "kite/server_exited" {
                    m.on_server_exit(cgen);
                    break;
                }
                m.on_notification(&n);
            }
        });
    }

    /// Codex went away: live jobs are cut off (Resume continues them on the next client).
    fn on_server_exit(&self, cgen: u64) {
        let mut fx = Fx::default();
        {
            let mut cur = self.client.lock().unwrap();
            if cur.as_ref().is_some_and(|(_, g)| *g == cgen) {
                *cur = None;
            }
        }
        {
            let mut st = self.st.lock().unwrap();
            for j in st.jobs.values_mut() {
                if j.loaded_gen == cgen {
                    j.loaded_gen = 0;
                    if j.status().is_active() {
                        j.starting = false;
                        let ev = j.log("⚠ Codex stopped");
                        fx.events.push(ev);
                        finish(j, JobStatus::CutOff, Some("Codex stopped while this job was running.".into()), &mut fx);
                    }
                }
            }
        }
        tracing::warn!("agents: codex client {cgen} exited");
        self.apply(fx);
    }

    /// One notification from Codex → the job it belongs to.
    fn on_notification(&self, n: &Notification) {
        let Some(tid) = n.thread_id() else { return };
        let p = &n.params;
        let mut fx = Fx::default();
        {
            let mut st = self.st.lock().unwrap();
            let Some(id) = st.threads.get(tid).cloned() else { return };
            let Some(j) = st.jobs.get_mut(&id) else { return };
            match n.method.as_str() {
                "turn/started" => {
                    let turn = p.get("turn").and_then(|t| t.get("id")).and_then(Value::as_str).unwrap_or("");
                    if j.status().is_active() && j.turn_id.is_none() && !turn.is_empty() && !j.ignore_turns.contains(turn) && !j.done_turns.contains(turn) {
                        j.turn_id = Some(turn.to_owned());
                    }
                    j.turn_text.clear();
                    j.last_error = None;
                }
                "item/started" => {
                    let item = p.get("item").cloned().unwrap_or(Value::Null);
                    if item.get("type").and_then(Value::as_str) == Some("fileChange")
                        && let (Some(iid), Some(files)) = (item.get("id").and_then(Value::as_str), status::file_change_files(&item))
                    {
                        j.items.insert(iid.to_owned(), files);
                    }
                    if j.status() == JobStatus::Running
                        && let Some(line) = status::started_line(&item)
                        && j.set_line(line)
                    {
                        fx.events.push(JobEvent::Job { job: j.rec.summary.clone() });
                    }
                }
                "item/completed" => {
                    let item = p.get("item").cloned().unwrap_or(Value::Null);
                    let ty = item.get("type").and_then(Value::as_str).unwrap_or("");
                    if ty == "agentMessage"
                        && let Some(t) = item.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty())
                    {
                        j.turn_text = t.to_owned();
                    }
                    if let Some(iid) = item.get("id").and_then(Value::as_str) {
                        j.items.remove(iid);
                        j.reasoning.remove(iid);
                    }
                    if let Some(line) = status::completed_log(&item) {
                        let ev = j.log(line);
                        fx.events.push(ev);
                        fx.dirty.push(id.clone());
                    }
                }
                "item/reasoning/summaryTextDelta" => {
                    let iid = p.get("itemId").and_then(Value::as_str).unwrap_or("").to_owned();
                    let delta = p.get("delta").and_then(Value::as_str).unwrap_or("");
                    let buf = j.reasoning.entry(iid).or_default();
                    buf.push_str(delta);
                    if buf.len() > 4000 {
                        let cut = buf.len() - 2000;
                        let cut = (cut..buf.len()).find(|i| buf.is_char_boundary(*i)).unwrap_or(buf.len());
                        buf.drain(..cut);
                    }
                    let title = status::reasoning_title(buf);
                    if let Some(t) = title
                        && j.status() == JobStatus::Running && j.set_line(t)
                    {
                        fx.events.push(JobEvent::Job { job: j.rec.summary.clone() });
                    }
                }
                "turn/plan/updated" => {
                    j.rec.summary.plan = approvals::parse_plan(p);
                    fx.job(j);
                }
                "error" => {
                    let err = p.get("error").cloned().unwrap_or(Value::Null);
                    let msg = err.get("message").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| err.to_string());
                    let retry = p.get("willRetry").and_then(Value::as_bool).unwrap_or(false);
                    if !retry {
                        j.last_error = Some(msg.clone());
                    }
                    let ev = j.log(format!("⚠ {}{}", truncate_chars(&msg, 300), if retry { " (retrying)" } else { "" }));
                    fx.events.push(ev);
                }
                "serverRequest/resolved" => {
                    let rid = p.get("requestId").cloned().unwrap_or(Value::Null);
                    let keys: Vec<String> = j.pending.iter().filter(|(_, v)| v.rpc_id == rid).map(|(k, _)| k.clone()).collect();
                    if !keys.is_empty() {
                        for k in &keys {
                            j.pending.remove(k);
                        }
                        j.rec.summary.needs.retain(|n| !keys.contains(&n.request));
                        j.refresh_needs_status();
                        fx.job(j);
                    }
                }
                "turn/completed" => {
                    let turn = p.get("turn").cloned().unwrap_or(Value::Null);
                    let turn_id = turn.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                    complete_turn(&mut st, &id, &turn_id, &turn, &mut fx);
                }
                _ => {}
            }
        }
        self.apply(fx);
    }

    /// After a lagged pump: ask Codex which live turns already ended and finish them.
    async fn reconcile(&self) {
        let Some((c, _)) = self.current_client() else { return };
        let live: Vec<(JobId, String)> = {
            let st = self.st.lock().unwrap();
            st.jobs
                .values()
                .filter(|j| j.status().is_active() && !j.starting && j.turn_id.is_some())
                .filter_map(|j| j.rec.thread_id.clone().map(|t| (j.rec.summary.id.clone(), t)))
                .collect()
        };
        for (_, thread) in live {
            let Ok(v) = rpc::thread_read(&c, &thread, true).await else { continue };
            let t = v.get("thread").cloned().unwrap_or(Value::Null);
            let active = t.get("status").and_then(|s| s.get("type")).and_then(Value::as_str) == Some("active");
            if active {
                continue;
            }
            let Some(last) = t.get("turns").and_then(Value::as_array).and_then(|a| a.last()).cloned() else { continue };
            if last.get("status").and_then(Value::as_str) == Some("inProgress") {
                continue;
            }
            // Recover the final message from the turn's items.
            let text = last
                .get("items")
                .and_then(Value::as_array)
                .and_then(|items| items.iter().rev().find(|i| i.get("type").and_then(Value::as_str) == Some("agentMessage")))
                .and_then(|i| i.get("text").and_then(Value::as_str))
                .map(str::to_owned);
            if let Some(text) = text {
                let mut st = self.st.lock().unwrap();
                if let Some(id) = st.threads.get(&thread).cloned()
                    && let Some(j) = st.jobs.get_mut(&id)
                {
                    j.turn_text = text;
                }
            }
            self.on_notification(&Notification { method: "turn/completed".into(), params: json!({"threadId": thread, "turn": last}) });
        }
    }

    /// Start the next job(s) from the queue while there is room.
    fn pump_queue(&self) {
        let Some(me) = self.me.upgrade() else { return };
        let max = self.cfg.read().unwrap().max_running.max(1);
        let mut fx = Fx::default();
        let mut starts = Vec::new();
        {
            let mut st = self.st.lock().unwrap();
            let st = &mut *st;
            // A job waiting on the user holds no run slot (it can wait for hours); a looser cap
            // keeps the number of live turns bounded.
            let mut active = st.jobs.values().filter(|j| j.status() == JobStatus::Running).count();
            let mut live = st.jobs.values().filter(|j| j.status().is_active()).count();
            while active < max && live < max * LIVE_TURNS_PER_SLOT {
                let Some(id) = st.queue.pop_front() else { break };
                let Some(j) = st.jobs.get_mut(&id) else { continue };
                if j.status() != JobStatus::Queued {
                    continue;
                }
                let s = &mut j.rec.summary;
                s.status = JobStatus::Running;
                s.started_at.get_or_insert(now_ms());
                s.status_line = "Starting".into();
                s.error = None;
                j.starting = true;
                fx.job(j);
                starts.push(id);
                active += 1;
                live += 1;
            }
        }
        self.apply(fx);
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        for id in starts {
            tokio::spawn(me.clone().run_turn(id));
        }
    }

    /// The user's Codex MCP servers (from `config/read`) and the plugins that bring
    /// screen- or browser-control MCP servers (from `mcpServerStatus/list`), read fresh for
    /// every job start (never cached: a server added mid-session must be switched off too).
    ///
    /// Fails closed: if the config can't be read (after one retry) the job doesn't start; if
    /// the status list can't be read, every plugin in the config is switched off.
    async fn user_mcp(&self, c: &CodexClient) -> anyhow::Result<UserMcp> {
        let config = async {
            match c.config().await {
                Ok(v) => Ok(v),
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    c.config().await
                }
            }
        };
        let status = tokio::time::timeout(USER_MCP_STATUS_TIMEOUT, c.mcp_status(None));
        let (config, status) = tokio::join!(config, status);
        let config = config.map_err(|e| {
            anyhow::anyhow!("Kite couldn't read your Codex setup ({}), so it can't switch off your own MCP servers and screen-control plugins for this job. Try again in a moment.", rpc::error_text(&e))
        })?;
        let status = match status {
            Ok(Ok(list)) => Some(list),
            Ok(Err(e)) => {
                tracing::warn!("agents: mcpServerStatus/list failed ({}); switching off every plugin for this job", rpc::error_text(&e));
                None
            }
            Err(_) => {
                tracing::warn!("agents: mcpServerStatus/list timed out; switching off every plugin for this job");
                None
            }
        };
        Ok(UserMcp::from_reads(&config, status.as_deref()))
    }

    fn thread_options(&self, dir: &Path, model: &str, hints: &ToolHints, user_mcp: &UserMcp) -> ThreadOptions {
        let cfg = self.cfg();
        let today = chrono::Local::now().format("%A %Y-%m-%d").to_string();
        let mut o = ThreadOptions::toolless(dir.to_path_buf());
        o.model = Some(model.to_owned());
        o.developer_instructions = Some(prompt::developer_instructions(dir, &cfg, hints, &today));
        o.dynamic_tools = approvals::merge_tools(self.host.dynamic_tools());
        o.web_search = WebSearch::Live;
        o.ephemeral = false;
        // Only Kite's MCP servers: the user's own Codex servers (e.g. a computer-use server that
        // could click on screen without Kite's consent) are switched off in jobs.
        o.disable_mcp = user_mcp.servers.iter().filter(|n| !cfg.mcp_servers.contains_key(*n)).cloned().collect();
        for (k, v) in &cfg.config_overrides {
            o.config_overrides.insert(k.clone(), v.clone());
        }
        if let Some(off) = user_mcp.plugins_table(o.config_overrides.remove("plugins")) {
            o.config_overrides.insert("plugins".into(), off);
        }
        o.mcp_servers = cfg.mcp_servers.clone();
        o.sandbox = Some("workspace-write".into());
        // Only the job folder is writable: not $TMPDIR or /tmp, where Kite itself (unsandboxed)
        // keeps screenshots and other files. Tools that need a temp folder get one inside the
        // job folder.
        let tmp = dir.join(".kite").join("tmp");
        let _ = std::fs::create_dir_all(&tmp);
        o.sandbox_workspace_write = Some(json!({
            "writable_roots": [dir.to_string_lossy()],
            "network_access": true,
            "exclude_tmpdir_env_var": true,
            "exclude_slash_tmp": true
        }));
        let tmp_s = tmp.to_string_lossy().into_owned();
        o.config_overrides.insert("shell_environment_policy".into(), json!({"set": {"TMPDIR": tmp_s, "TMP": tmp_s, "TEMP": tmp_s}}));
        o.approval_policy = Some(json!("on-request"));
        let mut f = Map::new();
        for k in ["shell_tool", "unified_exec", "view_image"] {
            f.insert(k.into(), json!(true));
        }
        // On-screen and browser control goes through Kite's own consent-gated tools.
        for k in ["computer_use", "browser_use"] {
            f.insert(k.into(), json!(false));
        }
        o.features = f;
        o.apps_enabled = Some(cfg.apps_enabled);
        o
    }

    /// Send the job's next turn: the task, a follow-up, or a "continue" after a cut-off.
    async fn run_turn(self: Arc<Self>, id: JobId) {
        enum Kind {
            First,
            FollowUp,
            Resume,
        }
        // 1. Take the input under the lock.
        let prep = {
            let mut st = self.st.lock().unwrap();
            let Some(j) = st.jobs.get_mut(&id) else { return };
            if !j.status().is_active() {
                j.starting = false;
                return;
            }
            j.starting = true;
            j.cancel_requested = false;
            j.run_seq += 1;
            let run = j.run_seq;
            j.turn_text.clear();
            j.last_error = None;
            let kind = if j.rec.resume_pending {
                Kind::Resume
            } else if !j.rec.started_initial {
                Kind::First
            } else {
                Kind::FollowUp
            };
            let follow_ups = std::mem::take(&mut j.rec.follow_ups);
            let offline = if matches!(kind, Kind::Resume) { std::mem::take(&mut j.rec.offline_answers) } else { Vec::new() };
            let mut text = match kind {
                Kind::First => prompt::first_turn_text(&j.rec.spec.task, j.rec.spec.context.as_deref(), &follow_ups),
                Kind::FollowUp => {
                    if follow_ups.is_empty() {
                        // Nothing to send (e.g. a resume of a job that had finished its turn).
                        prompt::follow_up_text(&["Please finish the task.".to_owned()])
                    } else {
                        prompt::follow_up_text(&follow_ups)
                    }
                }
                Kind::Resume => prompt::resume_text(&offline, &follow_ups),
            };
            if matches!(kind, Kind::First) && !j.rec.offline_answers.is_empty() {
                text.push_str("\n\n");
                text.push_str(&std::mem::take(&mut j.rec.offline_answers).join("\n"));
            }
            let images = if matches!(kind, Kind::First) { j.rec.spec.images.clone() } else { Vec::new() };
            let cfg = self.cfg();
            (
                run,
                text,
                images,
                j.rec.thread_id.clone(),
                j.loaded_gen,
                j.dir(),
                j.rec.spec.model.clone().unwrap_or(cfg.model.clone()),
                j.rec.spec.effort.clone().unwrap_or(cfg.effort.clone()),
                follow_ups,
                offline,
                j.rec.spec.task.clone(),
            )
        };
        let (run, mut text, images, thread_id, loaded_gen, dir, model, effort, follow_ups, offline, task) = prep;

        // 2. Codex.
        let (c, cgen) = match self.client().await {
            Ok(x) => x,
            Err(e) => return self.start_failed(&id, run, follow_ups, offline, format!("Couldn't start Codex: {e:#}")),
        };
        let hints = self.hints.get_or_init(|| async { tokio::task::spawn_blocking(ToolHints::detect).await.unwrap_or_default() }).await;
        // Thread options (with a fresh read of the user's MCP servers and plugins) only when
        // the thread is started or reloaded; a loaded thread keeps the ones it started with.
        let needs_thread = !matches!(&thread_id, Some(_) if loaded_gen == cgen);
        let opts = if needs_thread {
            let user_mcp = match self.user_mcp(&c).await {
                Ok(u) => u,
                Err(e) => return self.start_failed(&id, run, follow_ups, offline, format!("{e:#}")),
            };
            self.thread_options(&dir, &model, hints, &user_mcp)
        } else {
            ThreadOptions::toolless(dir.clone())
        };

        // 3. The thread: new, resumed on this client, or already loaded.
        let thread = match thread_id {
            Some(t) if loaded_gen == cgen => t,
            Some(t) => match rpc::thread_resume(&c, &t, &opts).await {
                Ok(_) => {
                    self.thread_loaded(&id, &t, cgen);
                    t
                }
                Err(e) => {
                    let msg = rpc::error_text(&e);
                    tracing::warn!("agents: thread/resume {id} failed: {msg}; starting a fresh thread");
                    match c.start_thread(&opts).await {
                        Ok(nt) => {
                            text = format!(
                                "[Kite] The earlier conversation for this job couldn't be reloaded ({}), so this is a fresh start in the same folder. The original task was:\n\n{}\n\nCheck .kite/memory.md and the folder for work already done, then:\n\n{text}",
                                truncate_chars(&msg, 120),
                                task
                            );
                            self.thread_loaded(&id, &nt, cgen);
                            nt
                        }
                        Err(e) => return self.start_failed(&id, run, follow_ups, offline, format!("Couldn't reopen the job's thread: {}", rpc::error_text(&e))),
                    }
                }
            },
            None => match c.start_thread(&opts).await {
                Ok(nt) if !nt.is_empty() => {
                    self.thread_loaded(&id, &nt, cgen);
                    nt
                }
                Ok(_) => return self.start_failed(&id, run, follow_ups, offline, "Codex didn't return a thread id".into()),
                Err(e) => return self.start_failed(&id, run, follow_ups, offline, format!("Couldn't start the job's thread: {}", rpc::error_text(&e))),
            },
        };
        if !self.run_is_current(&id, run) {
            if !self.st.lock().unwrap().jobs.contains_key(&id) {
                // Deleted while the thread was starting.
                let _ = rpc::thread_archive(&c, &thread).await;
            }
            return;
        }

        // 4. The turn.
        let mut input = vec![rpc::text_item(&text)];
        input.extend(images.iter().map(|p| codex_rpc::local_image(p)));
        let started = rpc::turn_start(&c, rpc::TurnParams { thread_id: &thread, input, model: Some(&model), effort: Some(&effort), job_dir: &dir }).await;
        match started {
            Ok(turn) => {
                let mut fx = Fx::default();
                let mut interrupt = false;
                let gone = {
                    let mut st = self.st.lock().unwrap();
                    if let Some(j) = st.jobs.get_mut(&id) {
                        let current = j.run_seq == run;
                        if current {
                            j.starting = false;
                        }
                        j.rec.started_initial = true;
                        j.rec.resume_pending = false;
                        if j.done_turns.contains(&turn) {
                            // Already finished (a very fast turn).
                        } else if !current || !j.status().is_active() || j.cancel_requested {
                            j.ignore_turns.insert(turn.clone());
                            interrupt = true;
                        } else {
                            if j.turn_id.is_none() && !turn.is_empty() {
                                j.turn_id = Some(turn.clone());
                            }
                            if j.rec.summary.status_line == "Starting" {
                                j.rec.summary.status_line = "Working".into();
                            }
                            fx.job(j);
                        }
                        fx.dirty.push(id.clone());
                        false
                    } else {
                        true
                    }
                };
                if gone {
                    // Deleted while the turn was starting: don't leave it running unseen.
                    tracing::info!("agents: job {id} was deleted while starting; interrupting turn {turn}");
                    let _ = c.interrupt_turn(&thread, &turn).await;
                    let _ = rpc::thread_archive(&c, &thread).await;
                    return;
                }
                self.apply(fx);
                if interrupt {
                    let _ = c.interrupt_turn(&thread, &turn).await;
                }
                tracing::info!("agents: job {id} turn {turn} started");
            }
            Err(e) => self.start_failed(&id, run, follow_ups, offline, format!("Couldn't start the turn: {}", rpc::error_text(&e))),
        }
    }

    fn thread_loaded(&self, id: &str, thread: &str, cgen: u64) {
        let mut fx = Fx::default();
        {
            let mut st = self.st.lock().unwrap();
            let st = &mut *st;
            if let Some(j) = st.jobs.get_mut(id) {
                if let Some(old) = j.rec.thread_id.replace(thread.to_owned())
                    && old != thread
                {
                    st.threads.remove(&old);
                }
                j.loaded_gen = cgen;
                st.threads.insert(thread.to_owned(), id.to_owned());
                fx.dirty.push(id.to_owned());
            }
        }
        self.apply(fx);
    }

    /// This `run_turn` is still the job's latest and the job still wants a turn. Clears
    /// `starting` when the run has been overtaken by a cancel.
    fn run_is_current(&self, id: &str, run: u64) -> bool {
        let mut st = self.st.lock().unwrap();
        let Some(j) = st.jobs.get_mut(id) else { return false };
        if j.run_seq != run {
            return false;
        }
        if !j.status().is_active() || j.cancel_requested {
            j.starting = false;
            return false;
        }
        true
    }

    fn start_failed(&self, id: &str, run: u64, follow_ups: Vec<String>, offline: Vec<String>, err: String) {
        tracing::warn!("agents: job {id}: {err}");
        let mut fx = Fx::default();
        {
            let mut st = self.st.lock().unwrap();
            let Some(j) = st.jobs.get_mut(id) else { return };
            if j.run_seq != run {
                // A newer run owns the job now; its input is already taken care of.
                return;
            }
            j.starting = false;
            // Keep what wasn't sent so a retry sends it.
            let mut f = follow_ups;
            f.append(&mut j.rec.follow_ups);
            j.rec.follow_ups = f;
            if !offline.is_empty() {
                let mut o = offline;
                o.append(&mut j.rec.offline_answers);
                j.rec.offline_answers = o;
                j.rec.resume_pending = true;
            }
            if j.status().is_active() {
                let ev = j.log(format!("⚠ {err}"));
                fx.events.push(ev);
                finish(j, JobStatus::Failed, Some(err), &mut fx);
            }
        }
        self.apply(fx);
    }

    fn wake_saver(&self) {
        if !self.saver_started.swap(true, Ordering::SeqCst) {
            match tokio::runtime::Handle::try_current() {
                Ok(h) => {
                    let wake = self.save_wake.clone();
                    let me = self.me.clone();
                    h.spawn(async move {
                        loop {
                            wake.notified().await;
                            tokio::time::sleep(SAVE_DEBOUNCE).await;
                            let Some(m) = me.upgrade() else { break };
                            m.flush().await;
                        }
                    });
                }
                Err(_) => {
                    self.saver_started.store(false, Ordering::SeqCst);
                    self.flush_blocking();
                    return;
                }
            }
        }
        self.save_wake.notify_one();
    }

    fn snapshot_writes(&self) -> (Vec<(PathBuf, Vec<u8>)>, Vec<PathBuf>) {
        let ids: Vec<JobId> = self.dirty.lock().unwrap().drain().collect();
        let removed: Vec<JobId> = self.removed.lock().unwrap().drain().collect();
        let mut writes = Vec::new();
        {
            let st = self.st.lock().unwrap();
            for id in ids {
                if let (Some(j), Some(p)) = (st.jobs.get(&id), store::record_path(&self.state_dir, &id))
                    && let Ok(b) = serde_json::to_vec_pretty(&j.rec)
                {
                    writes.push((p, b));
                }
            }
        }
        let removes = removed.iter().filter_map(|id| store::record_path(&self.state_dir, id)).collect();
        (writes, removes)
    }

    fn write_out(writes: Vec<(PathBuf, Vec<u8>)>, removes: Vec<PathBuf>) {
        for (p, b) in writes {
            if let Err(e) = store::atomic_write(&p, &b) {
                tracing::warn!("agents: couldn't save {}: {e}", p.display());
            }
        }
        for p in removes {
            let _ = std::fs::remove_file(p);
        }
    }

    fn flush_blocking(&self) {
        let (w, r) = self.snapshot_writes();
        Self::write_out(w, r);
    }

    /// Write every changed job file now.
    pub async fn flush(&self) {
        let _g = self.flush_lock.lock().await;
        let (w, r) = self.snapshot_writes();
        if w.is_empty() && r.is_empty() {
            return;
        }
        let _ = tokio::task::spawn_blocking(move || Self::write_out(w, r)).await;
    }

    fn apply(&self, fx: Fx) {
        let Fx { events, dirty, start_turn, pump, routine_end, respond } = fx;
        if !respond.is_empty()
            && let Some((c, g)) = self.current_client()
        {
            for (cgen, rpc_id, v) in respond {
                if cgen == g {
                    c.respond(&rpc_id, v);
                }
            }
        }
        for e in events {
            self.host.emit(e);
        }
        if !dirty.is_empty() {
            self.dirty.lock().unwrap().extend(dirty);
            self.wake_saver();
        }
        for (r, j, s, e) in routine_end {
            self.routines.on_job_end(&r, &j, s, e.as_deref());
        }
        if !start_turn.is_empty() && tokio::runtime::Handle::try_current().is_ok()
            && let Some(me) = self.me.upgrade()
        {
            for id in start_turn {
                tokio::spawn(me.clone().run_turn(id));
            }
        }
        if pump {
            self.pump_queue();
        }
    }
}

/// MCP servers that come from the user's own Codex setup.
#[derive(Debug, Clone, Default)]
struct UserMcp {
    /// `config.mcp_servers` names, plus any other non-plugin server the status list shows
    /// (all switched off in jobs unless Kite passes them).
    servers: Vec<String>,
    /// Plugins switched off in jobs: those whose MCP server controls the screen or browser, or
    /// every plugin in the config when the status list couldn't be read.
    plugins_off: Vec<String>,
}

impl UserMcp {
    /// From `config/read`'s `config` and `mcpServerStatus/list` (`None` = couldn't be read).
    fn from_reads(config: &Value, status: Option<&[codex_rpc::apps::McpStatus]>) -> UserMcp {
        let mut servers: Vec<String> = config.get("mcp_servers").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default();
        let mut plugins_off = Vec::new();
        match status {
            Some(list) => {
                for m in list {
                    match m.plugin_id.as_deref().filter(|p| !p.is_empty()) {
                        Some(pid) if is_screen_control_server(m) => plugins_off.push(pid.to_owned()),
                        Some(_) => {}
                        // Not from a plugin and not Codex's own apps server: the user's.
                        None if !BUILTIN_SERVERS.contains(&m.name.as_str()) => servers.push(m.name.clone()),
                        None => {}
                    }
                }
            }
            None => {
                // Fail closed: we can't tell which plugins control the screen, so none run.
                if let Some(p) = config.get("plugins").and_then(Value::as_object) {
                    plugins_off.extend(p.keys().cloned());
                }
            }
        }
        servers.sort();
        servers.dedup();
        plugins_off.sort();
        plugins_off.dedup();
        UserMcp { servers, plugins_off }
    }

    /// The `plugins` config table with ours switched off, merged over `base` (the app's own
    /// `plugins` override, if any). `None` when there is nothing to put in it.
    fn plugins_table(&self, base: Option<Value>) -> Option<Value> {
        let mut off = match base {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        for p in &self.plugins_off {
            off.insert(p.clone(), json!({"enabled": false}));
        }
        (!off.is_empty()).then_some(Value::Object(off))
    }
}

/// Codex's own servers (ChatGPT apps), handled by `features.apps` instead.
const BUILTIN_SERVERS: &[&str] = &["codex_apps", "codex_app"];
/// `mcpServerStatus/list` at job start: past this, fail closed (all plugins off).
const USER_MCP_STATUS_TIMEOUT: Duration = Duration::from_secs(20);
/// Live turns (running + waiting on the user) per run slot.
const LIVE_TURNS_PER_SLOT: usize = 3;

/// Computer-use / browser-use names: Kite's own consent-gated tools do that instead.
fn is_screen_control(name: &str) -> bool {
    let n = name.to_ascii_lowercase().replace(['-', '_', ' '], "");
    [
        "computeruse", "cua", "browseruse", "screencontrol", "playwright", "puppeteer", "selenium", "chromedevtools", "devtools", "browserbase",
        "browsertools", "macautomation", "macosautomation", "desktopcontrol", "desktopautomation", "remotecontrol", "applescript", "osascript",
        "accessibility", "mousecontrol", "keyboardcontrol", "screenshare", "vnc",
    ]
    .iter()
    .any(|k| n.contains(k))
}

/// A status-list server that controls the screen or a browser: by its names (server, plugin,
/// `serverInfo.name`) or by what its tools do (clicking, typing keys, moving the mouse,
/// screenshots of the screen, driving browser tabs).
fn is_screen_control_server(m: &codex_rpc::apps::McpStatus) -> bool {
    let info_name = m.server_info.as_ref().and_then(|i| i.get("name")).and_then(Value::as_str).unwrap_or("");
    if [m.name.as_str(), m.plugin_id.as_deref().unwrap_or(""), info_name].iter().any(|n| is_screen_control(n)) {
        return true;
    }
    let mut hits = HashSet::new();
    for (tool, spec) in &m.tools {
        let t = tool.to_ascii_lowercase();
        let desc = spec.get("description").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        // Whole words of the tool name ("left_click", "browserNavigate" → left, click / browser, navigate).
        let spaced: String = tool.chars().flat_map(|c| if c.is_ascii_uppercase() { vec![' ', c.to_ascii_lowercase()] } else { vec![c] }).collect();
        let words: Vec<&str> = spaced.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let any = |ws: &[&str]| ws.iter().any(|w| words.contains(w));
        if any(&["click", "doubleclick", "rightclick", "tap"]) {
            hits.insert("click");
        }
        if any(&["mouse", "cursor", "drag", "hover"]) {
            hits.insert("mouse");
        }
        if any(&["keypress", "press", "keyboard", "hotkey", "keystroke"]) || t == "type" || t.contains("type_text") || t.contains("typetext") {
            hits.insert("keys");
        }
        if any(&["screenshot", "screen"]) {
            hits.insert("screen");
        }
        if any(&["navigate", "tab", "tabs", "browser", "goto", "url"]) {
            hits.insert("browser");
        }
        if ["computer use", "control the computer", "the user's screen", "browser automation", "control the browser", "automate the browser", "mouse and keyboard"].iter().any(|k| desc.contains(k)) {
            return true;
        }
    }
    // Two kinds of input/screen actions together is screen or browser control.
    let input = hits.contains("click") || hits.contains("mouse") || hits.contains("keys");
    input && hits.len() >= 2
}

/// Put a finished/cut-off job back in the queue for another turn.
fn requeue(st: &mut State, id: &str, fx: &mut Fx) {
    let Some(j) = st.jobs.get_mut(id) else { return };
    let s = &mut j.rec.summary;
    s.status = JobStatus::Queued;
    s.finished_at = None;
    s.error = None;
    s.result = None;
    s.status_line = "Waiting to start".into();
    s.needs.retain(|n| !n.stale);
    fx.job(j);
    if !st.queue.iter().any(|q| q == id) {
        st.queue.push_back(id.to_owned());
    }
    fx.pump = true;
}

/// A turn ended: done (with the parsed result), next follow-up, failed or cancelled.
fn complete_turn(st: &mut State, id: &str, turn_id: &str, turn: &Value, fx: &mut Fx) {
    let Some(j) = st.jobs.get_mut(id) else { return };
    if !turn_id.is_empty() && j.ignore_turns.remove(turn_id) {
        return;
    }
    if !turn_id.is_empty() {
        if j.done_turns.contains(turn_id) {
            return;
        }
        j.done_turns.insert(turn_id.to_owned());
        j.cap_turn_sets();
    }
    if !j.status().is_active() {
        return;
    }
    if let (Some(cur), false) = (&j.turn_id, turn_id.is_empty())
        && cur != turn_id
    {
        return;
    }
    j.turn_id = None;
    if !j.turn_text.is_empty() {
        j.rec.final_message = j.turn_text.clone();
    }
    let status = turn.get("status").and_then(Value::as_str).unwrap_or("completed");
    let err = turn.get("error").filter(|e| !e.is_null()).map(|e| e.get("message").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| e.to_string()));
    match status {
        "completed" => {
            if !j.rec.follow_ups.is_empty() {
                j.pending.clear();
                j.rec.summary.needs.clear();
                j.rec.summary.status = JobStatus::Running;
                j.rec.summary.status_line = "Following up".into();
                j.starting = true;
                fx.job(j);
                fx.start_turn.push(id.to_owned());
                return;
            }
            j.rec.summary.result = Some(result::build_result(&j.rec.final_message, &j.dir()));
            let line = j.rec.summary.result.as_ref().map(|r| format!("✓ {}", truncate_chars(&r.answer, 300))).unwrap_or_default();
            let ev = j.log(line);
            fx.events.push(ev);
            finish(j, JobStatus::Done, None, fx);
        }
        "interrupted" => {
            let ev = j.log("■ stopped");
            fx.events.push(ev);
            finish(j, JobStatus::Cancelled, err, fx);
        }
        _ => {
            let e = err.or_else(|| j.last_error.clone()).unwrap_or_else(|| "The agent's turn failed.".into());
            let ev = j.log(format!("⚠ {}", truncate_chars(&e, 300)));
            fx.events.push(ev);
            finish(j, JobStatus::Failed, Some(e), fx);
        }
    }
}

/// A title from the task's first words.
pub fn title_from_task(task: &str) -> String {
    let words: Vec<&str> = task.split_whitespace().take(7).collect();
    let t = words.join(" ");
    let t = t.trim_end_matches(['.', ',', ':', ';']);
    if t.is_empty() { "Job".into() } else { truncate_chars(t, 60) }
}

/// A fresh job id (`j-20261126-140301-3fa2`).
pub fn new_job_id() -> JobId {
    format!("j-{}", new_id_suffix())
}

/// `20261126-140301-3fa2`: sortable and unique enough.
pub fn new_id_suffix() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(SEQ.fetch_add(1, Ordering::SeqCst));
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    format!("{}-{:04x}", chrono::Local::now().format("%Y%m%d-%H%M%S"), h.finish() & 0xffff)
}

/// Feed a Codex client's server requests to the job manager; everything that isn't for a job
/// goes to `fallback` (e.g. talk mode's handler). For apps that don't already own the
/// receiver loop (the probe, tests).
pub fn route_server_requests<F>(mgr: Arc<JobManager>, mut rx: mpsc::UnboundedReceiver<ServerRequest>, fallback: F) -> tokio::task::JoinHandle<()>
where
    F: Fn(ServerRequest) + Send + 'static,
{
    tokio::spawn(async move {
        while let Some(req) = rx.recv().await {
            if let Some(req) = mgr.handle_server_request(req) {
                fallback(req);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NullHost;
    impl Host for NullHost {
        fn emit(&self, _ev: JobEvent) {}
        fn dynamic_tools(&self) -> Vec<Value> {
            Vec::new()
        }
        fn call_tool(&self, _job: &JobId, _name: &str, _args: Value) -> BoxFuture<'static, Value> {
            Box::pin(async { Value::Null })
        }
        fn codex(&self) -> BoxFuture<'static, anyhow::Result<Arc<CodexClient>>> {
            Box::pin(async { anyhow::bail!("no codex in unit tests") })
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kite-agents-mgr-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// Codex that takes a moment to fail (so queue order can be observed).
    struct SlowHost;
    impl Host for SlowHost {
        fn emit(&self, _ev: JobEvent) {}
        fn dynamic_tools(&self) -> Vec<Value> {
            Vec::new()
        }
        fn call_tool(&self, _job: &JobId, _name: &str, _args: Value) -> BoxFuture<'static, Value> {
            Box::pin(async { Value::Null })
        }
        fn codex(&self) -> BoxFuture<'static, anyhow::Result<Arc<CodexClient>>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                anyhow::bail!("no codex in unit tests")
            })
        }
    }

    fn mgr(tag: &str) -> (Arc<JobManager>, PathBuf) {
        let d = tmp(tag);
        let m = JobManager::new(Arc::new(NullHost), d.join("Jobs"), d.join("state"), AgentCfg { max_running: 1, ..Default::default() });
        (m, d)
    }

    /// Put a job straight into a running state with a fake thread/turn.
    fn fake_running(m: &JobManager, id: &str, thread: &str, turn: &str) {
        let mut st = m.st.lock().unwrap();
        let st = &mut *st;
        st.queue.retain(|q| q != id);
        let j = st.jobs.get_mut(id).unwrap();
        j.rec.summary.status = JobStatus::Running;
        j.rec.thread_id = Some(thread.into());
        j.rec.started_initial = true;
        j.turn_id = Some(turn.into());
        j.starting = false;
        st.threads.insert(thread.into(), id.into());
    }

    fn note(method: &str, params: Value) -> Notification {
        Notification { method: method.into(), params }
    }

    #[tokio::test]
    async fn queue_and_failed_start() {
        let d = tmp("queue");
        let m = JobManager::new(Arc::new(SlowHost), d.join("Jobs"), d.join("state"), AgentCfg { max_running: 1, ..Default::default() });
        let a = m.spawn(JobSpec { title: "A".into(), task: "do a".into(), ..Default::default() }).await.unwrap();
        let b = m.spawn(JobSpec { title: "".into(), task: "do b please now".into(), ..Default::default() }).await.unwrap();
        // max_running = 1: B waits while A starts (and fails: no Codex here).
        assert_eq!(m.status_of(&a), Some(JobStatus::Running));
        assert_eq!(m.status_of(&b), Some(JobStatus::Queued));
        assert_eq!(m.get(&b).unwrap().summary.title, "do b please now");
        for _ in 0..200 {
            if m.status_of(&a) == Some(JobStatus::Failed) && m.status_of(&b) == Some(JobStatus::Failed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(m.status_of(&a), Some(JobStatus::Failed));
        assert!(m.get(&a).unwrap().summary.error.unwrap().contains("Couldn't start Codex"));
        assert_eq!(m.status_of(&b), Some(JobStatus::Failed));
        assert!(Path::new(&m.get(&a).unwrap().summary.folder).join(".kite/memory.md").exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn turn_lifecycle_and_result() {
        let (m, d) = mgr("life");
        let id = m.spawn(JobSpec { title: "Hello".into(), task: "write hello".into(), ..Default::default() }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await; // the start fails (no Codex)
        fake_running(&m, &id, "th1", "tu1");
        let folder = m.get(&id).unwrap().summary.folder;
        std::fs::write(Path::new(&folder).join("hello.md"), "kite").unwrap();
        m.on_notification(&note("turn/plan/updated", json!({"threadId": "th1", "turnId": "tu1", "explanation": null,
            "plan": [{"step": "Write", "status": "inProgress"}, {"step": "List", "status": "pending"}]})));
        let s = m.get(&id).unwrap().summary;
        assert_eq!(s.plan[0].status, PlanStatus::InProgress);
        m.on_notification(&note("item/started", json!({"threadId": "th1", "turnId": "tu1", "startedAtMs": 0,
            "item": {"type": "commandExecution", "id": "c1", "command": "/bin/zsh -lc 'ls -la'", "commandActions": [{"type": "listFiles", "command": "ls -la", "path": null}]}})));
        assert_eq!(m.get(&id).unwrap().summary.status_line, "Looking at the files");
        // Events for other threads are ignored.
        m.on_notification(&note("turn/completed", json!({"threadId": "other", "turn": {"id": "tu1", "status": "completed"}})));
        assert_eq!(m.status_of(&id), Some(JobStatus::Running));
        m.on_notification(&note("item/completed", json!({"threadId": "th1", "turnId": "tu1", "completedAtMs": 0,
            "item": {"type": "agentMessage", "id": "m1", "text": "Done.\nANSWER: Wrote hello.md.\nARTIFACTS:\n- hello.md\nNEXT_ACTIONS:\n- Make it a PDF"}})));
        // A stale turn's completion doesn't finish the job.
        m.on_notification(&note("turn/completed", json!({"threadId": "th1", "turn": {"id": "old", "status": "completed"}})));
        assert_eq!(m.status_of(&id), Some(JobStatus::Running));
        m.on_notification(&note("turn/completed", json!({"threadId": "th1", "turn": {"id": "tu1", "status": "completed", "error": null}})));
        let s = m.get(&id).unwrap().summary;
        assert_eq!(s.status, JobStatus::Done);
        let r = s.result.unwrap();
        assert_eq!(r.answer, "Wrote hello.md.");
        assert_eq!(r.artifacts, vec![Path::new(&folder).join("hello.md").to_string_lossy().into_owned()]);
        assert_eq!(r.next_actions, vec!["Make it a PDF"]);
        assert!(s.finished_at.is_some());
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn failed_turn_keeps_error_text() {
        let (m, d) = mgr("fail");
        let id = m.spawn(JobSpec { task: "x".into(), ..Default::default() }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake_running(&m, &id, "th2", "tu2");
        m.on_notification(&note("error", json!({"threadId": "th2", "turnId": "tu2", "willRetry": false, "error": {"message": "quota exceeded"}})));
        m.on_notification(&note("turn/completed", json!({"threadId": "th2", "turn": {"id": "tu2", "status": "failed", "error": null}})));
        let s = m.get(&id).unwrap().summary;
        assert_eq!(s.status, JobStatus::Failed);
        assert_eq!(s.error.as_deref(), Some("quota exceeded"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn approvals_become_needs_and_resolve() {
        let (m, d) = mgr("needs");
        let id = m.spawn(JobSpec { task: "x".into(), ..Default::default() }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake_running(&m, &id, "th3", "tu3");
        // Not a job thread → handed back.
        let other = ServerRequest { id: json!(7), method: "item/tool/call".into(), params: json!({"threadId": "talk", "tool": "look_and_answer"}) };
        assert!(m.handle_server_request(other).is_some());
        let no_thread = ServerRequest { id: json!(8), method: "account/chatgptAuthTokens/refresh".into(), params: json!({}) };
        assert!(m.handle_server_request(no_thread).is_some());
        // A job approval → needs_you.
        let req = ServerRequest { id: json!(9), method: approvals::M_COMMAND.into(), params: json!({"threadId": "th3", "turnId": "tu3", "itemId": "i", "command": "touch ~/Desktop/x", "kind": "command", "startedAtMs": 0, "environmentId": null}) };
        assert!(m.handle_server_request(req).is_none());
        let s = m.get(&id).unwrap().summary;
        assert_eq!(s.status, JobStatus::NeedsYou);
        assert_eq!(s.needs.len(), 1);
        assert_eq!(s.needs[0].kind, NeedKind::Command);
        // Codex resolved it itself (e.g. the turn moved on) → back to running.
        m.on_notification(&note("serverRequest/resolved", json!({"threadId": "th3", "requestId": 9})));
        let s = m.get(&id).unwrap().summary;
        assert_eq!((s.status, s.needs.len()), (JobStatus::Running, 0));
        // set_plan is answered at once and shows the plan.
        let plan = ServerRequest { id: json!(12), method: "item/tool/call".into(), params: json!({"threadId": "th3", "turnId": "tu3", "callId": "p", "namespace": null, "tool": "set_plan",
            "arguments": {"steps": [{"step": "Write", "status": "in_progress"}, {"step": "Check", "status": "pending"}]}}) };
        assert!(m.handle_server_request(plan).is_none());
        let s = m.get(&id).unwrap().summary;
        assert_eq!((s.plan.len(), s.status), (2, JobStatus::Running));
        // An ask_user question, answered.
        let ask = ServerRequest { id: json!(10), method: "item/tool/call".into(), params: json!({"threadId": "th3", "turnId": "tu3", "callId": "c", "namespace": null, "tool": "ask_user", "arguments": {"question": "PDF or DOCX?", "choices": ["PDF", "DOCX"]}}) };
        assert!(m.handle_server_request(ask).is_none());
        let req_key = m.get(&id).unwrap().summary.needs[0].request.clone();
        m.answer(&id, &req_key, Answer::Choice("PDF".into())).await;
        let s = m.get(&id).unwrap().summary;
        assert_eq!((s.status, s.needs.len()), (JobStatus::Running, 0));
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn persistence_round_trip_and_cut_off() {
        let (m, d) = mgr("persist");
        let id = m.spawn(JobSpec { title: "Keep".into(), task: "x".into(), context: Some("- likes tea".into()), ..Default::default() }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake_running(&m, &id, "th4", "tu4");
        let ask = ServerRequest { id: json!(11), method: "item/tool/call".into(), params: json!({"threadId": "th4", "turnId": "tu4", "callId": "c", "namespace": null, "tool": "ask_user", "arguments": {"question": "Which city?"}}) };
        assert!(m.handle_server_request(ask).is_none());
        {
            // Mark dirty explicitly (the fake state change above bypassed Fx).
            m.dirty.lock().unwrap().insert(id.clone());
        }
        m.flush().await;
        let file = d.join("state").join(format!("{id}.json"));
        assert!(file.exists());
        let saved: JobRecord = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved.summary.status, JobStatus::NeedsYou);
        assert_eq!(saved.spec.context.as_deref(), Some("- likes tea"));

        // A new manager (app restart) restores it as cut_off with the question kept.
        let m2 = JobManager::new(Arc::new(NullHost), d.join("Jobs"), d.join("state"), AgentCfg::default());
        m2.restore().await;
        let s = m2.get(&id).unwrap().summary;
        assert_eq!(s.status, JobStatus::CutOff);
        assert_eq!(s.needs.len(), 1);
        assert!(s.needs[0].stale);
        assert_eq!(s.needs[0].text, "Which city?");
        assert_eq!(m2.get(&id).unwrap().thread_id.as_deref(), Some("th4"));
        // Answering the stale question resumes (queued → running → fails here: no Codex) and
        // carries the answer.
        let key = s.needs[0].request.clone();
        m2.answer(&id, &key, Answer::Text("Lisbon".into())).await;
        for _ in 0..100 {
            if m2.status_of(&id) == Some(JobStatus::Failed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let rec = m2.st.lock().unwrap().jobs.get(&id).unwrap().rec.clone();
        assert_eq!(rec.summary.status, JobStatus::Failed);
        assert!(rec.resume_pending);
        assert!(rec.offline_answers[0].contains("Lisbon"));

        // Delete removes the state file but keeps the folder.
        m2.delete(&id).await;
        m2.flush().await;
        assert!(!file.exists());
        assert!(Path::new(&rec.summary.folder).exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn cancel_and_follow_up() {
        let (m, d) = mgr("cancel");
        let id = m.spawn(JobSpec { task: "x".into(), ..Default::default() }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake_running(&m, &id, "th5", "tu5");
        m.cancel(&id).await;
        assert_eq!(m.status_of(&id), Some(JobStatus::Cancelled));
        // The interrupted turn's completion is ignored.
        m.on_notification(&note("turn/completed", json!({"threadId": "th5", "turn": {"id": "tu5", "status": "interrupted"}})));
        assert_eq!(m.status_of(&id), Some(JobStatus::Cancelled));
        // A follow-up on a finished job queues a new turn (which fails here: no Codex).
        m.follow_up(&id, "and also Y".into()).await.unwrap();
        for _ in 0..100 {
            if m.status_of(&id) == Some(JobStatus::Failed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(m.status_of(&id), Some(JobStatus::Failed));
        // The follow-up was kept for the retry.
        assert_eq!(m.get(&id).unwrap().pending_follow_ups, vec!["and also Y"]);
        // Queued jobs cancel without Codex.
        let q = m.spawn(JobSpec { task: "y".into(), ..Default::default() }).await.unwrap();
        m.cancel(&q).await;
        assert_eq!(m.status_of(&q), Some(JobStatus::Cancelled));
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn follow_up_after_completed_turn_runs_next() {
        let (m, d) = mgr("next");
        let id = m.spawn(JobSpec { task: "x".into(), ..Default::default() }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake_running(&m, &id, "th6", "tu6");
        m.st.lock().unwrap().jobs.get_mut(&id).unwrap().rec.follow_ups.push("more".into());
        m.on_notification(&note("turn/completed", json!({"threadId": "th6", "turn": {"id": "tu6", "status": "completed"}})));
        // Not done: the queued follow-up starts the next turn.
        assert_ne!(m.status_of(&id), Some(JobStatus::Done));
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn routine_outcome_kept_when_the_job_fails_at_once() {
        let (m, d) = mgr("rfail");
        let r = m.routines().save(crate::routines::Routine::new("Brief", "do it", crate::routines::Schedule { kind: crate::routines::ScheduleKind::Daily, at: "09:00".into(), weekday: None })).unwrap();
        for _ in 0..20 {
            let job = m.routines().run_now(&r.id).await.unwrap();
            for _ in 0..100 {
                if m.status_of(&job) == Some(JobStatus::Failed) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let now = m.routines().get(&r.id).unwrap();
            assert_eq!(now.last_job.as_deref(), Some(job.as_str()));
            // The failure was counted (a retry is planned), even though it beat spawn().
            assert!(now.last_error.as_deref().is_some_and(|e| e.contains("Couldn't start Codex")), "{:?}", now.last_error);
            let mut list = m.routines.list.lock().unwrap();
            let x = list.iter_mut().find(|x| x.id == r.id).unwrap();
            x.last_error = None;
            x.attempt = 0;
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn old_routine_needs_are_declined() {
        let (m, d) = mgr("expire");
        let id = m.spawn(JobSpec { task: "x".into(), routine: Some("r-1".into()), ..Default::default() }).await.unwrap();
        let mine = m.spawn(JobSpec { task: "y".into(), ..Default::default() }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake_running(&m, &id, "th-e", "tu-e");
        fake_running(&m, &mine, "th-m", "tu-m");
        for (thread, rid) in [("th-e", 20), ("th-m", 21)] {
            let ask = ServerRequest { id: json!(rid), method: "item/tool/call".into(), params: json!({"threadId": thread, "turnId": "t", "callId": "c", "namespace": null, "tool": "ask_user", "arguments": {"question": "Which?"}}) };
            assert!(m.handle_server_request(ask).is_none());
        }
        assert!(m.get(&id).unwrap().summary.needs[0].shown_at > 0);
        // Fresh: nothing expires.
        assert!(m.expire_routine_needs(Duration::from_secs(3600)).await.is_empty());
        // Make both needs old: only the routine's job is declined.
        for j in [&id, &mine] {
            m.st.lock().unwrap().jobs.get_mut(j.as_str()).unwrap().rec.summary.needs[0].shown_at -= 5 * 3_600_000;
        }
        assert_eq!(m.expire_routine_needs(Duration::from_secs(3 * 3600)).await, vec![("r-1".to_string(), 3)]);
        let s = m.get(&id).unwrap();
        assert_eq!((s.summary.status, s.summary.needs.len()), (JobStatus::Running, 0));
        assert!(s.log.iter().any(|l| l.contains("no answer after 3 h")));
        assert_eq!(m.get(&mine).unwrap().summary.needs.len(), 1, "the user's own job keeps waiting");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn config_overrides_merge_with_plugins_off() {
        let d = tmp("cfgover");
        let mut cfg = AgentCfg::default();
        cfg.config_overrides.insert("apps".into(), json!({"gmail": {"enabled": false}}));
        cfg.config_overrides.insert("plugins".into(), json!({"x@y": {"enabled": false}}));
        let m = JobManager::new(Arc::new(NullHost), d.join("Jobs"), d.join("state"), cfg);
        let um = UserMcp { servers: vec![], plugins_off: vec!["computer-use@openai-bundled".into()] };
        let o = m.thread_options(&d, "m", &ToolHints::default(), &um);
        let p = o.to_params();
        assert_eq!(p["config"]["apps"]["gmail"]["enabled"], false);
        assert_eq!(p["config"]["plugins"]["x@y"]["enabled"], false);
        assert_eq!(p["config"]["plugins"]["computer-use@openai-bundled"]["enabled"], false);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn user_mcp_fails_closed_and_matches_capabilities() {
        use codex_rpc::apps::McpStatus;
        let tools = |names: &[&str]| names.iter().map(|n| (n.to_string(), json!({"name": n, "description": ""}))).collect();
        let cfg = json!({"mcp_servers": {"github": {}, "notes": {}}, "plugins": {"documents@openai-primary-runtime": {"enabled": true}, "mac-helper@acme": {"enabled": true}}});
        let status = vec![
            McpStatus { name: "codex_apps".into(), ..Default::default() },
            McpStatus { name: "github".into(), ..Default::default() },
            McpStatus { name: "late-added".into(), ..Default::default() },
            McpStatus { name: "documents".into(), plugin_id: Some("documents@openai-primary-runtime".into()), tools: tools(&["create_table", "set_cell_type", "render_page"]), ..Default::default() },
            // No telling name: caught by its tools.
            McpStatus { name: "helper".into(), plugin_id: Some("mac-helper@acme".into()), tools: tools(&["left_click", "type_text", "take_screenshot"]), ..Default::default() },
            McpStatus { name: "pw".into(), plugin_id: Some("pw@acme".into()), tools: tools(&["browserNavigate", "browserClick"]), ..Default::default() },
            McpStatus { name: "x".into(), plugin_id: Some("playwright@acme".into()), ..Default::default() },
        ];
        let u = UserMcp::from_reads(&cfg, Some(&status));
        assert_eq!(u.servers, vec!["github", "late-added", "notes"]);
        assert_eq!(u.plugins_off, vec!["mac-helper@acme", "playwright@acme", "pw@acme"]);
        // The status list couldn't be read: every configured plugin is switched off.
        let u = UserMcp::from_reads(&cfg, None);
        assert_eq!(u.servers, vec!["github", "notes"]);
        assert_eq!(u.plugins_off, vec!["documents@openai-primary-runtime", "mac-helper@acme"]);
        assert_eq!(u.plugins_table(None).unwrap()["mac-helper@acme"]["enabled"], false);
        assert!(UserMcp::default().plugins_table(None).is_none());
    }

    #[tokio::test]
    async fn needs_you_releases_its_run_slot() {
        let (m, d) = mgr("slots");
        let a = m.spawn(JobSpec { task: "a".into(), ..Default::default() }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake_running(&m, &a, "th-s", "tu-s");
        m.st.lock().unwrap().jobs.get_mut(&a).unwrap().rec.summary.status = JobStatus::NeedsYou;
        // max_running = 1, but A only waits on the user: B starts (and fails: no Codex).
        let b = m.spawn(JobSpec { task: "b".into(), ..Default::default() }).await.unwrap();
        assert_ne!(m.status_of(&b), Some(JobStatus::Queued));
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn thread_options_keep_writes_in_the_job_folder() {
        let d = tmp("tmpdirs");
        std::fs::create_dir_all(&d).unwrap();
        let m = JobManager::new(Arc::new(NullHost), d.join("Jobs"), d.join("state"), AgentCfg::default());
        let o = m.thread_options(&d, "m", &ToolHints::default(), &UserMcp::default());
        let p = o.to_params();
        let w = &p["config"]["sandbox_workspace_write"];
        assert_eq!(w["exclude_tmpdir_env_var"], true);
        assert_eq!(w["exclude_slash_tmp"], true);
        assert_eq!(w["writable_roots"], json!([d.to_string_lossy()]));
        let tmpdir = p["config"]["shell_environment_policy"]["set"]["TMPDIR"].as_str().unwrap();
        assert!(Path::new(tmpdir).starts_with(&d) && Path::new(tmpdir).is_dir());
        let _ = std::fs::remove_dir_all(d);
    }

    /// A fake `codex app-server` (Python, stdio JSON-RPC) that logs every request it gets.
    /// `turn/start` answers after 600 ms so a delete can land while the turn starts.
    const FAKE_CODEX: &str = r#"#!/usr/bin/env python3
import json, os, sys, time
log = open(os.environ["FAKE_CODEX_LOG"], "a")
fail_config = os.path.exists(os.environ["FAKE_CODEX_LOG"] + ".fail-config")
for line in sys.stdin:
    try:
        m = json.loads(line)
    except Exception:
        continue
    if "id" not in m or "method" not in m:
        continue
    meth = m["method"]
    log.write(meth + "\t" + json.dumps(m.get("params")) + "\n"); log.flush()
    res = {}
    if meth == "config/read":
        if fail_config:
            print(json.dumps({"id": m["id"], "error": {"code": -32000, "message": "config broke"}})); sys.stdout.flush(); continue
        res = {"config": {"mcp_servers": {"mine": {"command": "x"}}, "plugins": {"cu@x": {"enabled": True}, "docs@x": {"enabled": True}}}}
    elif meth == "mcpServerStatus/list":
        res = {"data": [{"name": "cu", "pluginId": "cu@x", "tools": {"left_click": {}, "type_text": {}}, "authStatus": "unknown"},
                        {"name": "docs", "pluginId": "docs@x", "tools": {"make_pdf": {}}, "authStatus": "unknown"}], "nextCursor": None}
    elif meth == "thread/start":
        res = {"thread": {"id": "th-fake"}}
    elif meth == "turn/start":
        time.sleep(0.6)
        res = {"turn": {"id": "tu-fake"}}
    print(json.dumps({"id": m["id"], "result": res})); sys.stdout.flush()
"#;

    struct FakeCodexHost {
        bin: PathBuf,
        client: Arc<tokio::sync::OnceCell<Arc<CodexClient>>>,
    }
    impl Host for FakeCodexHost {
        fn emit(&self, _ev: JobEvent) {}
        fn dynamic_tools(&self) -> Vec<Value> {
            Vec::new()
        }
        fn call_tool(&self, _job: &JobId, _name: &str, _args: Value) -> BoxFuture<'static, Value> {
            Box::pin(async { Value::Null })
        }
        fn codex(&self) -> BoxFuture<'static, anyhow::Result<Arc<CodexClient>>> {
            let bin = self.bin.clone();
            let cell = self.client.clone();
            Box::pin(async move {
                let c = cell
                    .get_or_try_init(|| async {
                        let b = codex_rpc::CodexBinary { path: bin, version: (0, 172, 0) };
                        anyhow::Ok(Arc::new(CodexClient::spawn(&b, codex_rpc::SpawnOptions::default()).await?))
                    })
                    .await?;
                Ok(c.clone())
            })
        }
    }

    /// A manager on the fake Codex, or `None` when python3 isn't available.
    fn fake_codex_mgr(tag: &str) -> Option<(Arc<JobManager>, PathBuf, PathBuf)> {
        if std::process::Command::new("python3").arg("-c").arg("pass").status().map(|s| !s.success()).unwrap_or(true) {
            eprintln!("skipped: no python3");
            return None;
        }
        let d = tmp(tag);
        std::fs::create_dir_all(&d).unwrap();
        let bin = d.join("fake-codex");
        std::fs::write(&bin, FAKE_CODEX).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let log = d.join("requests.log");
        // SAFETY: only these tests read FAKE_CODEX_LOG, each through its own manager's child
        // process started right after; the value is the same per test binary run for a tag.
        unsafe { std::env::set_var("FAKE_CODEX_LOG", &log) };
        let host = Arc::new(FakeCodexHost { bin, client: Arc::new(tokio::sync::OnceCell::new()) });
        let m = JobManager::new(host, d.join("Jobs"), d.join("state"), AgentCfg { max_running: 2, ..Default::default() });
        Some((m, d, log))
    }

    async fn wait_for(log: &Path, needle: &str, ms: u64) -> bool {
        for _ in 0..ms / 20 {
            if std::fs::read_to_string(log).unwrap_or_default().contains(needle) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    /// Fake-Codex scenarios run one after another (they share the FAKE_CODEX_LOG variable).
    #[tokio::test(flavor = "multi_thread")]
    async fn fake_codex_scenarios() {
        let Some((m, d, log)) = fake_codex_mgr("fake") else { return };
        // 1. The job thread switches off the user's servers and the screen-control plugin
        //    (matched by its tools), but not the document plugin.
        let id = m.spawn(JobSpec { task: "x".into(), ..Default::default() }).await.unwrap();
        assert!(wait_for(&log, "thread/start", 5000).await, "no thread/start");
        let text = std::fs::read_to_string(&log).unwrap();
        let start: Value = serde_json::from_str(text.lines().find(|l| l.starts_with("thread/start\t")).unwrap().split_once('\t').unwrap().1).unwrap();
        assert_eq!(start["config"]["mcp_servers"]["mine"]["enabled"], false);
        assert_eq!(start["config"]["plugins"]["cu@x"]["enabled"], false);
        assert!(start["config"]["plugins"].get("docs@x").is_none());
        // 2. Deleted while turn/start is in flight: the turn is interrupted, not left running.
        m.delete(&id).await;
        assert!(wait_for(&log, "turn/interrupt", 3000).await, "the hidden turn wasn't interrupted:\n{}", std::fs::read_to_string(&log).unwrap_or_default());
        assert!(m.get(&id).is_none());
        // 3. Config can't be read: the job doesn't start (fail closed).
        std::fs::write(log.with_extension("log.fail-config"), "").unwrap();
        let (m2, d2, _log2) = {
            // A fresh fake process reads the flag at start.
            let host = Arc::new(FakeCodexHost { bin: d.join("fake-codex"), client: Arc::new(tokio::sync::OnceCell::new()) });
            let d2 = tmp("fake2");
            (JobManager::new(host, d2.join("Jobs"), d2.join("state"), AgentCfg::default()), d2, ())
        };
        let id2 = m2.spawn(JobSpec { task: "y".into(), ..Default::default() }).await.unwrap();
        for _ in 0..200 {
            if m2.status_of(&id2) == Some(JobStatus::Failed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let s = m2.get(&id2).unwrap().summary;
        assert_eq!(s.status, JobStatus::Failed);
        assert!(s.error.unwrap().contains("couldn't read your Codex setup"));
        assert_eq!(std::fs::read_to_string(&log).unwrap().matches("thread/start").count(), 1, "no thread for the failed job");
        let _ = std::fs::remove_dir_all(d);
        let _ = std::fs::remove_dir_all(d2);
    }

    #[test]
    fn screen_control_servers() {
        assert!(is_screen_control("unified-computer-use@openai-bundled"));
        assert!(is_screen_control("cua_repl"));
        assert!(!is_screen_control("documents@openai-primary-runtime"));
        assert!(!is_screen_control("codex_apps"));
    }

    #[test]
    fn titles_and_ids() {
        assert_eq!(title_from_task("Make a one-page PDF about Lisbon trams for my trip."), "Make a one-page PDF about Lisbon trams");
        assert_eq!(title_from_task("   "), "Job");
        let a = new_id_suffix();
        assert!(store::valid_id(&format!("j-{a}")));
        assert_ne!(a, new_id_suffix());
        assert!(!store::valid_id("../x"));
    }
}
