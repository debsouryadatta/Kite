//! Server requests that need the user (approvals, questions, elicitations) and the response
//! shapes for each answer. Shapes follow the codex-cli 0.172 app-server schema (v2):
//! `CommandExecutionRequestApprovalResponse`, `FileChangeRequestApprovalResponse`,
//! `PermissionsRequestApprovalResponse`, `ToolRequestUserInputResponse`,
//! `McpServerElicitationRequestResponse`, `DynamicToolCallResponse`, and the legacy
//! `ExecCommandApprovalResponse` / `ApplyPatchApprovalResponse` (`ReviewDecision`).

use serde_json::{Map, Value, json};

use crate::result::truncate_chars;
use crate::types::{Answer, Need, NeedKind};

pub const M_COMMAND: &str = "item/commandExecution/requestApproval";
pub const M_FILE_CHANGE: &str = "item/fileChange/requestApproval";
pub const M_PERMISSIONS: &str = "item/permissions/requestApproval";
pub const M_USER_INPUT: &str = "item/tool/requestUserInput";
pub const M_ELICITATION: &str = "mcpServer/elicitation/request";
pub const M_TOOL_CALL: &str = "item/tool/call";
pub const M_LEGACY_EXEC: &str = "execCommandApproval";
pub const M_LEGACY_PATCH: &str = "applyPatchApproval";

/// Our own blocking question tool.
pub const ASK_USER: &str = "ask_user";

const APPROVAL_OPTIONS: [&str; 3] = ["approve", "approve_always", "deny"];
/// The options of an elicitation that is really a yes/no (Codex's MCP tool-call approval).
const ELICIT_APPROVAL: [&str; 2] = ["approve", "deny"];

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty())
}

fn opts(list: &[&str]) -> Vec<String> {
    list.iter().map(|x| (*x).to_owned()).collect()
}

/// The thread a server request belongs to (`threadId`, or `conversationId` for the legacy
/// approval requests).
pub fn request_thread_id(params: &Value) -> Option<&str> {
    s(params, "threadId").or_else(|| s(params, "conversationId"))
}

/// The `ask_user` dynamic tool spec.
pub fn ask_user_spec() -> Value {
    json!({
        "type": "function",
        "name": ASK_USER,
        "description": "Ask the user one question and wait for their answer. Use it for decisions only the user can make, and always before anything destructive, sending, posting, purchasing, booking or deleting. Offer 2-4 short choices when you can. Returns the user's answer as text.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "question": {"type": "string", "description": "One short, clear question."},
                "choices": {"type": "array", "items": {"type": "string"}, "description": "2-4 short answer options (optional)."},
                "detail": {"type": "string", "description": "Optional context shown under the question (what exactly will happen)."}
            },
            "required": ["question"],
            "additionalProperties": false
        }
    })
}

/// True when a dynamic tool call is our built-in tool `name` (flat, or in the `kite` namespace).
pub fn is_builtin(params: &Value, name: &str) -> bool {
    let ns = params.get("namespace").and_then(Value::as_str);
    s(params, "tool") == Some(name) && matches!(ns, None | Some("") | Some("kite"))
}

/// True when a dynamic tool call is our `ask_user`.
pub fn is_ask_user(params: &Value) -> bool {
    is_builtin(params, ASK_USER)
}

/// Our plan tool (Codex 0.172 jobs have no built-in plan tool, so Kite brings its own; Codex's
/// `turn/plan/updated` is still read when a version sends it).
pub const SET_PLAN: &str = "set_plan";

pub fn set_plan_spec() -> Value {
    json!({
        "type": "function",
        "name": SET_PLAN,
        "description": "Show the user your plan for this job (3-6 short steps) and keep it current. Send the whole list every time; exactly one step should be in_progress while you work, and all completed at the end.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "step": {"type": "string"},
                            "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                        },
                        "required": ["step", "status"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["steps"],
            "additionalProperties": false
        }
    })
}

/// Plan steps from `set_plan` arguments (`steps`) or a `turn/plan/updated` payload (`plan`).
pub fn parse_plan(v: &Value) -> Vec<crate::types::PlanStep> {
    use crate::types::{PlanStatus, PlanStep};
    let list = v.get("steps").or_else(|| v.get("plan")).and_then(Value::as_array).cloned().unwrap_or_default();
    list.iter()
        .filter_map(|x| {
            let step = s(x, "step").or_else(|| s(x, "title")).or_else(|| x.as_str())?.trim().to_owned();
            let status = match x.get("status").and_then(Value::as_str).unwrap_or("pending") {
                "completed" | "done" => PlanStatus::Completed,
                "inProgress" | "in_progress" | "active" => PlanStatus::InProgress,
                _ => PlanStatus::Pending,
            };
            Some(PlanStep { step: truncate_chars(&step, 120), status })
        })
        .take(12)
        .collect()
}

/// Drop any host-provided `ask_user`/`set_plan` (flat or inside a namespace) and add ours.
pub fn merge_tools(host: Vec<Value>) -> Vec<Value> {
    let ours = |t: &Value| matches!(t.get("name").and_then(Value::as_str), Some(ASK_USER) | Some(SET_PLAN));
    let mut out = Vec::with_capacity(host.len() + 2);
    for mut t in host {
        if ours(&t) && t.get("type").and_then(Value::as_str) != Some("namespace") {
            continue;
        }
        if let Some(tools) = t.get_mut("tools").and_then(Value::as_array_mut) {
            tools.retain(|x| !ours(x));
        }
        out.push(t);
    }
    out.push(ask_user_spec());
    out.push(set_plan_spec());
    out
}

