//! Threads and streamed turns.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::sync::broadcast;

use crate::client::{CodexClient, Notification, RpcError};

/// Options for a "toolless" thread: our own system prompt, our own dynamic tools, nothing
/// from the user's Codex setup (no shell, no patching, no MCP servers) so prompts stay small
/// and turns stay fast.
#[derive(Debug, Clone)]
pub struct ThreadOptions {
    pub model: Option<String>,
    pub base_instructions: Option<String>,
    pub developer_instructions: Option<String>,
    pub dynamic_tools: Vec<Value>,
    pub cwd: PathBuf,
    pub web_search: WebSearch,
    pub ephemeral: bool,
    /// Names of the user's MCP servers to switch off for this thread (from `config/read`).
    pub disable_mcp: Vec<String>,
    /// Extra MCP servers to enable for this thread (our connectors), as Codex config tables.
    pub mcp_servers: Map<String, Value>,
    /// Sandbox mode for `thread/start` (`SandboxMode`: "read-only" | "workspace-write" |
    /// "danger-full-access"). `None` keeps the toolless default, "read-only".
    pub sandbox: Option<String>,
    /// `config.sandbox_workspace_write` table (`writable_roots`, `network_access`, …), used
    /// with `sandbox = "workspace-write"`. `None` leaves it out.
    pub sandbox_workspace_write: Option<Value>,
    /// `approvalPolicy` (`AskForApproval`: "untrusted" | "on-request" | "never" | {granular}).
    /// `None` keeps the toolless default, "never".
    pub approval_policy: Option<Value>,
    /// Feature flags merged over the toolless defaults in `config.features`
    /// (e.g. `{"shell_tool": true}`).
    pub features: Map<String, Value>,
    /// Codex apps (ChatGPT connectors) for this thread: sets `config.features.apps`.
    /// `None` leaves the user's setting alone.
    pub apps_enabled: Option<bool>,
    /// Extra top-level `config` overrides, merged last (they win over everything above).
    pub config_overrides: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSearch {
    Disabled,
    Cached,
    Live,
}

impl WebSearch {
    fn as_str(self) -> &'static str {
        match self {
            WebSearch::Disabled => "disabled",
            WebSearch::Cached => "cached",
            WebSearch::Live => "live",
        }
    }
}

impl ThreadOptions {
    pub fn toolless(cwd: PathBuf) -> Self {
        Self {
            model: None,
            base_instructions: None,
            developer_instructions: None,
            dynamic_tools: Vec::new(),
            cwd,
            web_search: WebSearch::Disabled,
            ephemeral: true,
            disable_mcp: Vec::new(),
            mcp_servers: Map::new(),
            sandbox: None,
            sandbox_workspace_write: None,
            approval_policy: None,
            features: Map::new(),
            apps_enabled: None,
            config_overrides: Map::new(),
        }
    }

    pub fn to_params(&self) -> Value {
        let mut mcp = Map::new();
        for name in &self.disable_mcp {
            mcp.insert(name.clone(), json!({"enabled": false}));
        }
        for (k, v) in &self.mcp_servers {
            mcp.insert(k.clone(), v.clone());
        }
        let mut p = json!({
            "ephemeral": self.ephemeral,
            "cwd": self.cwd.to_string_lossy(),
            "sandbox": "read-only",
            "approvalPolicy": "never",
            "dynamicTools": self.dynamic_tools,
            "config": {
                "web_search": self.web_search.as_str(),
                "mcp_servers": mcp,
                "features": {
                    "shell_tool": false,
                    "unified_exec": false,
                    "apply_patch_freeform": false,
                    "view_image": false,
                    "code_mode": false,
                    "image_generation": false, // never: photo cards use real photos from web search
                    // Codex apps (ChatGPT connectors, ~380 tools) stay off in toolless/fast threads;
                    // agent jobs opt in with `apps_enabled`.
                    "apps": false,
                },
                "agents": {"enabled": false}
            }
        });
        if let Some(m) = &self.model {
            p["model"] = json!(m);
        }
        if let Some(b) = &self.base_instructions {
            p["baseInstructions"] = json!(b);
        }
        if let Some(d) = &self.developer_instructions {
            p["developerInstructions"] = json!(d);
        }
        // Optional overrides (all absent by default, so toolless threads are unchanged).
        if let Some(s) = &self.sandbox {
            p["sandbox"] = json!(s);
        }
        if let Some(a) = &self.approval_policy {
            p["approvalPolicy"] = a.clone();
        }
        if let Some(w) = &self.sandbox_workspace_write {
            p["config"]["sandbox_workspace_write"] = w.clone();
        }
        for (k, v) in &self.features {
            p["config"]["features"][k.as_str()] = v.clone();
        }
        if let Some(on) = self.apps_enabled {
            p["config"]["features"]["apps"] = json!(on);
        }
        for (k, v) in &self.config_overrides {
            p["config"][k.as_str()] = v.clone();
        }
        // Never pair connector apps (Gmail send, Notion write…) with "never ask": without an
        // approval path every app tool would run unasked.
        if p["approvalPolicy"] == json!("never") && p["config"]["features"].is_object() {
            p["config"]["features"]["apps"] = json!(false);
        }
        p
    }
}

