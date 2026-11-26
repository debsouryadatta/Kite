//! Short human lines from Codex thread items: the status line ("Running: python3 make.py",
//! "Writing report.md", "Searching the web") and the live log.

use serde_json::Value;

use crate::result::truncate_chars;

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty())
}

/// `/bin/zsh -lc 'python3 make.py'` → `python3 make.py`, capped at 80 characters.
pub fn short_command(cmd: &str) -> String {
    let unq = full_command(cmd);
    let unq = unq.as_str();
    let one_line = unq.lines().next().unwrap_or("").trim();
    let more = unq.lines().count() > 1;
    let mut out = truncate_chars(one_line, 80);
    if more && !out.ends_with('…') {
        out.push_str(" …");
    }
    out
}

/// The command without its `zsh -lc '…'` wrapper (all lines), for approval cards.
pub fn full_command(cmd: &str) -> String {
    let mut c = cmd.trim();
    for shell in ["/bin/zsh", "/bin/bash", "/bin/sh", "zsh", "bash", "sh", "/usr/bin/env bash", "/usr/bin/env zsh"] {
        for flag in [" -lc ", " -c ", " -l -c "] {
            if let Some(r) = c.strip_prefix(&format!("{shell}{flag}")) {
                c = r.trim();
            }
        }
    }
    let unq = if c.len() >= 2 && ((c.starts_with('\'') && c.ends_with('\'')) || (c.starts_with('"') && c.ends_with('"'))) {
        &c[1..c.len() - 1]
    } else {
        c.strip_prefix(['\'', '"']).unwrap_or(c)
    };
    unq.trim().to_owned()
}

fn file_name(p: &str) -> String {
    std::path::Path::new(p).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_owned())
}

/// A short list of the files a fileChange item touches.
pub fn file_change_files(item: &Value) -> Option<String> {
    let changes = item.get("changes").and_then(Value::as_array)?;
    let names: Vec<String> = changes.iter().filter_map(|c| s(c, "path")).map(file_name).collect();
    match names.len() {
        0 => None,
        1..=3 => Some(names.join(", ")),
        n => Some(format!("{}, {} and {} more", names[0], names[1], n - 2)),
    }
}

fn change_verb(item: &Value) -> &'static str {
    let kinds: Vec<&str> = item
        .get("changes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|c| c.get("kind").and_then(|k| s(k, "type"))).collect())
        .unwrap_or_default();
    if !kinds.is_empty() && kinds.iter().all(|k| *k == "add") {
        "Writing"
    } else if !kinds.is_empty() && kinds.iter().all(|k| *k == "delete") {
        "Deleting"
    } else {
        "Editing"
    }
}

fn web_line(item: &Value) -> String {
    let action = item.get("action").cloned().unwrap_or(Value::Null);
    match s(&action, "type") {
        Some("openPage") => match s(&action, "url") {
            Some(u) => format!("Reading {}", host_of(u)),
            None => "Reading a web page".into(),
        },
        Some("findInPage") => "Looking through a web page".into(),
        _ => match s(item, "query").or_else(|| s(&action, "query")) {
            Some(q) => format!("Searching the web: {}", truncate_chars(q, 60)),
            None => "Searching the web".into(),
        },
    }
}

fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    rest.split('/').next().unwrap_or(rest).trim_start_matches("www.").to_owned()
}

fn command_line(item: &Value) -> String {
    let actions = item.get("commandActions").and_then(Value::as_array).cloned().unwrap_or_default();
    if actions.len() == 1 {
        let a = &actions[0];
        match s(a, "type") {
            Some("read") => return format!("Reading {}", s(a, "name").map(str::to_owned).or_else(|| s(a, "path").map(file_name)).unwrap_or_else(|| "a file".into())),
            Some("listFiles") => return "Looking at the files".into(),
            Some("search") => {
                return match s(a, "query") {
                    Some(q) => format!("Searching files for {}", truncate_chars(q, 40)),
                    None => "Searching files".into(),
                };
            }
            _ => {}
        }
    }
    format!("Running: {}", short_command(s(item, "command").unwrap_or("a command")))
}

fn tool_label(tool: &str) -> String {
    if tool.starts_with("browser_") {
        return "Using the browser".into();
    }
    match tool {
        "mac_step" => "Working on your screen".into(),
        "set_plan" => "Updating the plan".into(),
        "ask_user" => "Asking you".into(),
        "notify" => "Sending you a note".into(),
        t if t.starts_with("memory_") => "Checking your notes".into(),
        t => format!("Using {}", t.replace('_', " ")),
    }
}

/// The status line for an item that just started. `None` keeps the current line.
pub fn started_line(item: &Value) -> Option<String> {
    let line = match s(item, "type")? {
        "commandExecution" => command_line(item),
        "fileChange" => match file_change_files(item) {
            Some(f) => format!("{} {f}", change_verb(item)),
            None => "Editing files".into(),
        },
        "webSearch" => web_line(item),
        "mcpToolCall" => format!("Using {}: {}", s(item, "server").unwrap_or("an app"), s(item, "tool").unwrap_or("a tool").replace('_', " ")),
        "dynamicToolCall" => tool_label(s(item, "tool").unwrap_or("a tool")),
        "imageView" => format!("Looking at {}", s(item, "path").map(file_name).unwrap_or_else(|| "an image".into())),
        "contextCompaction" => "Tidying up its notes".into(),
        "reasoning" => "Thinking".into(),
        "agentMessage" => "Writing".into(),
        "plan" => "Planning".into(),
        _ => return None,
    };
    Some(truncate_chars(&line, 90))
}