/// Turn a server request into a "needs you" card. `item_hint` is what we know about the
/// item (e.g. the files a pending file change touches). `None` for requests we don't show.
pub fn need_for(method: &str, params: &Value, request: &str, item_hint: Option<&str>) -> Option<Need> {
    let need = |kind, text: String, detail: String, options: Vec<String>| Need {
        request: request.to_owned(),
        kind,
        text: truncate_chars(&text, 300),
        detail: truncate_chars(&detail, 1200),
        options,
        stale: false,
        shown_at: 0,
    };
    match method {
        M_COMMAND => {
            // The card's headline is the agent's reason ("Allow Kite to create x on your
            // Desktop?"); the detail is the exact command, shown as code.
            let cmd = s(params, "command");
            let reason = s(params, "reason").map(|r| r.lines().next().unwrap_or(r).trim().to_owned()).filter(|r| !r.is_empty());
            let text = match (cmd.map(crate::status::short_command), s(params, "kind"), reason) {
                (_, Some("writeStdin"), _) => "Send input to a running command".to_owned(),
                (_, _, Some(r)) => r,
                (Some(c), _, None) => format!("Run a command: {c}"),
                (None, _, None) => "Run a command outside the job folder".to_owned(),
            };
            let mut detail = cmd.map(crate::status::full_command).unwrap_or_default();
            if let Some(host) = params.get("networkApprovalContext").and_then(|n| s(n, "host")) {
                detail.push_str(&format!("\n# network: {host}"));
            }
            Some(need(NeedKind::Command, text, detail, opts(&APPROVAL_OPTIONS)))
        }
        M_LEGACY_EXEC => {
            let cmd = params
                .get("command")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            let detail = [s(params, "reason").unwrap_or(""), s(params, "cwd").unwrap_or("")].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
            Some(need(NeedKind::Command, format!("Run a command: {}", crate::status::short_command(&cmd)), detail, opts(&APPROVAL_OPTIONS)))
        }
        M_FILE_CHANGE | M_LEGACY_PATCH => {
            let mut text = match item_hint {
                Some(h) => format!("Change files: {h}"),
                None => "Change files outside the job folder".to_owned(),
            };
            if method == M_LEGACY_PATCH
                && let Some(files) = params.get("fileChanges").and_then(Value::as_object)
            {
                let names: Vec<&str> = files.keys().map(String::as_str).take(4).collect();
                if !names.is_empty() {
                    text = format!("Change files: {}", names.join(", "));
                }
            }
            let mut detail = Vec::new();
            if let Some(r) = s(params, "reason") {
                detail.push(r.to_owned());
            }
            let mut options = opts(&APPROVAL_OPTIONS);
            if let Some(g) = grant_root(params) {
                // A whole folder tree: say so in the headline, and only ever allow this one
                // change (never "always", which would open the tree for the rest of the job).
                text = format!("Allow writing anywhere in {}? ({})", tilde(g), text);
                detail.push(format!("This approves only this change. Kite never grants a whole folder ({}) for the rest of the job.", tilde(g)));
                options = opts(&["approve", "deny"]);
            }
            Some(need(NeedKind::FileChange, text, detail.join(" · "), options))
        }
        M_PERMISSIONS => {
            let perms = params.get("permissions").cloned().unwrap_or(Value::Null);
            let mut parts = Vec::new();
            if let Some(fs) = perms.get("fileSystem").filter(|v| !v.is_null()) {
                for (k, label) in [("write", "write"), ("read", "read")] {
                    if let Some(list) = fs.get(k).and_then(Value::as_array) {
                        let paths: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
                        if !paths.is_empty() {
                            parts.push(format!("{label} {}", paths.join(", ")));
                        }
                    }
                }
                if parts.is_empty() {
                    parts.push("more file access".to_owned());
                }
            }
            if perms.get("network").and_then(|n| n.get("enabled")).and_then(Value::as_bool) == Some(true) {
                parts.push("network access".to_owned());
            }
            let text = if parts.is_empty() { "Extra permissions".to_owned() } else { format!("Allow {}", parts.join("; ")) };
            let mut detail = s(params, "reason").unwrap_or("").to_owned();
            let options = if session_grant_ok(params) {
                opts(&APPROVAL_OPTIONS)
            } else {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str("Only for this step: Kite never grants a whole folder tree for the rest of the job.");
                opts(&["approve", "deny"])
            };
            Some(need(NeedKind::Permissions, text, detail, options))
        }
        M_USER_INPUT => {
            let qs = params.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
            let first = qs.first().cloned().unwrap_or(Value::Null);
            let text = qs
                .iter()
                .filter_map(|q| s(q, "question"))
                .collect::<Vec<_>>()
                .join(" ");
            let options = first
                .get("options")
                .and_then(Value::as_array)
                .map(|o| o.iter().filter_map(|x| s(x, "label").map(str::to_owned)).collect())
                .unwrap_or_default();
            let detail = s(&first, "header").unwrap_or("").to_owned();
            Some(need(NeedKind::Question, if text.is_empty() { "The agent has a question".into() } else { text }, detail, options))
        }
        M_ELICITATION => {
            let message = s(params, "message").unwrap_or("A connected app needs your input").to_owned();
            let server = s(params, "serverName").unwrap_or("an app");
            let mode = s(params, "mode").unwrap_or("form");
            // Without a single enum field the card is an approval: the options are exactly
            // `approve` / `deny` (the UIs show them as Approve / Deny buttons).
            let (detail, options) = if mode == "url" {
                (format!("{server} · {}", s(params, "url").unwrap_or("")), opts(&ELICIT_APPROVAL))
            } else {
                let enum_opts = single_enum_field(params).map(|(_, o)| o).unwrap_or_default();
                (server.to_owned(), if enum_opts.is_empty() { opts(&ELICIT_APPROVAL) } else { enum_opts })
            };
            Some(need(NeedKind::Elicitation, message, detail, options))
        }
        M_TOOL_CALL if is_ask_user(params) => {
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let q = s(&args, "question").unwrap_or("The agent has a question").to_owned();
            let choices = args
                .get("choices")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).take(6).collect())
                .unwrap_or_default();
            Some(need(NeedKind::Question, q, s(&args, "detail").unwrap_or("").to_owned(), choices))
        }
        _ => None,
    }
}

