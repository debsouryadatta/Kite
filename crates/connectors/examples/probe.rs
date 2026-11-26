//! Live, read-only check of the connector layer against a real `codex app-server`.
//!
//!     cargo run -p connectors --example probe
//!
//! Prints counts and app/plugin/skill names only (no message contents, emails or tokens).
//! It installs nothing, connects nothing, and never touches ~/.codex/config.toml: Kite's MCP
//! entries (here a throwaway echo server) travel in an ephemeral thread's config.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use codex_rpc::apps::{McpStatusOptions, is_unsupported};
use codex_rpc::{CodexClient, SpawnOptions, find_codex};
use connectors::{McpEntry, McpKind, MemorySecrets, Store, list_skills, resolve_command, skill_roots, suggestion_for};
use serde_json::json;

/// A tiny MCP stdio server with one tool, `echo`, written for this probe.
const ECHO_SERVER: &str = r#"
import json, sys
for line in sys.stdin:
    try: m = json.loads(line)
    except Exception: continue
    if m.get("id") is None: continue
    meth = m.get("method")
    if meth == "initialize":
        res = {"protocolVersion": m.get("params", {}).get("protocolVersion", "2025-06-18"), "capabilities": {"tools": {}}, "serverInfo": {"name": "kite-probe-echo", "version": "0.1"}}
    elif meth == "tools/list":
        res = {"tools": [{"name": "echo", "description": "Echo text back", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}]}
    elif meth == "tools/call":
        res = {"content": [{"type": "text", "text": "echo:" + str(m.get("params", {}).get("arguments", {}).get("text", ""))}]}
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32601, "message": "no"}}), flush=True); continue
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": res}), flush=True)
"#;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize()?;
    let skills_dir = repo.join("app/skills");
    let work = std::env::temp_dir().join("kite-connectors-probe");
    std::fs::create_dir_all(&work)?;

    // Same spawn path as app/src/core.rs `ensure_codex` (its own cwd, default options).
    let bin = find_codex()?;
    println!("codex {} at {}", bin.version_string(), bin.path.display());
    let t = Instant::now();
    std::fs::create_dir_all(work.join("codex-cwd"))?;
    let client = CodexClient::spawn(&bin, SpawnOptions { cwd: Some(work.join("codex-cwd")), ..Default::default() }).await?;
    println!("initialized in {} ms (experimentalApi on)", t.elapsed().as_millis());
    let acct = client.account().await?;
    println!("account: signed_in={} auth={:?} plan={:?}", acct.signed_in, acct.auth_type, acct.plan);

    // ---- apps + plugins (slow; run together) ----
    let t = Instant::now();
    let (apps, plugins) = tokio::join!(client.apps_list(), client.plugins_list());
    let plugins = plugins.map_err(|e| println!("plugin/list failed: {e}")).ok();
    println!("\n== app/list ({} ms)", t.elapsed().as_millis());
    let apps = match apps {
        Ok(apps) => {
            let linked: Vec<&str> = apps.iter().filter(|a| a.is_accessible).map(|a| a.name.as_str()).collect();
            let with_url = apps.iter().filter(|a| a.install_url.is_some()).count();
            println!("apps: {} total, {} linked, {} with installUrl", apps.len(), linked.len(), with_url);
            println!("linked: {}", linked.join(", "));
            if let Some(u) = apps.iter().find_map(|a| a.install_url.as_deref()) {
                println!("installUrl looks like: {}", url_shape(u));
            }
            let mut names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
            names.sort_unstable();
            println!("catalog (first 40): {}", names.iter().take(40).copied().collect::<Vec<_>>().join(", "));
            apps
        }
        Err(e) => {
            println!("app/list failed: {e} (unsupported={})", is_unsupported(&e));
            Vec::new()
        }
    };

    println!("\n== suggest map vs live apps and plugins");
    let mut via_app = Vec::new();
    let mut via_plugin = Vec::new();
    let mut neither = Vec::new();
    for (bundle, host) in SAMPLES {
        let Some(s) = suggestion_for(*bundle, *host) else { continue };
        if let Some(a) = apps.iter().find(|a| s.matches_app_name(&a.name)) {
            via_app.push(format!("{}→{}", s.key, a.name));
        } else if let Some(p) = plugins.as_ref().and_then(|p| {
            p.iter().map(|(_, x)| x).find(|x| s.plugin_hint.as_deref() == Some(x.name.as_str()) || s.matches_app_name(x.display_name()))
        }) {
            via_plugin.push(format!("{}→{}", s.key, p.display_name()));
        } else {
            neither.push(s.key.clone());
        }
    }
    via_app.dedup();
    via_plugin.dedup();
    neither.dedup();
    println!("app (installUrl): {}", via_app.join(", "));
    println!("plugin (plugin/install): {}", via_plugin.join(", "));
    println!("neither: {}", neither.join(", "));

    match client.apps_installed(None).await {
        Ok(list) => {
            let names: Vec<String> = list.iter().map(|a| a.runtime_name.clone().unwrap_or_else(|| a.id.clone())).collect();
            println!("\n== app/installed: {} ({} callable): {}", list.len(), list.iter().filter(|a| a.callable).count(), names.join(", "));
        }
        Err(e) => println!("app/installed failed: {e}"),
    }

    println!("\n== plugin/list");
    if let Some(p) = &plugins {
        println!("{} plugins in {} marketplaces, {} featured", p.plugin_count(), p.marketplaces.len(), p.featured_plugin_ids.len());
        for m in &p.marketplaces {
            let installed: Vec<&str> = m.plugins.iter().filter(|x| x.installed).map(|x| x.display_name()).collect();
            println!("  {} ({}): {} plugins, installed: {}", m.name, if m.path.is_some() { "local" } else { "remote" }, m.plugins.len(), installed.join(", "));
        }
        if let Some(r) = p.install_ref("slack@openai-curated-remote") {
            println!("install target for slack: plugin_name={} remote={:?} (not installed by the probe)", r.plugin_name, r.remote_marketplace_name);
        }
    }

    // ---- MCP (user's servers, names/auth only) ----
    println!("\n== mcpServerStatus/list (no thread)");
    match client.mcp_status(None).await {
        Ok(list) => {
            for s in &list {
                println!("  {:<32} auth={:<12} tools={}", s.name, s.auth_status, s.tools.len());
            }
        }
        Err(e) => println!("failed: {e}"),
    }
    match client.config_read(None, false).await {
        Ok(c) => println!("user config mcp_servers (names): {}", c.mcp_server_names().len()),
        Err(e) => println!("config/read failed: {e}"),
    }

    // ---- skills ----
    println!("\n== skills/list");
    let before = client.skills_list(&[], false).await?;
    let count = |entries: &[codex_rpc::apps::SkillsListEntry]| entries.iter().map(|e| e.skills.len()).sum::<usize>();
    let mut scopes = BTreeMap::new();
    for s in before.iter().flat_map(|e| &e.skills) {
        *scopes.entry(s.scope.clone()).or_insert(0) += 1;
    }
    println!("before: {} skills {:?}", count(&before), scopes);
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let roots = skill_roots(&skills_dir, &home);
    client.skills_extra_roots(&roots).await?;
    let after = client.skills_list(&[], true).await?;
    let ours = list_skills(&skills_dir);
    let skills_dir_s = skills_dir.to_string_lossy().into_owned();
    let found: Vec<&str> = after.iter().flat_map(|e| &e.skills).filter(|s| s.path.starts_with(&skills_dir_s)).map(|s| s.name.as_str()).collect();
    let missing: Vec<&str> = ours.iter().map(|s| s.name.as_str()).filter(|n| !found.contains(n)).collect();
    let errors: Vec<String> = after.iter().flat_map(|e| &e.errors).filter(|e| e.path.starts_with(&skills_dir_s)).map(|e| format!("{}: {}", e.path, e.message)).collect();
    println!("after extraRoots ({} roots): {} skills; Kite skills seen {}/{}; missing {:?}; errors {:?}", roots.len(), count(&after), found.len(), ours.len(), missing, errors);

    // ---- Kite's own MCP entry, per thread ----
    println!("\n== Kite MCP entry via thread config");
    let store = Store::open_with(work.join("connectors.json"), Arc::new(MemorySecrets::default()))?;
    let _ = store.remove("kite_probe_echo");
    let python = resolve_command("python3").ok_or_else(|| anyhow::anyhow!("python3 not found"))?;
    let mut entry = McpEntry::stdio("kite_probe_echo", &python.to_string_lossy(), &["-I", "-c", ECHO_SERVER]);
    entry.startup_timeout_sec = Some(20);
    if let McpKind::Stdio { cwd, .. } = &mut entry.kind {
        *cwd = Some(work.clone());
    }
    store.add(entry, None)?;
    let cfg = store.to_codex_mcp_config();
    println!("config shape: {}", json!(cfg["kite_probe_echo"]).to_string().replace(ECHO_SERVER, "<script>"));
    let thread = client.start_mcp_thread(&work, cfg, false).await?;
    let status = client
        .mcp_status_with(&McpStatusOptions { thread_id: Some(thread.clone()), server_name: Some("kite_probe_echo".into()), ..Default::default() })
        .await?;
    for s in &status {
        println!("status: {} runtime={:?} tools={:?} err={:?}", s.name, s.runtime_status, s.tool_names(), s.tools_error);
    }
    let r = client.mcp_tool_call(&thread, "kite_probe_echo", "echo", json!({"text": "hello"})).await?;
    println!("mcpServer/tool/call → {:?} (is_error={})", r.text(), r.is_error);
    let no_apps = client.apps_installed(Some(&thread)).await.map(|l| l.iter().filter(|a| a.callable).count());
    println!("apps callable in that thread (features.apps=false): {no_apps:?}");
    client.archive_or_forget(&thread).await;
    store.remove("kite_probe_echo")?;

    client.mcp_reload().await?;
    println!("config/mcpServer/reload ok");
    client.shutdown().await;
    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}