#[derive(Debug, Clone)]
pub struct TurnOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
}

impl Default for TurnOptions {
    fn default() -> Self {
        Self { model: None, effort: Some("low".into()), service_tier: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TurnEvent {
    /// Streamed assistant text.
    Delta { item_id: String, text: String },
    ItemStarted { item_type: String, item: Value },
    ItemCompleted { item_type: String, item: Value },
    /// A non-fatal or fatal error notification for this turn.
    Error { message: String, will_retry: bool },
    Completed { status: String, error: Option<String> },
}

/// A running turn. Events are filtered to this thread (and turn, once known).
pub struct TurnStream {
    pub thread_id: String,
    pub turn_id: String,
    pub started_at: Instant,
    rx: broadcast::Receiver<Notification>,
    done: bool,
}

impl TurnStream {
    pub async fn next(&mut self) -> Option<TurnEvent> {
        if self.done {
            return None;
        }
        loop {
            let n = match self.rx.recv().await {
                Ok(n) => n,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    self.done = true;
                    return Some(TurnEvent::Completed { status: "failed".into(), error: Some("codex exited".into()) });
                }
            };
            if n.method == "kite/server_exited" {
                self.done = true;
                return Some(TurnEvent::Completed { status: "failed".into(), error: Some("codex exited".into()) });
            }
            if n.thread_id() != Some(self.thread_id.as_str()) {
                continue;
            }
            let p = &n.params;
            let turn_matches = p
                .get("turnId")
                .and_then(Value::as_str)
                .or_else(|| p.get("turn").and_then(|t| t.get("id")).and_then(Value::as_str))
                .is_none_or(|t| t == self.turn_id);
            if !turn_matches {
                continue;
            }
            match n.method.as_str() {
                "item/agentMessage/delta" => {
                    return Some(TurnEvent::Delta {
                        item_id: str_of(p, "itemId"),
                        text: str_of(p, "delta"),
                    });
                }
                "item/started" | "item/completed" => {
                    let item = p.get("item").cloned().unwrap_or(Value::Null);
                    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
                    return Some(if n.method == "item/started" {
                        TurnEvent::ItemStarted { item_type, item }
                    } else {
                        TurnEvent::ItemCompleted { item_type, item }
                    });
                }
                "error" => {
                    let message = p
                        .get("error")
                        .and_then(|e| e.get("message").and_then(Value::as_str).map(str::to_owned).or_else(|| e.as_str().map(str::to_owned)))
                        .unwrap_or_else(|| p["error"].to_string());
                    return Some(TurnEvent::Error { message, will_retry: p.get("willRetry").and_then(Value::as_bool).unwrap_or(false) });
                }
                "turn/completed" => {
                    self.done = true;
                    let turn = p.get("turn").cloned().unwrap_or(Value::Null);
                    let status = turn.get("status").and_then(Value::as_str).unwrap_or("completed").to_owned();
                    let error = turn.get("error").filter(|e| !e.is_null()).map(|e| {
                        e.get("message").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| e.to_string())
                    });
                    return Some(TurnEvent::Completed { status, error });
                }
                _ => continue,
            }
        }
    }

    /// Collect the whole turn's assistant text (for side jobs that don't need streaming).
    pub async fn collect_text(mut self, timeout: Duration) -> anyhow::Result<String> {
        let mut out = String::new();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.next()).await {
                Err(_) => anyhow::bail!("turn timed out"),
                Ok(None) => break,
                Ok(Some(TurnEvent::Delta { text, .. })) => out.push_str(&text),
                Ok(Some(TurnEvent::Completed { status, error })) => {
                    if status == "failed" {
                        anyhow::bail!(error.unwrap_or_else(|| "turn failed".into()));
                    }
                    break;
                }
                Ok(Some(_)) => {}
            }
        }
        Ok(out)
    }
}

fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_owned()
}

impl CodexClient {
    pub async fn start_thread(&self, opts: &ThreadOptions) -> Result<String, RpcError> {
        let v = self.request("thread/start", opts.to_params()).await?;
        Ok(v.get("thread").and_then(|t| t.get("id")).and_then(Value::as_str).unwrap_or_default().to_owned())
    }

    /// Start a turn. Subscribes before sending so no early delta is missed.
    pub async fn start_turn(&self, thread_id: &str, input: Vec<Value>, opts: &TurnOptions) -> Result<TurnStream, RpcError> {
        let rx = self.subscribe();
        let mut p = json!({"threadId": thread_id, "input": input});
        if let Some(m) = &opts.model {
            p["model"] = json!(m);
        }
        if let Some(e) = &opts.effort {
            p["effort"] = json!(e);
        }
        if let Some(t) = &opts.service_tier {
            p["serviceTier"] = json!(t);
        }
        let started_at = Instant::now();
        let v = self.request("turn/start", p).await?;
        let turn_id = v.get("turn").and_then(|t| t.get("id")).and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(TurnStream { thread_id: thread_id.to_owned(), turn_id, started_at, rx, done: false })
    }