/// For a form elicitation whose schema has one property: its name and enum options.
fn single_enum_field(params: &Value) -> Option<(String, Vec<String>)> {
    let props = params.get("requestedSchema")?.get("properties")?.as_object()?;
    if props.len() != 1 {
        return None;
    }
    let (name, schema) = props.iter().next()?;
    let mut options = Vec::new();
    if let Some(e) = schema.get("enum").and_then(Value::as_array) {
        options.extend(e.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    for k in ["oneOf", "anyOf"] {
        if let Some(e) = schema.get(k).and_then(Value::as_array) {
            options.extend(e.iter().filter_map(|x| x.get("const").and_then(Value::as_str)).map(str::to_owned));
        }
    }
    Some((name.clone(), options))
}

/// Words that make a free-text answer a no, wherever they appear ("no, don't", "not always").
fn says_no(l: &str) -> bool {
    const NO: &[&str] = &["no", "not", "don't", "dont", "do not", "deny", "denied", "decline", "never", "stop", "cancel", "nope", "nah", "refuse", "reject", "n"];
    let words: Vec<&str> = l.split(|c: char| !(c.is_alphanumeric() || c == '\'')).filter(|w| !w.is_empty()).collect();
    NO.iter().any(|n| if n.contains(' ') { l.contains(n) } else { words.contains(n) })
}

/// The whole answer is a no ("No.", "deny", "no thanks"): declines even a form with fields.
fn is_plain_no(t: &str) -> bool {
    let l: String = t.trim().to_ascii_lowercase().replace('\u{2019}', "'").chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '\'').collect();
    ["no", "nope", "nah", "deny", "decline", "cancel", "no thanks", "no thank you", "don't", "dont", "do not", "never", "stop", "refuse", "reject"].contains(&l.trim())
}

/// Free text read as an approval: a no-word anywhere → deny; "always" / "yes always" (whole
/// words, at the start) → approve always; a yes-word at the start → approve; else deny.
fn approval_of(a: &Answer) -> Answer {
    match a {
        Answer::Text(t) | Answer::Choice(t) => {
            let l = t.trim().to_ascii_lowercase().replace('\u{2019}', "'");
            let starts = |w: &str| l == w || l.strip_prefix(w).is_some_and(|r| r.starts_with([' ', ',', '.', '!']));
            if l.is_empty() || says_no(&l) {
                Answer::Deny
            } else if ["approve_always", "approve always", "always", "yes always", "yes, always", "allow always", "always allow"].iter().any(|w| starts(w)) {
                Answer::ApproveAlways
            } else if ["approve", "yes", "ok", "okay", "sure", "go ahead", "allow", "accept", "y"].iter().any(|w| starts(w)) {
                Answer::Approve
            } else {
                Answer::Deny
            }
        }
        other => other.clone(),
    }
}

/// `~/x` for paths under the home folder (shorter card text).
fn tilde(p: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && (p == h || p.starts_with(&format!("{h}/"))) => format!("~{}", &p[h.len()..]),
        _ => p.to_owned(),
    }
}

fn grant_root(params: &Value) -> Option<&str> {
    s(params, "grantRoot")
}

/// A folder too broad to open for the rest of a job: `/`, the home folder or any of its
/// ancestors, a direct child of home (`~/Documents`, `~/Desktop`…), system folders, or any
/// path with fewer than three parts. Relative paths count as broad (we can't tell).
pub fn is_broad_path(p: &str) -> bool {
    let home = std::env::var("HOME").unwrap_or_default();
    let p = p.trim();
    let expanded = if p == "~" { home.clone() } else if let Some(r) = p.strip_prefix("~/") { format!("{home}/{r}") } else { p.to_owned() };
    let path = std::path::Path::new(&expanded);
    if !path.is_absolute() {
        return true;
    }
    let mut clean = std::path::PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::ParentDir => {
                clean.pop();
            }
            std::path::Component::CurDir => {}
            c => clean.push(c.as_os_str()),
        }
    }
    let parts = clean.components().count(); // "/" counts as one
    if parts <= 3 {
        return true; // "/", "/Users", "/Users/me", "/opt/x", "/private/tmp"…
    }
    if !home.is_empty() {
        let h = std::path::Path::new(&home);
        if h.starts_with(&clean) || clean.parent() == Some(h) {
            return true;
        }
    }
    false
}