/// `https://chatgpt.com/apps/foo/connector_123` → `https://chatgpt.com/apps/…` (no ids).
fn url_shape(u: &str) -> String {
    let mut parts = u.splitn(5, '/');
    let scheme = parts.next().unwrap_or("");
    let _ = parts.next();
    let host = parts.next().unwrap_or("");
    let first = parts.next().unwrap_or("");
    format!("{scheme}//{host}/{first}/…")
}

const SAMPLES: &[(Option<&str>, Option<&str>)] = &[
    (None, Some("mail.google.com")),
    (None, Some("calendar.google.com")),
    (None, Some("drive.google.com")),
    (None, Some("app.slack.com")),
    (None, Some("notion.so")),
    (None, Some("linear.app")),
    (None, Some("github.com")),
    (None, Some("gitlab.com")),
    (None, Some("acme.atlassian.net")),
    (None, Some("figma.com")),
    (None, Some("app.asana.com")),
    (None, Some("trello.com")),
    (None, Some("app.hubspot.com")),
    (None, Some("acme.my.salesforce.com")),
    (None, Some("dropbox.com")),
    (None, Some("app.box.com")),
    (None, Some("outlook.office.com")),
    (None, Some("teams.microsoft.com")),
    (None, Some("acme.sharepoint.com")),
    (None, Some("zoom.us")),
    (None, Some("airtable.com")),
    (None, Some("app.clickup.com")),
    (None, Some("acme.monday.com")),
    (None, Some("calendly.com")),
    (None, Some("vercel.com")),
    (None, Some("open.spotify.com")),
    (None, Some("todoist.com")),
];