/// The live-log line for a finished item. `None` for items not worth a line.
pub fn completed_log(item: &Value) -> Option<String> {
    let line = match s(item, "type")? {
        "commandExecution" => {
            let cmd = short_command(s(item, "command").unwrap_or(""));
            let st = s(item, "status").unwrap_or("");
            match (st, item.get("exitCode").and_then(Value::as_i64)) {
                ("declined", _) => format!("$ {cmd}  (declined)"),
                (_, Some(0)) => format!("$ {cmd}"),
                (_, Some(code)) => format!("$ {cmd}  (exit {code})"),
                _ => format!("$ {cmd}  ({st})"),
            }
        }
        "fileChange" => {
            let files = file_change_files(item).unwrap_or_else(|| "files".into());
            let st = s(item, "status").unwrap_or("");
            if st == "completed" || st.is_empty() { format!("✎ {} {files}", change_verb(item).to_lowercase()) } else { format!("✎ {files} ({st})") }
        }
        "webSearch" => format!("⌕ {}", web_line(item)),
        "mcpToolCall" => {
            let st = s(item, "status").unwrap_or("");
            format!("⚙ {}.{}{}", s(item, "server").unwrap_or("?"), s(item, "tool").unwrap_or("?"), if st == "failed" { " (failed)" } else { "" })
        }
        "dynamicToolCall" => {
            let failed = item.get("success").and_then(Value::as_bool) == Some(false);
            format!("⚙ {}{}", s(item, "tool").unwrap_or("?"), if failed { " (failed)" } else { "" })
        }
        "agentMessage" => truncate_chars(s(item, "text")?, 400),
        "imageView" => format!("◉ looked at {}", s(item, "path").map(file_name).unwrap_or_default()),
        "contextCompaction" => "… compacted its context".into(),
        _ => return None,
    };
    Some(line)
}

/// The newest bold title in a reasoning summary ("**Checking the data**" → "Checking the data").
pub fn reasoning_title(summary: &str) -> Option<String> {
    let mut last = None;
    let mut rest = summary;
    while let Some(a) = rest.find("**") {
        let after = &rest[a + 2..];
        let Some(b) = after.find("**") else { break };
        let t = after[..b].trim();
        if !t.is_empty() && t.len() < 120 {
            last = Some(t.to_owned());
        }
        rest = &after[b + 2..];
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn command_lines() {
        assert_eq!(short_command("/bin/zsh -lc 'python3 make_pdf.py'"), "python3 make_pdf.py");
        assert_eq!(short_command("bash -c \"ls -la\""), "ls -la");
        assert_eq!(short_command("cat <<EOF > a.md\nhello\nEOF"), "cat <<EOF > a.md …");
        let item = json!({"type": "commandExecution", "command": "/bin/zsh -lc 'python3 make_pdf.py'", "commandActions": [{"type": "unknown", "command": "python3 make_pdf.py"}]});
        assert_eq!(started_line(&item).unwrap(), "Running: python3 make_pdf.py");
        let read = json!({"type": "commandExecution", "command": "cat notes.md", "commandActions": [{"type": "read", "command": "cat notes.md", "name": "notes.md", "path": "/x/notes.md"}]});
        assert_eq!(started_line(&read).unwrap(), "Reading notes.md");
        let done = json!({"type": "commandExecution", "command": "ls", "status": "completed", "exitCode": 0});
        assert_eq!(completed_log(&done).unwrap(), "$ ls");
        let bad = json!({"type": "commandExecution", "command": "false", "status": "failed", "exitCode": 1});
        assert_eq!(completed_log(&bad).unwrap(), "$ false  (exit 1)");
    }

    #[test]
    fn file_and_web_lines() {
        let fc = json!({"type": "fileChange", "changes": [{"path": "/job/report.md", "kind": {"type": "add"}, "diff": ""}], "status": "inProgress"});
        assert_eq!(started_line(&fc).unwrap(), "Writing report.md");
        let fc2 = json!({"type": "fileChange", "changes": [{"path": "a.md", "kind": {"type": "update", "move_path": null}, "diff": ""}]});
        assert_eq!(started_line(&fc2).unwrap(), "Editing a.md");
        let ws = json!({"type": "webSearch", "id": "w", "query": "", "action": null});
        assert_eq!(started_line(&ws).unwrap(), "Searching the web");
        let ws2 = json!({"type": "webSearch", "id": "w", "query": "lisbon trams", "action": {"type": "search", "query": "lisbon trams", "queries": null}});
        assert_eq!(started_line(&ws2).unwrap(), "Searching the web: lisbon trams");
        let op = json!({"type": "webSearch", "id": "w", "query": "", "action": {"type": "openPage", "url": "https://www.example.com/a"}});
        assert_eq!(started_line(&op).unwrap(), "Reading example.com");
        assert_eq!(started_line(&json!({"type": "dynamicToolCall", "tool": "browser_navigate"})).unwrap(), "Using the browser");
    }

    #[test]
    fn reasoning_titles() {
        assert_eq!(reasoning_title("**Planning** blah\n\n**Writing the PDF**\nmore"), Some("Writing the PDF".into()));
        assert_eq!(reasoning_title("no titles"), None);
        assert_eq!(reasoning_title("**open"), None);
    }
}