/// True when `p` is inside the request's working folder (the job folder).
fn inside_cwd(params: &Value, p: &str) -> bool {
    let Some(cwd) = s(params, "cwd") else { return false };
    let (cwd, p) = (std::path::Path::new(cwd), std::path::Path::new(p));
    p.is_absolute() && !p.components().any(|c| matches!(c, std::path::Component::ParentDir)) && p.starts_with(cwd)
}

/// May a permissions request be granted for the whole session? Only when every requested
/// file path is inside the job folder or is a narrow (not [`is_broad_path`]) path.
fn session_grant_ok(params: &Value) -> bool {
    let Some(fs) = params.get("permissions").and_then(|p| p.get("fileSystem")).filter(|v| !v.is_null()) else { return true };
    let mut any = false;
    for k in ["write", "read"] {
        for p in fs.get(k).and_then(Value::as_array).into_iter().flatten() {
            let Some(p) = p.as_str() else { return false };
            any = true;
            if !inside_cwd(params, p) && is_broad_path(p) {
                return false;
            }
        }
    }
    // "More file access" with no paths named: unknown scope, never for the session.
    any || fs.as_object().is_some_and(|o| o.values().all(Value::is_null))
}

/// The JSON result to send back for a server request, given the user's answer.
pub fn response_for(method: &str, params: &Value, answer: &Answer) -> Value {
    match method {
        M_COMMAND => {
            let d = match approval_of(answer) {
                Answer::Approve => "accept",
                Answer::ApproveAlways => "acceptForSession",
                _ => "decline",
            };
            json!({"decision": d})
        }
        M_FILE_CHANGE => {
            // With a grantRoot, "always" would open the whole tree: only ever this change.
            let d = match approval_of(answer) {
                Answer::Approve => "accept",
                Answer::ApproveAlways if grant_root(params).is_some() => "accept",
                Answer::ApproveAlways => "acceptForSession",
                _ => "decline",
            };
            json!({"decision": d})
        }
        M_LEGACY_EXEC | M_LEGACY_PATCH => match approval_of(answer) {
            Answer::Approve => json!({"decision": "approved"}),
            Answer::ApproveAlways if method == M_LEGACY_PATCH && grant_root(params).is_some() => json!({"decision": "approved"}),
            Answer::ApproveAlways => json!({"decision": "approved_for_session"}),
            _ => json!({"decision": {"denied": {"rejection": "The user said no."}}}),
        },
        M_PERMISSIONS => {
            let requested = params.get("permissions").cloned().unwrap_or(Value::Null);
            match approval_of(answer) {
                a @ (Answer::Approve | Answer::ApproveAlways) => {
                    let mut granted = Map::new();
                    for k in ["network", "fileSystem"] {
                        if let Some(v) = requested.get(k).filter(|v| !v.is_null()) {
                            granted.insert(k.to_owned(), v.clone());
                        }
                    }
                    // Broad folder trees are only ever granted for this turn.
                    let scope = if a == Answer::ApproveAlways && session_grant_ok(params) { "session" } else { "turn" };
                    json!({"permissions": granted, "scope": scope})
                }
                _ => json!({"permissions": {}, "scope": "turn"}),
            }
        }
        M_USER_INPUT => {
            let qs = params.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut answers = Map::new();
            // A JSON object of {questionId: answer} answers several questions at once.
            let per_id: Option<Map<String, Value>> = match answer {
                Answer::Text(t) => serde_json::from_str::<Value>(t).ok().and_then(|v| v.as_object().cloned()),
                _ => None,
            };
            for (i, q) in qs.iter().enumerate() {
                let Some(id) = s(q, "id") else { continue };
                let words: Vec<String> = if let Some(m) = &per_id {
                    match m.get(id) {
                        Some(Value::String(x)) => vec![x.clone()],
                        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                        _ => Vec::new(),
                    }
                } else if i == 0 {
                    match answer {
                        Answer::Deny => Vec::new(),
                        Answer::Approve | Answer::ApproveAlways => {
                            // "Yes" picks the first option when the question has options.
                            let first = q.get("options").and_then(Value::as_array).and_then(|o| o.first()).and_then(|o| s(o, "label"));
                            vec![first.unwrap_or("yes").to_owned()]
                        }
                        a => vec![a.words()],
                    }
                } else {
                    Vec::new()
                };
                answers.insert(id.to_owned(), json!({"answers": words}));
            }
            json!({"answers": answers})
        }
        M_ELICITATION => {
            let mode = s(params, "mode").unwrap_or("form");
            match answer {
                Answer::Deny => json!({"action": "decline", "content": null, "_meta": null}),
                Answer::Approve | Answer::ApproveAlways if mode == "url" => json!({"action": "accept", "content": null, "_meta": null}),
                Answer::Text(_) | Answer::Choice(_) if mode == "url" => match approval_of(answer) {
                    Answer::Approve | Answer::ApproveAlways => json!({"action": "accept", "content": null, "_meta": null}),
                    _ => json!({"action": "decline", "content": null, "_meta": null}),
                },
                Answer::Approve | Answer::ApproveAlways => json!({"action": "accept", "content": {}, "_meta": null}),
                // The approve/deny fallback card (no single enum field): a choice or a typed
                // answer is a yes/no, never an accept with whatever was typed. With no fields
                // at all, any text is a yes/no too; with fields, a plain "no" still declines.
                Answer::Text(t) | Answer::Choice(t)
                    if (matches!(answer, Answer::Choice(_)) && is_approval_card(params))
                        || schema_field_count(params) == 0
                        || is_plain_no(t) =>
                {
                    match approval_of(answer) {
                        Answer::Approve | Answer::ApproveAlways => json!({"action": "accept", "content": {}, "_meta": null}),
                        _ => json!({"action": "decline", "content": null, "_meta": null}),
                    }
                }
                Answer::Text(t) | Answer::Choice(t) => {
                    let content = match serde_json::from_str::<Value>(t) {
                        Ok(v @ Value::Object(_)) => v,
                        _ => match single_field_name(params) {
                            Some(name) => json!({ name: t }),
                            None => json!({}),
                        },
                    };
                    json!({"action": "accept", "content": content, "_meta": null})
                }
            }
        }
        M_TOOL_CALL => {
            let text = match answer {
                Answer::Approve => "The user said yes.".to_owned(),
                Answer::ApproveAlways => "The user said yes, and you don't need to ask again for the same kind of step in this job.".to_owned(),
                Answer::Deny => "The user said no. Don't do it; carry on without it, or stop and explain if the task can't be done without it.".to_owned(),
                Answer::Text(t) | Answer::Choice(t) => format!("The user answered: {t}"),
            };
            tool_response(vec![json!({"type": "inputText", "text": text})], true)
        }
        _ => Value::Null,
    }
}

