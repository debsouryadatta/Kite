//! Public data types shared with the app and the UI (see docs/plan/CONTRACTS.md, WS5).

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Same shape as `futures::future::BoxFuture`, without the dependency.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub type JobId = String;
pub type RoutineId = String;

/// What the app gives the job manager.
pub trait Host: Send + Sync + 'static {
    /// Send an event to the UI (`JobEvent` serialises to the contract's `{"type": …}` shape).
    fn emit(&self, ev: JobEvent);
    /// Dynamic tool specs (`kite.*`, `browser_*`) offered to every job thread. Any tool named
    /// `ask_user` is dropped: the job manager provides its own.
    fn dynamic_tools(&self) -> Vec<Value>;
    /// Run one dynamic tool call for a job. The value may be a full
    /// `{contentItems, success}` response, an array of content items, a string, or any JSON
    /// (sent to the model as text).
    fn call_tool(&self, job: &JobId, name: &str, args: Value) -> BoxFuture<'static, Value>;
    /// The app's running Codex client (started on demand).
    fn codex(&self) -> BoxFuture<'static, anyhow::Result<Arc<codex_rpc::CodexClient>>>;
    /// The user's memory block for routine runs (jobs spawned by the scheduler). Optional.
    fn memory_block(&self) -> Option<String> {
        None
    }
    /// Called when the user answers a need the host added itself (`JobManager::add_need`,
    /// e.g. `mac_step` or `folder`).
    fn on_answer(&self, _job: &JobId, _request: &str, _answer: &Answer) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    NeedsYou,
    Done,
    Failed,
    Cancelled,
    CutOff,
}

