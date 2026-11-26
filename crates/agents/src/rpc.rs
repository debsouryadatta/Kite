//! App-server calls the agents need that `codex-rpc` doesn't wrap (built on
//! `CodexClient::request`). Names and fields follow the codex-cli 0.172 schema (v2).

use std::path::Path;

use codex_rpc::{CodexClient, RpcError, ThreadOptions};
use serde_json::{Value, json};

/// `SandboxPolicy::workspaceWrite` for a job folder (turn-level override). Only the job
/// folder is writable: `$TMPDIR` and `/tmp` are where Kite itself keeps screenshots.
pub fn workspace_write_policy(job_dir: &Path) -> Value {
    json!({
        "type": "workspaceWrite",
        "writableRoots": [job_dir.to_string_lossy()],
        "networkAccess": true,
        "excludeTmpdirEnvVar": true,
        "excludeSlashTmp": true
    })
}

/// `UserInput::text`.
pub fn text_item(text: &str) -> Value {
    json!({"type": "text", "text": text, "text_elements": []})
}

pub struct TurnParams<'a> {
    pub thread_id: &'a str,
    pub input: Vec<Value>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub job_dir: &'a Path,
}

/// `turn/start` with the job's sandbox and approval policy. Returns the turn id.
pub async fn turn_start(c: &CodexClient, t: TurnParams<'_>) -> Result<String, RpcError> {
    let mut p = json!({
        "threadId": t.thread_id,
        "input": t.input,
        "cwd": t.job_dir.to_string_lossy(),
        "approvalPolicy": "on-request",
        "sandboxPolicy": workspace_write_policy(t.job_dir),
        "summary": "auto",
    });
    if let Some(m) = t.model {
        p["model"] = json!(m);
    }
    if let Some(e) = t.effort {
        p["effort"] = json!(e);
    }
    let v = c.request("turn/start", p).await?;
    Ok(v.get("turn").and_then(|t| t.get("id")).and_then(Value::as_str).unwrap_or_default().to_owned())
}

/// `turn/steer`: add input to the running turn. Returns the turn id.
pub async fn turn_steer(c: &CodexClient, thread_id: &str, expected_turn_id: &str, text: &str) -> Result<String, RpcError> {
    let v = c
        .request("turn/steer", json!({"threadId": thread_id, "expectedTurnId": expected_turn_id, "input": [text_item(text)]}))
        .await?;
    Ok(v.get("turnId").and_then(Value::as_str).unwrap_or(expected_turn_id).to_owned())
}

/// `thread/resume` by id, with the same settings a fresh job thread gets
/// (`ThreadResumeParams` has no `dynamicTools`/`ephemeral`; those stay as stored).
pub async fn thread_resume(c: &CodexClient, thread_id: &str, opts: &ThreadOptions) -> Result<Value, RpcError> {
    let mut p = opts.to_params();
    if let Some(m) = p.as_object_mut() {
        m.remove("ephemeral");
        m.remove("dynamicTools");
        m.insert("threadId".into(), json!(thread_id));
        m.insert("excludeTurns".into(), json!(true));
    }
    c.request("thread/resume", p).await
}

/// `thread/read` (metadata only unless `include_turns`).
pub async fn thread_read(c: &CodexClient, thread_id: &str, include_turns: bool) -> Result<Value, RpcError> {
    c.request("thread/read", json!({"threadId": thread_id, "includeTurns": include_turns})).await
}

/// `thread/archive` (tidies the user's Codex thread list when a job is deleted).
pub async fn thread_archive(c: &CodexClient, thread_id: &str) -> Result<(), RpcError> {
    c.request("thread/archive", json!({"threadId": thread_id})).await.map(|_| ())
}

/// The error message of a JSON-RPC error.
pub fn error_text(e: &RpcError) -> String {
    match e {
        RpcError::Server { message, .. } => message.clone(),
        other => other.to_string(),
    }
}