/// A form elicitation shown with the approve/deny fallback (no single enum field).
fn is_approval_card(params: &Value) -> bool {
    single_enum_field(params).is_none_or(|(_, o)| o.is_empty())
}

fn schema_field_count(params: &Value) -> usize {
    params.get("requestedSchema").and_then(|s| s.get("properties")).and_then(Value::as_object).map_or(0, |p| p.len())
}

fn single_field_name(params: &Value) -> Option<String> {
    let props = params.get("requestedSchema")?.get("properties")?.as_object()?;
    if props.len() == 1 { props.keys().next().cloned() } else { None }
}

/// The "say no" response used when a job is cancelled while Codex waits on us.
pub fn cancel_response(method: &str, params: &Value) -> Value {
    match method {
        M_COMMAND | M_FILE_CHANGE => json!({"decision": "cancel"}),
        M_LEGACY_EXEC | M_LEGACY_PATCH => json!({"decision": "abort"}),
        M_ELICITATION => json!({"action": "cancel", "content": null, "_meta": null}),
        M_TOOL_CALL => tool_response(vec![json!({"type": "inputText", "text": "The job was cancelled by the user. Stop now."})], false),
        _ => response_for(method, params, &Answer::Deny),
    }
}

/// `DynamicToolCallResponse`.
pub fn tool_response(content_items: Vec<Value>, success: bool) -> Value {
    json!({"contentItems": content_items, "success": success})
}