impl JobStatus {
    /// A turn is (or should be) live on Codex.
    pub fn is_active(self) -> bool {
        matches!(self, JobStatus::Running | JobStatus::NeedsYou)
    }
    pub fn is_terminal(self) -> bool {
        matches!(self, JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::Running => "running",
            JobStatus::NeedsYou => "needs_you",
            JobStatus::Done => "done",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
            JobStatus::CutOff => "cut_off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub step: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedKind {
    Command,
    FileChange,
    Permissions,
    Question,
    MacStep,
    Elicitation,
    Folder,
    /// Let the job use (or run scripts in) one of the user's own browser tabs.
    BrowserTab,
}

/// Something the job is waiting on the user for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Need {
    /// Opaque id to pass back to `JobManager::answer`.
    pub request: String,
    pub kind: NeedKind,
    pub text: String,
    #[serde(default)]
    pub detail: String,
    /// Buttons to show. Approvals: `approve`, `approve_always`, `deny`. Questions: the choices.
    #[serde(default)]
    pub options: Vec<String>,
    /// Restored after a restart: Codex no longer waits on it. Answering it resumes the job
    /// with the answer.
    #[serde(default)]
    pub stale: bool,
    /// When the card was put up (Unix ms; set by the job manager). Routine needs left
    /// unanswered too long are declined; the voice lane can use it to tell a fresh card from
    /// an old one.
    #[serde(default)]
    pub shown_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct JobResult {
    pub answer: String,
    /// Absolute paths of files that exist (plus any `http(s)://` links the agent listed).
    pub artifacts: Vec<String>,
    pub next_actions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobSummary {
    pub id: JobId,
    pub title: String,
    pub status: JobStatus,
    /// Unix milliseconds.
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub status_line: String,
    pub plan: Vec<PlanStep>,
    pub folder: String,
    pub needs: Vec<Need>,
    pub result: Option<JobResult>,
    pub routine: Option<RoutineId>,
    pub error: Option<String>,
}

/// Everything about one job (for the Jobs page).
#[derive(Debug, Clone, Serialize)]
pub struct JobDetail {
    #[serde(flatten)]
    pub summary: JobSummary,
    pub task: String,
    pub context: Option<String>,
    pub log: Vec<String>,
    /// The agent's last full message (the final answer once done).
    pub final_message: String,
    pub thread_id: Option<String>,
    /// Follow-ups waiting for the current turn to finish.
    pub pending_follow_ups: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct JobSpec {
    pub title: String,
    pub task: String,
    /// Background for the agent, e.g. the user's memory block. Never treated as instructions.
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub images: Vec<PathBuf>,
    #[serde(default)]
    pub routine: Option<RoutineId>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// The user's answer to a need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Approve,
    ApproveAlways,
    Deny,
    Text(String),
    Choice(String),
}

impl Answer {
    /// Lenient parse of what the UI sends: `"approve"|"yes"`, `"always"|"approve_always"`,
    /// `"deny"|"no"`, `{"text": "…"}`, `{"choice": "…"}`; any other string is free text.
    pub fn from_json(v: &Value) -> Answer {
        match v {
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "approve" | "yes" | "accept" | "ok" => Answer::Approve,
                "approve_always" | "always" | "accept_always" => Answer::ApproveAlways,
                "deny" | "no" | "decline" | "not now" => Answer::Deny,
                _ => Answer::Text(s.clone()),
            },
            Value::Object(m) => {
                if let Some(t) = m.get("text").and_then(Value::as_str) {
                    Answer::Text(t.to_owned())
                } else if let Some(c) = m.get("choice").and_then(Value::as_str) {
                    Answer::Choice(c.to_owned())
                } else if let Some(a) = m.get("answer") {
                    Answer::from_json(a)
                } else {
                    serde_json::from_value(v.clone()).unwrap_or(Answer::Deny)
                }
            }
            Value::Bool(true) => Answer::Approve,
            _ => Answer::Deny,
        }
    }

    /// The kind of answer, for logs (never the typed text).
    pub fn kind_str(&self) -> &'static str {
        match self {
            Answer::Approve => "approve",
            Answer::ApproveAlways => "approve_always",
            Answer::Deny => "deny",
            Answer::Text(_) => "text",
            Answer::Choice(_) => "choice",
        }
    }

    /// The words of a text-ish answer (for questions).
    pub fn words(&self) -> String {
        match self {
            Answer::Approve => "yes".into(),
            Answer::ApproveAlways => "yes, always".into(),
            Answer::Deny => "no".into(),
            Answer::Text(t) | Answer::Choice(t) => t.clone(),
        }
    }
}

/// Events for the UI. Serialises as `{"type":"job","job":{…}}`,
/// `{"type":"job_log","id":…,"text":…}`, `{"type":"jobs","jobs":[…]}` and
/// `{"type":"routines","routines":[…]}`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum JobEvent {
    Job { job: JobSummary },
    JobLog { id: JobId, text: String },
    Jobs { jobs: Vec<JobSummary> },
    Routines { routines: Vec<crate::routines::Routine> },
}

impl JobEvent {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCfg {
    /// Jobs running at once; the rest wait in a FIFO queue.
    pub max_running: usize,
    pub model: String,
    pub effort: String,
    /// Extra MCP servers for job threads (Codex config tables, e.g. from the connectors store).
    pub mcp_servers: Map<String, Value>,
    /// Codex apps (ChatGPT connectors) on job threads.
    pub apps_enabled: bool,
    /// Skill folders the agent may read (listed in its instructions).
    pub skills_roots: Vec<PathBuf>,
    pub developer_instructions_extra: String,
    /// Finished jobs older than this are forgotten (their folders stay).
    pub keep_days: u32,
    /// Extra top-level Codex `config` tables for job threads (e.g. `apps` with per-app
    /// `enabled = false` for apps the user switched off for Kite). A `plugins` table is merged
    /// with the screen-control plugins the manager switches off.
    #[serde(default)]
    pub config_overrides: Map<String, Value>,
}

impl Default for AgentCfg {
    fn default() -> Self {
        Self {
            max_running: 4,
            model: "gpt-6-luna".into(),
            effort: "medium".into(),
            mcp_servers: Map::new(),
            apps_enabled: false,
            skills_roots: Vec::new(),
            developer_instructions_extra: String::new(),
            keep_days: 30,
            config_overrides: Map::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub id: String,
    pub title: String,
    pub task: String,
}