    pub async fn interrupt_turn(&self, thread_id: &str, turn_id: &str) -> Result<(), RpcError> {
        self.request("turn/interrupt", json!({"threadId": thread_id, "turnId": turn_id})).await.map(|_| ())
    }

    /// Append raw Responses-API items to a thread's history without running a turn.
    pub async fn inject_items(&self, thread_id: &str, items: Vec<Value>) -> Result<(), RpcError> {
        self.request("thread/inject_items", json!({"threadId": thread_id, "items": items})).await.map(|_| ())
    }

    pub async fn archive_or_forget(&self, thread_id: &str) {
        let _ = self.request("thread/unsubscribe", json!({"threadId": thread_id})).await;
    }

    /// Names of the user's configured MCP servers (so our threads can switch them off).
    /// Best effort (empty on error): threads that must fail closed use
    /// [`CodexClient::try_user_mcp_server_names`].
    pub async fn user_mcp_server_names(&self) -> Vec<String> {
        self.try_user_mcp_server_names().await.unwrap_or_default()
    }

    /// Like [`CodexClient::user_mcp_server_names`], but a failed `config/read` is an error.
    pub async fn try_user_mcp_server_names(&self) -> Result<Vec<String>, RpcError> {
        Ok(self.config().await?.get("mcp_servers").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default())
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolless_params_disable_everything() {
        let mut o = ThreadOptions::toolless("/tmp".into());
        o.model = Some("gpt-6-luna".into());
        o.disable_mcp = vec!["node_repl".into()];
        let p = o.to_params();
        assert_eq!(p["config"]["features"]["shell_tool"], json!(false));
        assert_eq!(p["config"]["mcp_servers"]["node_repl"]["enabled"], json!(false));
        assert_eq!(p["config"]["web_search"], json!("disabled"));
        assert_eq!(p["model"], json!("gpt-6-luna"));
        assert_eq!(p["sandbox"], json!("read-only"));
        assert_eq!(p["config"]["features"]["apps"], json!(false));
    }

    #[test]
    // Byte-for-byte: toolless threads (fast lane, talk, photos) keep this exact shape. Changed on
    // purpose in I1: `features.apps = false` so Codex apps never reach the fast lane.
    fn default_params_unchanged_by_new_fields() {
        let p = ThreadOptions::toolless("/tmp".into()).to_params();
        let expected = json!({
            "ephemeral": true,
            "cwd": "/tmp",
            "sandbox": "read-only",
            "approvalPolicy": "never",
            "dynamicTools": [],
            "config": {
                "web_search": "disabled",
                "mcp_servers": {},
                "features": {
                    "shell_tool": false, "unified_exec": false, "apply_patch_freeform": false,
                    "view_image": false, "code_mode": false, "image_generation": false,
                    "apps": false,
                },
                "agents": {"enabled": false}
            }
        });
        assert_eq!(p, expected);
        assert_eq!(p.to_string(), expected.to_string());
    }

    #[test]
    fn apps_never_run_without_an_approval_path() {
        let mut o = ThreadOptions::toolless("/tmp".into());
        o.apps_enabled = Some(true);
        assert_eq!(o.to_params()["config"]["features"]["apps"], json!(false), "apps + approvalPolicy never → apps off");
        o.approval_policy = Some(json!("on-request"));
        assert_eq!(o.to_params()["config"]["features"]["apps"], json!(true));
    }

    #[test]
    fn workspace_write_overrides() {
        let mut o = ThreadOptions::toolless("/tmp/job".into());
        o.ephemeral = false;
        o.sandbox = Some("workspace-write".into());
        o.sandbox_workspace_write = Some(json!({"writable_roots": ["/tmp/job"], "network_access": true}));
        o.approval_policy = Some(json!("on-request"));
        o.features.insert("shell_tool".into(), json!(true));
        o.apps_enabled = Some(true);
        o.config_overrides.insert("agents".into(), json!({"enabled": true}));
        let p = o.to_params();
        assert_eq!(p["sandbox"], json!("workspace-write"));
        assert_eq!(p["approvalPolicy"], json!("on-request"));
        assert_eq!(p["ephemeral"], json!(false));
        assert_eq!(p["config"]["sandbox_workspace_write"]["writable_roots"][0], json!("/tmp/job"));
        assert_eq!(p["config"]["features"]["shell_tool"], json!(true));
        assert_eq!(p["config"]["features"]["view_image"], json!(false));
        assert_eq!(p["config"]["features"]["apps"], json!(true));
        assert_eq!(p["config"]["agents"]["enabled"], json!(true));
    }
}