/// Normalise what `Host::call_tool` returned into a `DynamicToolCallResponse`.
pub fn normalize_tool_output(v: Value) -> Value {
    match v {
        Value::Object(ref m) if m.contains_key("contentItems") => {
            let items = m.get("contentItems").and_then(Value::as_array).cloned().unwrap_or_default();
            let success = m.get("success").and_then(Value::as_bool).unwrap_or(true);
            tool_response(items, success)
        }
        Value::Array(items) if items.iter().all(|i| i.get("type").and_then(Value::as_str).is_some()) => tool_response(items, true),
        Value::String(t) => tool_response(vec![json!({"type": "inputText", "text": t})], true),
        Value::Null => tool_response(vec![json!({"type": "inputText", "text": "(no output)"})], true),
        other => {
            let ok = !other.get("error").is_some_and(|e| !e.is_null()) && other.get("ok").and_then(Value::as_bool) != Some(false);
            tool_response(vec![json!({"type": "inputText", "text": other.to_string()})], ok)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_approval_shapes() {
        let p = json!({"kind": "command", "threadId": "t", "turnId": "u", "itemId": "i", "startedAtMs": 1, "environmentId": null,
                       "command": "/bin/zsh -lc 'touch ~/Desktop/x'", "cwd": "/tmp/job", "reason": "write outside the folder"});
        let n = need_for(M_COMMAND, &p, "req-1", None).unwrap();
        assert_eq!(n.kind, NeedKind::Command);
        assert_eq!(n.text, "write outside the folder");
        assert_eq!(n.detail, "touch ~/Desktop/x");
        let p2 = json!({"threadId": "t", "command": "/bin/zsh -lc 'ls'"});
        assert_eq!(need_for(M_COMMAND, &p2, "req-2", None).unwrap().text, "Run a command: ls");
        assert_eq!(n.options, vec!["approve", "approve_always", "deny"]);
        // CommandExecutionApprovalDecision: "accept" | "acceptForSession" | "decline" | "cancel"
        assert_eq!(response_for(M_COMMAND, &p, &Answer::Approve), json!({"decision": "accept"}));
        assert_eq!(response_for(M_COMMAND, &p, &Answer::ApproveAlways), json!({"decision": "acceptForSession"}));
        assert_eq!(response_for(M_COMMAND, &p, &Answer::Deny), json!({"decision": "decline"}));
        assert_eq!(response_for(M_COMMAND, &p, &Answer::Text("yes please".into())), json!({"decision": "accept"}));
        assert_eq!(response_for(M_COMMAND, &p, &Answer::Text("nope".into())), json!({"decision": "decline"}));
        assert_eq!(cancel_response(M_COMMAND, &p), json!({"decision": "cancel"}));
    }

    #[test]
    fn file_change_shapes() {
        let p = json!({"threadId": "t", "turnId": "u", "itemId": "i", "startedAtMs": 1, "reason": null});
        let n = need_for(M_FILE_CHANGE, &p, "req-2", Some("kite-test.txt")).unwrap();
        assert_eq!(n.text, "Change files: kite-test.txt");
        assert_eq!(n.options, vec!["approve", "approve_always", "deny"]);
        assert_eq!(response_for(M_FILE_CHANGE, &p, &Answer::ApproveAlways), json!({"decision": "acceptForSession"}));
        assert_eq!(response_for(M_FILE_CHANGE, &p, &Answer::Deny), json!({"decision": "decline"}));
    }

    #[test]
    fn grant_root_is_never_for_the_session() {
        // A grantRoot asks for a whole tree: the headline says so, there is no "always", and
        // even an "always" answer only approves this one change.
        let p = json!({"threadId": "t", "turnId": "u", "itemId": "i", "startedAtMs": 1, "reason": null, "grantRoot": "/Users/me/Desktop"});
        let n = need_for(M_FILE_CHANGE, &p, "req-2", Some("kite-test.txt")).unwrap();
        assert!(n.text.starts_with("Allow writing anywhere in"), "{}", n.text);
        assert!(n.text.contains("Desktop") && n.text.contains("kite-test.txt"));
        assert_eq!(n.options, vec!["approve", "deny"]);
        assert_eq!(response_for(M_FILE_CHANGE, &p, &Answer::ApproveAlways), json!({"decision": "accept"}));
        assert_eq!(response_for(M_FILE_CHANGE, &p, &Answer::Text("always".into())), json!({"decision": "accept"}));
        assert_eq!(response_for(M_FILE_CHANGE, &p, &Answer::Approve), json!({"decision": "accept"}));
        let legacy = json!({"conversationId": "t", "callId": "c", "fileChanges": {"/Users/me/x.txt": {}}, "reason": null, "grantRoot": "/Users/me"});
        assert_eq!(response_for(M_LEGACY_PATCH, &legacy, &Answer::ApproveAlways), json!({"decision": "approved"}));
    }

    #[test]
    fn broad_permissions_are_turn_only() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/me".into());
        for broad in ["/", "~", "/Users", &home, &format!("{home}/Documents"), "~/Desktop", "/private/tmp", "relative/x", &format!("{home}/Documents/../Desktop")] {
            assert!(is_broad_path(broad), "{broad} should be broad");
        }
        for narrow in [format!("{home}/Documents/Taxes/2026.pdf"), format!("{home}/Desktop/kite-test.txt"), "~/Desktop/notes/a.md".to_string()] {
            assert!(!is_broad_path(&narrow), "{narrow} should be narrow");
        }
        let wide = json!({"threadId": "t", "cwd": "/tmp/job", "reason": "needs Documents",
                          "permissions": {"network": null, "fileSystem": {"read": null, "write": [format!("{home}/Documents")]}}});
        let n = need_for(M_PERMISSIONS, &wide, "r", None).unwrap();
        assert_eq!(n.options, vec!["approve", "deny"], "no always for a whole folder");
        assert!(n.detail.contains("Only for this step"));
        assert_eq!(response_for(M_PERMISSIONS, &wide, &Answer::ApproveAlways)["scope"], json!("turn"));
        let exact = json!({"threadId": "t", "cwd": "/tmp/job", "reason": "",
                           "permissions": {"network": null, "fileSystem": {"read": null, "write": [format!("{home}/Desktop/kite-test.txt")]}}});
        assert_eq!(need_for(M_PERMISSIONS, &exact, "r", None).unwrap().options.len(), 3);
        assert_eq!(response_for(M_PERMISSIONS, &exact, &Answer::ApproveAlways)["scope"], json!("session"));
        let net = json!({"threadId": "t", "permissions": {"network": {"enabled": true}, "fileSystem": null}});
        assert_eq!(response_for(M_PERMISSIONS, &net, &Answer::ApproveAlways)["scope"], json!("session"));
    }

    #[test]
    fn free_text_always_needs_a_clear_yes() {
        let p = json!({"threadId": "t", "command": "ls"});
        let d = |t: &str| response_for(M_COMMAND, &p, &Answer::Text(t.into()))["decision"].as_str().unwrap().to_owned();
        assert_eq!(d("no, don't always do this"), "decline");
        assert_eq!(d("not always"), "decline");
        assert_eq!(d("never"), "decline");
        assert_eq!(d("yes but not always"), "decline");
        assert_eq!(d("Always"), "acceptForSession");
        assert_eq!(d("yes, always"), "acceptForSession");
        assert_eq!(d("yes always please"), "acceptForSession");
        assert_eq!(d("yes"), "accept");
        assert_eq!(d("ok go ahead"), "accept");
        assert_eq!(d("always-on display?"), "decline");
        assert_eq!(d("maybe"), "decline");
        assert_eq!(d(""), "decline");
        assert_eq!(response_for(M_COMMAND, &p, &Answer::Choice("approve_always".into()))["decision"], json!("acceptForSession"));
    }

    #[test]
    fn legacy_review_decisions() {
        let p = json!({"conversationId": "t", "callId": "c", "approvalId": null, "command": ["ls", "-la"], "cwd": "/", "reason": null, "parsedCmd": []});
        assert_eq!(request_thread_id(&p), Some("t"));
        assert_eq!(need_for(M_LEGACY_EXEC, &p, "r", None).unwrap().text, "Run a command: ls -la");
        assert_eq!(response_for(M_LEGACY_EXEC, &p, &Answer::Approve), json!({"decision": "approved"}));
        assert_eq!(response_for(M_LEGACY_EXEC, &p, &Answer::ApproveAlways), json!({"decision": "approved_for_session"}));
        assert_eq!(response_for(M_LEGACY_PATCH, &p, &Answer::Deny)["decision"]["denied"]["rejection"], json!("The user said no."));
    }

    #[test]
    fn permissions_shapes() {
        let p = json!({"threadId": "t", "turnId": "u", "itemId": "i", "environmentId": null, "startedAtMs": 1, "cwd": "/tmp",
                       "reason": "needs Desktop", "permissions": {"network": null, "fileSystem": {"read": null, "write": ["/Users/me/Desktop"]}}});
        let n = need_for(M_PERMISSIONS, &p, "r", None).unwrap();
        assert_eq!(n.text, "Allow write /Users/me/Desktop");
        // PermissionsRequestApprovalResponse { permissions: GrantedPermissionProfile, scope: "turn" | "session" }
        let r = response_for(M_PERMISSIONS, &p, &Answer::Approve);
        assert_eq!(r, json!({"permissions": {"fileSystem": {"read": null, "write": ["/Users/me/Desktop"]}}, "scope": "turn"}));
        assert_eq!(response_for(M_PERMISSIONS, &p, &Answer::ApproveAlways)["scope"], json!("session"));
        assert_eq!(response_for(M_PERMISSIONS, &p, &Answer::Deny), json!({"permissions": {}, "scope": "turn"}));
    }

    #[test]
    fn user_input_shapes() {
        let p = json!({"threadId": "t", "turnId": "u", "itemId": "i", "isBlocking": true, "autoResolutionMs": null, "questions": [
            {"id": "q1", "header": "Format", "question": "PDF or DOCX?", "isOther": true, "isSecret": false,
             "options": [{"label": "PDF", "description": ""}, {"label": "DOCX", "description": ""}]},
            {"id": "q2", "header": "", "question": "Title?", "isOther": true, "isSecret": false, "options": null}
        ]});
        let n = need_for(M_USER_INPUT, &p, "r", None).unwrap();
        assert_eq!(n.kind, NeedKind::Question);
        assert_eq!(n.options, vec!["PDF", "DOCX"]);
        // ToolRequestUserInputResponse { answers: { [id]: { answers: string[] } } }
        assert_eq!(
            response_for(M_USER_INPUT, &p, &Answer::Choice("DOCX".into())),
            json!({"answers": {"q1": {"answers": ["DOCX"]}, "q2": {"answers": []}}})
        );
        assert_eq!(response_for(M_USER_INPUT, &p, &Answer::Approve)["answers"]["q1"]["answers"], json!(["PDF"]));
        assert_eq!(
            response_for(M_USER_INPUT, &p, &Answer::Text(r#"{"q1":"PDF","q2":"Trip"}"#.into())),
            json!({"answers": {"q1": {"answers": ["PDF"]}, "q2": {"answers": ["Trip"]}}})
        );
    }

    #[test]
    fn elicitation_shapes() {
        let form = json!({"threadId": "t", "turnId": null, "serverName": "gmail", "environmentId": null, "mode": "form", "_meta": null,
                          "message": "Send this email?", "requestedSchema": {"type": "object", "properties": {"confirm": {"type": "string", "enum": ["send", "cancel"]}}}});
        let n = need_for(M_ELICITATION, &form, "r", None).unwrap();
        assert_eq!(n.kind, NeedKind::Elicitation);
        assert_eq!(n.options, vec!["send", "cancel"]);
        // McpServerElicitationRequestResponse { action, content, _meta }
        assert_eq!(response_for(M_ELICITATION, &form, &Answer::Choice("send".into())), json!({"action": "accept", "content": {"confirm": "send"}, "_meta": null}));
        assert_eq!(response_for(M_ELICITATION, &form, &Answer::Deny), json!({"action": "decline", "content": null, "_meta": null}));
        let url = json!({"threadId": "t", "turnId": null, "serverName": "x", "environmentId": null, "mode": "url", "_meta": null,
                         "message": "Sign in", "url": "https://x", "elicitationId": "e"});
        assert_eq!(response_for(M_ELICITATION, &url, &Answer::Approve), json!({"action": "accept", "content": null, "_meta": null}));
        assert_eq!(response_for(M_ELICITATION, &url, &Answer::Choice("deny".into()))["action"], json!("decline"));
        assert_eq!(cancel_response(M_ELICITATION, &url)["action"], json!("cancel"));
    }

    #[test]
    fn mcp_tool_approval_deny_declines() {
        // Codex's MCP tool-call approval: a form elicitation with no single enum field. The
        // card offers approve / deny; "deny" (button, typed "no") must decline, never accept.
        let decline = json!({"action": "decline", "content": null, "_meta": null});
        let accept = json!({"action": "accept", "content": {}, "_meta": null});
        for schema in [json!({"type": "object", "properties": {}}), json!(null), json!({"type": "object", "properties": {"a": {"type": "string"}, "b": {"type": "boolean"}}})] {
            let p = json!({"threadId": "t", "turnId": "u", "serverName": "gmail", "mode": "form", "_meta": null,
                           "message": "Allow gmail to send_email?", "requestedSchema": schema});
            let n = need_for(M_ELICITATION, &p, "r", None).unwrap();
            assert_eq!(n.options, vec!["approve", "deny"]);
            assert_eq!(response_for(M_ELICITATION, &p, &Answer::Choice("deny".into())), decline, "{schema}");
            assert_eq!(response_for(M_ELICITATION, &p, &Answer::Choice("approve".into())), accept, "{schema}");
            assert_eq!(response_for(M_ELICITATION, &p, &Answer::Text("no".into())), decline, "{schema}");
            assert_eq!(response_for(M_ELICITATION, &p, &Answer::Deny), decline);
            assert_eq!(response_for(M_ELICITATION, &p, &Answer::Approve), accept);
        }
        // No fields at all: typed text is a yes/no too.
        let empty = json!({"threadId": "t", "serverName": "gmail", "mode": "form", "message": "Allow?", "requestedSchema": {"type": "object", "properties": {}}});
        assert_eq!(response_for(M_ELICITATION, &empty, &Answer::Text("nope, don't".into())), decline);
        assert_eq!(response_for(M_ELICITATION, &empty, &Answer::Text("yes".into())), accept);
        assert_eq!(response_for(M_ELICITATION, &empty, &Answer::Text("whatever".into())), decline);
        // A real one-field form still takes the typed value.
        let field = json!({"threadId": "t", "serverName": "x", "mode": "form", "message": "Your email?", "requestedSchema": {"type": "object", "properties": {"email": {"type": "string"}}}});
        assert_eq!(response_for(M_ELICITATION, &field, &Answer::Text("a@b.c".into())), json!({"action": "accept", "content": {"email": "a@b.c"}, "_meta": null}));
        assert_eq!(response_for(M_ELICITATION, &field, &Answer::Text("No.".into())), decline);
    }

    #[test]
    fn ask_user_tool() {
        let p = json!({"threadId": "t", "turnId": "u", "callId": "c", "namespace": null, "tool": "ask_user",
                       "arguments": {"question": "Delete old.txt?", "choices": ["Delete", "Keep"]}});
        assert!(is_ask_user(&p));
        let n = need_for(M_TOOL_CALL, &p, "r", None).unwrap();
        assert_eq!((n.text.as_str(), n.options.len()), ("Delete old.txt?", 2));
        // DynamicToolCallResponse { contentItems: [{type: "inputText", text}], success }
        let r = response_for(M_TOOL_CALL, &p, &Answer::Choice("Keep".into()));
        assert_eq!(r, json!({"contentItems": [{"type": "inputText", "text": "The user answered: Keep"}], "success": true}));
        let other = json!({"threadId": "t", "tool": "browser_navigate", "namespace": "kite"});
        assert!(!is_ask_user(&other));
        assert!(need_for(M_TOOL_CALL, &other, "r", None).is_none());
    }

    #[test]
    fn merges_tools() {
        let host = vec![
            json!({"type": "function", "name": "ask_user", "description": "", "inputSchema": {}}),
            json!({"type": "namespace", "name": "kite", "description": "", "tools": [
                {"type": "function", "name": "ask_user", "description": "", "inputSchema": {}},
                {"type": "function", "name": "notify", "description": "", "inputSchema": {}}]}),
        ];
        let m = merge_tools(host);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0]["tools"].as_array().unwrap().len(), 1);
        assert_eq!(m[1]["name"], json!("ask_user"));
        assert_eq!(m[2]["name"], json!("set_plan"));
        let plan = parse_plan(&json!({"steps": [{"step": "Write", "status": "in_progress"}, {"step": "Check", "status": "pending"}]}));
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].status, crate::types::PlanStatus::InProgress);
        let plan = parse_plan(&json!({"plan": [{"step": "A", "status": "inProgress"}, {"step": "B", "status": "completed"}]}));
        assert_eq!(plan[1].status, crate::types::PlanStatus::Completed);
    }

    #[test]
    fn normalizes_tool_output() {
        assert_eq!(normalize_tool_output(json!("hi")), json!({"contentItems": [{"type": "inputText", "text": "hi"}], "success": true}));
        assert_eq!(normalize_tool_output(json!({"contentItems": [], "success": false}))["success"], json!(false));
        assert_eq!(normalize_tool_output(json!([{"type": "inputImage", "imageUrl": "data:x"}]))["contentItems"][0]["type"], json!("inputImage"));
        assert_eq!(normalize_tool_output(json!({"ok": false, "error": "boom"}))["success"], json!(false));
    }
}
