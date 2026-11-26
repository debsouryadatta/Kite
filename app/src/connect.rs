//! Connectors (I2): Codex apps / plugins / MCP servers for the Connectors page and for agent
//! jobs, Kite's own MCP store (tokens in the Keychain), skill roots, suggest-connect cards, the
//! browser bridge, and the next-meeting chip from the local Calendar app.
//!
//! Startup cost: nothing here runs on the launch path. The catalog (`app/list` takes ~60 s and
//! lists ~5000 apps; `plugin/list` ~15000 plugins) loads in the background after Codex starts
//! and is cached to `apps-cache.json`, keeping only the slice Kite shows.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use browser_bridge::Bridge;
use codex_rpc::apps::{AppInfo, PluginRef, PluginSummary};
use codex_rpc::CodexClient;
use connectors::{HttpAuth, McpEntry, McpKind, Store, Suggest, SuggestAnswer};
use serde_json::{Map, Value, json};

use crate::core::Core;

/// Featured (not installed) plugins shown next to the installed ones.
const MAX_FEATURED: usize = 8;
const MCP_TTL: Duration = Duration::from_secs(60);

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct Catalog {
    /// Unix ms of the last full `app/list`.
    fetched_at: i64,
    apps: Vec<AppInfo>,
    plugins: Vec<CachedPlugin>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CachedPlugin {
    summary: PluginSummary,
    marketplace: String,
    marketplace_path: Option<PathBuf>,
}

impl CachedPlugin {
    fn install_ref(&self) -> PluginRef {
        match &self.marketplace_path {
            Some(p) => PluginRef { plugin_name: self.summary.name.clone(), marketplace_path: Some(p.clone()), remote_marketplace_name: None },
            None => PluginRef { plugin_name: self.summary.name.clone(), marketplace_path: None, remote_marketplace_name: Some(self.marketplace.clone()) },
        }
    }
}

#[derive(Default)]
struct CalState {
    /// Automation (or Calendar) refused: stop asking, show a hint once.
    denied: bool,
    last: Option<Value>,
}

#[derive(Default)]
pub struct Connect {
    store: OnceLock<Option<Arc<Store>>>,
    catalog: Mutex<Catalog>,
    catalog_loading: AtomicBool,
    catalog_error: Mutex<Option<String>>,
    mcp_cache: Mutex<Option<(Instant, Vec<Value>)>>,
    mcp_refreshing: tokio::sync::Mutex<()>,
    bridge: OnceLock<Arc<Bridge>>,
    bridge_error: Mutex<Option<String>>,
    cal: Mutex<CalState>,
    /// OAuth logins in flight: server name → the status thread that carries its config.
    oauth: Mutex<Vec<(String, Option<String>)>>,
    watching: AtomicBool,
    /// Suggest-connect cards shown: key → the app's install URL (for "Connect").
    suggested: Mutex<std::collections::HashMap<String, String>>,
}

/// `apps-cache.json` writes go one at a time and the newest wins: a snapshot whose write
/// starts after a newer one was queued is skipped (`set_apps` runs from the catalog refresh
/// and from `app/list/updated`, often at once).
static CACHE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CACHE_WRITE: Mutex<()> = Mutex::new(());

fn cache_path() -> PathBuf {
    crate::settings::dir().join("apps-cache.json")
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// `Kite.app/Contents/Resources` (None when not running from a bundle).
pub fn resources_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let r = exe.parent()?.parent()?.join("Resources");
    r.is_dir().then_some(r)
}

/// Kite's bundled skills plus `~/.claude/skills` (for `skills/extraRoots/set` and the agent's
/// instructions). In a dev build the repo's `app/skills` is used.
pub fn skills_roots() -> Vec<PathBuf> {
    let bundled = resources_dir().map(|r| connectors::bundled_skills_dir(&r)).filter(|d| d.is_dir()).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("skills"));
    connectors::skill_roots(&bundled, &home())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl Connect {
    /// Kite's connector store (`connectors.json`, 0600; tokens in the Keychain). Blocking on
    /// first use (a small file read).
    pub fn store(&self) -> Option<Arc<Store>> {
        self.store
            .get_or_init(|| match Store::open(crate::settings::dir().join("connectors.json")) {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    tracing::warn!("connectors: can't open the store: {e:#}");
                    None
                }
            })
            .clone()
    }

    pub fn bridge(&self) -> Option<Arc<Bridge>> {
        self.bridge.get().cloned()
    }

    // ---- startup ------------------------------------------------------------------------------

    /// Background startup: the cached catalog, the agent config, the browser bridge and the
    /// meeting watcher. Never on the launch path.
    pub async fn start(core: &Arc<Core>) {
        let me = core.connect.clone();
        // The cached catalog (instant Connectors page; full refresh after Codex starts).
        let cat = tokio::task::spawn_blocking(|| std::fs::read(cache_path()).ok().and_then(|b| serde_json::from_slice::<Catalog>(&b).ok())).await.ok().flatten();
        if let Some(c) = cat {
            *me.catalog.lock().unwrap() = c;
        }
        refresh_agent_cfg(core).await;
        match Bridge::start(crate::settings::dir()).await {
            Ok(b) => {
                let _ = me.bridge.set(b);
                watch_bridge(core.clone());
            }
            Err(e) => {
                tracing::warn!("browser bridge: {e:#}");
                *me.bridge_error.lock().unwrap() = Some(format!("{e:#}"));
            }
        }
        meeting_loop(core.clone());
    }

    /// After every Codex (re)spawn: skill roots (not persisted by Codex), catalog updates.
    pub fn on_codex_started(core: &Arc<Core>, client: CodexClient) {
        let c = core.clone();
        tokio::spawn(async move {
            // Skills only matter to jobs: set them after the launch work is done.
            c.after_startup().await;
            let roots = tokio::task::spawn_blocking(skills_roots).await.unwrap_or_default();
            match client.skills_extra_roots(&roots).await {
                Ok(()) => tracing::info!("skills: {} extra roots set", roots.len()),
                Err(e) => tracing::warn!("skills/extraRoots/set: {e}"),
            }
            // `app/list/updated` (linking an app in the browser) and OAuth completions.
            let mut rx = client.subscribe();
            let c2 = c.clone();
            tokio::spawn(async move {
                loop {
                    let n = match rx.recv().await {
                        Ok(n) => n,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    };
                    if n.method == "kite/server_exited" {
                        break;
                    }
                    if let Some(apps) = codex_rpc::apps::parse_app_list_updated(&n) {
                        c2.connect.set_apps(apps, false);
                        c2.broadcast(json!({"type": "connectors_changed"}));
                    } else if let Some(done) = codex_rpc::apps::parse_oauth_completed(&n) {
                        tracing::info!("mcp oauth for {}: success={}", done.name, done.success);
                        c2.connect.finish_oauth(&c2, &done.name).await;
                        *c2.connect.mcp_cache.lock().unwrap() = None;
                        c2.broadcast(json!({"type": "connectors_changed"}));
                        let msg = if done.success { format!("Signed in to {}.", done.name) } else { format!("Sign-in to {} didn't finish.", done.name) };
                        c2.emit(json!({"type": "toast", "message": msg}));
                    }
                }
            });
            // The full catalog, at most every 6 hours (it's slow and big).
            let stale = now_ms() - c.connect.catalog.lock().unwrap().fetched_at > 6 * 3_600_000;
            if stale {
                tokio::time::sleep(Duration::from_secs(8)).await;
                c.connect.refresh_catalog(&c).await;
            }
        });
    }

    /// `app/list` + `plugin/list`, keeping the slice Kite shows. ~60 s; background only.
    pub async fn refresh_catalog(&self, core: &Arc<Core>) {
        if self.catalog_loading.swap(true, Ordering::SeqCst) {
            return;
        }
        let r = async {
            let codex = core.ensure_codex().await?;
            let t = Instant::now();
            let (apps, plugins) = tokio::join!(codex.client.apps_list(), codex.client.plugins_list());
            tracing::info!("connectors: catalog in {} ms", t.elapsed().as_millis());
            let plugins = match plugins {
                Ok(p) => Some(trim_plugins(&p)),
                Err(e) => {
                    tracing::warn!("plugin/list: {e}");
                    None
                }
            };
            if let Some(p) = plugins {
                self.catalog.lock().unwrap().plugins = p;
            }
            self.set_apps(apps?, true);
            anyhow::Ok(())
        }
        .await;
        *self.catalog_error.lock().unwrap() = r.err().map(|e| format!("{e:#}"));
        self.catalog_loading.store(false, Ordering::SeqCst);
        core.broadcast(json!({"type": "connectors_changed"}));
    }

    fn set_apps(&self, apps: Vec<AppInfo>, full: bool) {
        let kept = trim_apps(apps);
        let snapshot = {
            let mut c = self.catalog.lock().unwrap();
            c.apps = kept;
            if full {
                c.fetched_at = now_ms();
            }
            c.clone()
        };
        let generation = CACHE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::task::spawn_blocking(move || {
            let _g = CACHE_WRITE.lock().unwrap_or_else(|e| e.into_inner());
            if CACHE_GEN.load(Ordering::SeqCst) != generation {
                return; // a newer catalog is queued: it writes instead
            }
            if let Ok(b) = serde_json::to_vec(&snapshot) {
                let _ = connectors::store::write_atomic(&cache_path(), &b);
            }
        });
    }

    // ---- the Connectors page -------------------------------------------------------------

    /// `connectors_state`: apps (cached), plugins (installed + featured), MCP servers (the
    /// user's Codex servers and Kite's own, with live status for Kite's).
    pub async fn state(core: &Arc<Core>) -> Value {
        let me = &core.connect;
        let s = core.settings();
        let codex = match core.ensure_codex().await {
            Ok(c) => c,
            Err(e) => return json!({"signed_in": false, "error": crate::core::friendly_error(&format!("{e:#}")), "apps": [], "plugins": [], "mcp": [], "kite_mcp": []}),
        };
        let signed_in = codex.client.account().await.map(|a| a.signed_in).unwrap_or(true);
        if !signed_in {
            return json!({"signed_in": false, "apps": [], "plugins": [], "mcp": [], "kite_mcp": []});
        }
        let cat = me.catalog.lock().unwrap().clone();
        let loading = me.catalog_loading.load(Ordering::SeqCst);
        if cat.fetched_at == 0 && !loading {
            let c = core.clone();
            tokio::spawn(async move { c.connect.refresh_catalog(&c).await });
        }
        let apps: Vec<Value> = cat
            .apps
            .iter()
            .map(|a| {
                let mut v = serde_json::to_value(a).unwrap_or(Value::Null);
                v["isEnabled"] = json!(a.is_enabled && !s.apps_disabled.contains(&a.id));
                v
            })
            .collect();
        let plugins: Vec<Value> = cat
            .plugins
            .iter()
            .map(|p| {
                let i = p.summary.interface.as_ref();
                json!({"id": p.summary.id, "name": p.summary.display_name(), "description": i.and_then(|i| i.short_description.clone()).unwrap_or_default(),
                       "installed": p.summary.installed, "logoUrl": i.and_then(|i| i.logo_url.clone())})
            })
            .collect();
        let mcp = me.mcp_rows(core, &codex.client).await;
        let kite: Vec<String> = me.store().map(|st| st.list().into_iter().map(|e| e.name).collect()).unwrap_or_default();
        let mut errors = Vec::new();
        if let Some(e) = me.catalog_error.lock().unwrap().clone() {
            errors.push(format!("App list: {}", clip(&e, 160)));
        }
        if loading && cat.fetched_at == 0 {
            errors.push("Loading the app list from ChatGPT (this takes about a minute the first time)…".into());
        }
        let cal = me.cal.lock().unwrap();
        json!({
            "signed_in": true, "apps": apps, "plugins": plugins, "mcp": mcp, "kite_mcp": kite,
            "error": (!errors.is_empty()).then(|| errors.join(" ")),
            "loading": loading,
            "calendar": {"enabled": s.meeting_card, "denied": cal.denied, "next": cal.last},
        })
    }

    /// MCP rows: Kite's entries (live status from a short-lived status thread) and the user's
    /// own Codex servers (configured; Kite switches them off in jobs).
    async fn mcp_rows(&self, core: &Arc<Core>, client: &CodexClient) -> Vec<Value> {
        if let Some((t, rows)) = self.mcp_cache.lock().unwrap().clone()
            && t.elapsed() < MCP_TTL
        {
            return rows;
        }
        let _g = self.mcp_refreshing.lock().await;
        if let Some((t, rows)) = self.mcp_cache.lock().unwrap().clone()
            && t.elapsed() < MCP_TTL
        {
            return rows;
        }
        let entries = self.store().map(|s| s.list()).unwrap_or_default();
        let user = client.config_read(None, false).await.map(|c| c.mcp_server_names()).unwrap_or_default();
        let mut live: Vec<codex_rpc::apps::McpStatus> = Vec::new();
        if !entries.is_empty() {
            match self.status_thread(core, client, &user).await {
                Ok(tid) => {
                    // Servers start in the background: poll briefly until none is "starting".
                    for _ in 0..16 {
                        live = client.mcp_status(Some(&tid)).await.unwrap_or_default();
                        let pending = live.iter().any(|m| entries.iter().any(|e| e.name == m.name) && matches!(m.runtime_status.as_deref(), Some("starting") | Some("notStarted") | None));
                        if !pending {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    let keep = self.oauth.lock().unwrap().iter().any(|(_, t)| t.as_deref() == Some(tid.as_str()));
                    if !keep {
                        client.archive_or_forget(&tid).await;
                    }
                }
                Err(e) => tracing::warn!("mcp status thread: {e:#}"),
            }
        }
        let mut rows = Vec::new();
        for e in &entries {
            let st = live.iter().find(|m| m.name == e.name);
            let status = if !e.enabled { "disabled".to_string() } else { st.and_then(|m| m.runtime_status.clone()).map(|r| status_word(&r).to_string()).unwrap_or_else(|| "unknown".into()) };
            let auth = match st {
                Some(m) if m.needs_login() => "needs login",
                Some(m) if m.auth_status == "oAuth" || m.auth_status == "bearerToken" => "ok",
                _ => "",
            };
            let (command, url) = match &e.kind {
                McpKind::Stdio { command, args, .. } => (Some(format!("{command} {}", args.iter().map(|a| shell_word(a)).collect::<Vec<_>>().join(" ")).trim().to_owned()), None),
                McpKind::Http { url, .. } => (None, Some(url.clone())),
            };
            rows.push(json!({"name": e.name, "kind": e.kind_str(), "command": command.map(|c| clip(&c, 160)), "url": url, "status": status, "auth": auth,
                             "tools": st.map(|m| m.tools.len()).unwrap_or(0), "error": st.and_then(|m| m.tools_error.clone()), "kite": true}));
        }
        if !user.is_empty() {
            let base = client.mcp_status(None).await.unwrap_or_default();
            for n in &user {
                let st = base.iter().find(|m| &m.name == n);
                rows.push(json!({"name": n, "kind": if st.and_then(|m| m.http_origin.as_ref()).is_some() { "http" } else { "stdio" }, "status": "configured",
                                 "auth": if st.is_some_and(|m| m.needs_login()) { "needs login" } else { "" }, "tools": st.map(|m| m.tools.len()).unwrap_or(0), "kite": false}));
            }
        }
        *self.mcp_cache.lock().unwrap() = Some((Instant::now(), rows.clone()));
        rows
    }

    /// An ephemeral, read-only thread carrying Kite's MCP entries (the user's own servers off),
    /// so their status and OAuth can be reached without a model turn.
    async fn status_thread(&self, core: &Arc<Core>, client: &CodexClient, user: &[String]) -> anyhow::Result<String> {
        let mut cfg = kite_mcp_config(self).await;
        for n in user {
            cfg.entry(n.clone()).or_insert(json!({"enabled": false}));
        }
        let cwd = crate::settings::dir().join("codex-cwd");
        let _ = core;
        Ok(client.start_mcp_thread(&cwd, cfg, false).await?)
    }

    pub async fn mcp_add(core: &Arc<Core>, entry: Value) -> anyhow::Result<()> {
        let me = &core.connect;
        let store = me.store().ok_or_else(|| anyhow::anyhow!("Kite couldn't open its connectors file."))?;
        let (e, token) = entry_from_ui(&entry)?;
        let codex = core.ensure_codex().await?;
        let user = codex.client.config_read(None, false).await.map(|c| c.mcp_server_names()).unwrap_or_default();
        connectors::check_name_free(&e.name, &user)?;
        tokio::task::spawn_blocking(move || store.add(e, token.as_deref())).await??;
        *me.mcp_cache.lock().unwrap() = None;
        refresh_agent_cfg(core).await;
        Ok(())
    }

    pub async fn mcp_remove(core: &Arc<Core>, name: &str) -> anyhow::Result<()> {
        let store = core.connect.store().ok_or_else(|| anyhow::anyhow!("Kite couldn't open its connectors file."))?;
        let n = name.to_owned();
        let removed = tokio::task::spawn_blocking(move || store.remove(&n)).await??;
        if !removed {
            anyhow::bail!("Kite didn't add a server called “{name}”, so it can't remove it (servers from Codex's config stay as they are).");
        }
        *core.connect.mcp_cache.lock().unwrap() = None;
        refresh_agent_cfg(core).await;
        Ok(())
    }

    /// OAuth sign-in for an MCP server: returns the URL to open. Kite's own servers sign in
    /// through a status thread that carries their config (kept until the login completes).
    pub async fn mcp_login(core: &Arc<Core>, name: &str) -> anyhow::Result<String> {
        let me = &core.connect;
        let codex = core.ensure_codex().await?;
        let kite = me.store().and_then(|s| s.get(name)).is_some();
        let thread = if kite {
            let user = codex.client.config_read(None, false).await.map(|c| c.mcp_server_names()).unwrap_or_default();
            Some(me.status_thread(core, &codex.client, &user).await?)
        } else {
            None
        };
        let login = codex.client.mcp_oauth_login(name, thread.as_deref()).await?;
        me.oauth.lock().unwrap().push((name.to_owned(), thread.clone()));
        // Give up on the thread after 10 minutes.
        if let Some(t) = thread {
            let (c, n) = (core.clone(), name.to_owned());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(600)).await;
                let still = c.connect.oauth.lock().unwrap().iter().any(|(x, tt)| *x == n && tt.as_deref() == Some(t.as_str()));
                if still {
                    c.connect.finish_oauth(&c, &n).await;
                }
            });
        }
        Ok(login.authorization_url)
    }

    async fn finish_oauth(&self, core: &Arc<Core>, name: &str) {
        let threads: Vec<String> = {
            let mut o = self.oauth.lock().unwrap();
            let t = o.iter().filter(|(n, _)| n == name).filter_map(|(_, t)| t.clone()).collect();
            o.retain(|(n, _)| n != name);
            t
        };
        if let Some(c) = core.codex.lock().await.clone() {
            for t in threads {
                c.client.archive_or_forget(&t).await;
            }
        }
    }

    pub async fn plugin_install(core: &Arc<Core>, id: &str) -> anyhow::Result<Value> {
        let target = core.connect.catalog.lock().unwrap().plugins.iter().find(|p| p.summary.id == id).map(|p| p.install_ref());
        let target = target.ok_or_else(|| anyhow::anyhow!("Kite doesn't know that plugin. Refresh the page and try again."))?;
        let codex = core.ensure_codex().await?;
        let r = codex.client.plugin_install(&target).await?;
        tracing::info!("plugin {id} installed; {} apps need linking", r.apps_needing_auth.len());
        if let Some(p) = core.connect.catalog.lock().unwrap().plugins.iter_mut().find(|p| p.summary.id == id) {
            p.summary.installed = true;
        }
        // The user asked for it: open the first app that still needs linking.
        if let Some(u) = r.apps_needing_auth.iter().filter_map(|a| a.install_url.clone()).find(|u| u.starts_with("https://")) {
            let _ = std::process::Command::new("/usr/bin/open").arg(u).spawn();
        }
        Ok(json!({"apps_needing_auth": r.apps_needing_auth.iter().map(|a| json!({"name": a.name, "install_url": a.install_url})).collect::<Vec<_>>()}))
    }

    // ---- suggest-connect (C8) ------------------------------------------------------------

    /// The front app or the browser's site changed: maybe show one "Connect X?" card (at most
    /// one a day, snoozes respected). Only for apps that exist in the account's catalog and
    /// aren't linked yet.
    pub fn consider(core: &Arc<Core>, bundle: Option<&str>, url: Option<&str>) {
        if core.settings().route != crate::settings::Route::Codex {
            return;
        }
        let Some(sg) = connectors::suggestion_for(bundle, url) else { return };
        let app = core.connect.catalog.lock().unwrap().apps.iter().find(|a| sg.matches_app_name(&a.name)).cloned();
        let Some(app) = app else { return };
        if app.is_accessible || app.install_url.as_deref().is_none_or(|u| !u.starts_with("https://")) {
            return;
        }
        let Some(store) = core.connect.store() else { return };
        let (c, key) = (core.clone(), sg.key.clone());
        tokio::task::spawn_blocking(move || {
            if store.may_suggest(&key) && store.try_suggest(&key).unwrap_or(false) {
                tracing::info!("suggest-connect: {key}");
                if let Some(u) = app.install_url.clone() {
                    c.connect.suggested.lock().unwrap().insert(key.clone(), u);
                }
                c.emit(json!({"type": "suggest_connect", "key": sg.key, "title": sg.title, "app_hint": sg.app_hint}));
            }
        });
    }

    pub async fn suggest_answer(core: &Arc<Core>, key: &str, answer: &str) -> anyhow::Result<()> {
        let a = SuggestAnswer::parse(answer).ok_or_else(|| anyhow::anyhow!("unknown answer"))?;
        let store = core.connect.store().ok_or_else(|| anyhow::anyhow!("no connectors store"))?;
        let k = key.to_owned();
        tokio::task::spawn_blocking(move || store.answer(&k, a)).await??;
        if a == SuggestAnswer::Connect {
            let url = core.connect.suggested.lock().unwrap().get(key).cloned();
            match url.filter(|u| u.starts_with("https://")) {
                Some(u) => {
                    let _ = std::process::Command::new("/usr/bin/open").arg(u).spawn();
                }
                None => crate::overlay::open_settings(&core.app),
            }
        }
        Ok(())
    }

    // ---- browser (C4) ----------------------------------------------------------------------

    pub fn browser_status(&self) -> Value {
        match self.bridge() {
            Some(b) => {
                let s = b.status();
                let (name, version) = split_browser(s.browser.as_deref());
                json!({"connected": s.connected, "browser": name, "browser_version": version, "ext_version": s.ext_version, "port": s.port,
                       "extension_path": resources_dir().map(|r| r.join("browser-extension"))})
            }
            None => json!({"connected": false, "error": self.bridge_error.lock().unwrap().clone().unwrap_or_else(|| "The browser bridge is starting…".into())}),
        }
    }

    /// Open example.com in a "Kite test" tab group, read its heading, close it.
    pub async fn browser_test(&self) -> anyhow::Result<Value> {
        let b = self.bridge().ok_or_else(|| anyhow::anyhow!("The browser bridge isn't running."))?;
        if !b.status().connected {
            anyhow::bail!("The extension isn't connected.");
        }
        let t = Instant::now();
        let session = "kite-settings-test";
        let nav = b.call(session, "navigate", json!({"url": "https://example.com/", "group_title": "Kite test"}), Duration::from_secs(45)).await;
        let snap = match nav {
            Ok(_) => b.call(session, "snapshot", json!({"max_chars": 2000}), Duration::from_secs(30)).await,
            Err(e) => Err(e),
        };
        let _ = b.call(session, "close_session", json!({}), Duration::from_secs(15)).await;
        let snap = snap.map_err(|e| anyhow::anyhow!("{e}"))?;
        let title = snap.get("title").and_then(Value::as_str).unwrap_or("").to_owned();
        Ok(json!({"ok": true, "ms": t.elapsed().as_millis() as u64, "title": title}))
    }
}

/// Live browser status for the Browser page: an event whenever the extension connects or
/// disconnects (a cheap in-memory check every 2 s).
fn watch_bridge(core: Arc<Core>) {
    if core.connect.watching.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let mut last: Option<bool> = None;
        loop {
            let st = core.connect.browser_status();
            let on = st["connected"].as_bool().unwrap_or(false);
            if last != Some(on) {
                if last.is_some() {
                    tracing::info!("browser extension {}", if on { "connected" } else { "disconnected" });
                }
                core.broadcast(json!({"type": "browser_status", "status": st}));
                last = Some(on);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

fn split_browser(b: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(b) = b.map(str::trim).filter(|b| !b.is_empty()) else { return (None, None) };
    match b.rsplit_once(' ') {
        Some((n, v)) if v.chars().next().is_some_and(|c| c.is_ascii_digit()) => (Some(n.to_owned()), Some(v.to_owned())),
        _ => match b.split_once('/') {
            Some((n, v)) => (Some(n.to_owned()), Some(v.to_owned())),
            None => (Some(b.to_owned()), None),
        },
    }
}

/// Keep linked apps plus those Kite can suggest (the full catalog is ~5000 apps).
fn trim_apps(apps: Vec<AppInfo>) -> Vec<AppInfo> {
    let (hints, _) = connectors::catalog_hints();
    let probes: Vec<Suggest> = hints.iter().map(|h| Suggest { key: String::new(), title: String::new(), app_hint: Some((*h).to_owned()), plugin_hint: None, skill: None }).collect();
    let mut out: Vec<AppInfo> = apps
        .into_iter()
        .filter(|a| a.is_accessible || probes.iter().any(|p| p.matches_app_name(&a.name)))
        .map(|mut a| {
            a.description = a.description.map(|d| clip(&d, 160));
            a.app_metadata = None;
            a.labels = None;
            a
        })
        .collect();
    out.sort_by(|a, b| b.is_accessible.cmp(&a.is_accessible).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

/// Installed plugins plus the featured ones (not the whole 15k catalog).
fn trim_plugins(list: &codex_rpc::apps::PluginList) -> Vec<CachedPlugin> {
    let featured: std::collections::HashSet<&str> = list.featured_plugin_ids.iter().map(String::as_str).collect();
    let mut out: Vec<CachedPlugin> = Vec::new();
    for (m, p) in list.iter() {
        let keep = p.installed || featured.contains(p.id.as_str());
        if keep && p.availability != "DISABLED_BY_ADMIN" {
            out.push(CachedPlugin { summary: p.clone(), marketplace: m.name.clone(), marketplace_path: m.path.clone() });
        }
    }
    // Bundled system plugins (computer use, browser use…) aren't connectors: hide them.
    out.retain(|p| p.marketplace != "openai-bundled");
    out.sort_by(|a, b| a.summary.installed.cmp(&b.summary.installed).reverse().then_with(|| a.summary.display_name().cmp(b.summary.display_name())));
    // Every installed plugin, plus a few featured ones to try.
    let mut extra = 0;
    out.retain(|p| {
        if p.summary.installed {
            return true;
        }
        extra += 1;
        extra <= MAX_FEATURED
    });
    out
}

fn status_word(runtime: &str) -> &'static str {
    match runtime {
        "connected" => "connected",
        "starting" | "notStarted" => "starting",
        "failed" | "cancelled" => "failed",
        "authenticationRequired" => "failed",
        "disabled" => "disabled",
        _ => "unknown",
    }
}

fn shell_word(s: &str) -> String {
    if s.chars().all(|c| c.is_alphanumeric() || "-_./=:@~".contains(c)) && !s.is_empty() { s.to_owned() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

fn clip(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if t.len() < s.len() { format!("{t}…") } else { t }
}

/// The Add-server dialog's entry → a store entry (+ the bearer token, kept in the Keychain).
pub fn entry_from_ui(v: &Value) -> anyhow::Result<(McpEntry, Option<String>)> {
    let name = v.get("name").and_then(Value::as_str).unwrap_or("").trim().to_owned();
    if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        anyhow::bail!("Use a short name with letters, numbers, - or _.");
    }
    let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let strmap = |k: &str| -> std::collections::BTreeMap<String, String> {
        v.get(k).and_then(Value::as_object).map(|m| m.iter().filter_map(|(a, b)| b.as_str().map(|b| (a.clone(), b.to_owned()))).collect()).unwrap_or_default()
    };
    let transport = v.get("transport").or_else(|| v.get("kind")).and_then(Value::as_str).unwrap_or("stdio");
    let (kind, token) = match transport {
        "stdio" => {
            let command = v.get("command").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            if command.is_empty() {
                anyhow::bail!("Enter the command that starts the server.");
            }
            let args: Vec<String> = v.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            (McpKind::Stdio { command, args, env: strmap("env"), cwd: None }, None)
        }
        "http" => {
            let url = v.get("url").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            connectors::validate_url(&url)?;
            let token = v.get("bearer_token").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
            let auth = if token.is_some() { HttpAuth::Token } else { HttpAuth::None };
            (McpKind::Http { url, headers: strmap("headers"), auth }, token)
        }
        other => anyhow::bail!("Unknown server type {other:?}."),
    };
    // Secret-looking env / header values are moved to the Keychain by the store.
    Ok((McpEntry { name, kind, enabled, startup_timeout_sec: None, tool_timeout_sec: None, secret_keys: Default::default() }, token))
}

/// Kite's MCP entries as a `config.mcp_servers` table. Tokens go inline as an
/// `Authorization` header (so Codex never needs a respawn with secret env vars); that table
/// only travels in `thread/start` requests, which are never logged.
async fn kite_mcp_config(me: &Connect) -> Map<String, Value> {
    let Some(store) = me.store() else { return Map::new() };
    tokio::task::spawn_blocking(move || store.to_codex_mcp_config_inline()).await.ok().and_then(|r| r.map_err(|e| tracing::warn!("mcp config: {e:#}")).ok()).unwrap_or_default()
}

/// Rebuild the agent config (settings + Kite's MCP servers + skills) for jobs started from now.
pub async fn refresh_agent_cfg(core: &Arc<Core>) {
    let mut cfg = crate::agency::base_cfg(&core.settings());
    cfg.mcp_servers = kite_mcp_config(&core.connect).await;
    cfg.skills_roots = tokio::task::spawn_blocking(skills_roots).await.unwrap_or_default();
    tracing::info!("agents: config ({} Kite MCP servers, {} skill roots, model {})", cfg.mcp_servers.len(), cfg.skills_roots.len(), cfg.model);
    core.agency.mgr.set_cfg(cfg);
}

// ---- next meeting (C5) ----------------------------------------------------------------------

/// Every 5 minutes: the next Calendar event starting within 15 minutes (read-only AppleScript;
/// only while Calendar is already open, so Kite never launches it). If macOS refuses
/// Automation, stop for good and show a hint on the Connectors page.
fn meeting_loop(core: Arc<Core>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            if core.settings().meeting_card && !core.connect.cal.lock().unwrap().denied {
                check_meeting(&core).await;
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}

const MEETING_SCRIPT: &str = r#"if application "Calendar" is not running then return "not-running"
set nowD to current date
set endD to nowD + (15 * minutes)
set out to ""
tell application "Calendar"
	repeat with c in calendars
		try
			set evs to (every event of c whose start date ≥ nowD and start date ≤ endD)
			repeat with e in evs
				set loc to ""
				set u to ""
				set d to ""
				try
					set loc to location of e
				end try
				try
					set u to url of e
				end try
				try
					set d to description of e
				end try
				if loc is missing value then set loc to ""
				if u is missing value then set u to ""
				if d is missing value then set d to ""
				set secs to ((start date of e) - nowD)
				set out to out & secs & tab & (summary of e) & tab & loc & " " & u & " " & d & linefeed
			end repeat
		end try
	end repeat
end tell
return out"#;

pub async fn check_meeting(core: &Arc<Core>) -> Value {
    let r = tokio::task::spawn_blocking(|| drive::run_applescript(MEETING_SCRIPT, 8000)).await;
    let out = match r {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            let msg = e.to_string();
            if msg.contains("-1743") || msg.to_lowercase().contains("not authorized") || msg.contains("-1744") {
                tracing::info!("meeting card: Calendar automation not allowed; not asking again");
                core.connect.cal.lock().unwrap().denied = true;
                core.broadcast(json!({"type": "connectors_changed"}));
            } else {
                tracing::debug!("meeting card: {msg}");
            }
            return json!({"error": clip(&msg, 200)});
        }
        Err(e) => return json!({"error": e.to_string()}),
    };
    if out.trim() == "not-running" {
        return json!({"skipped": "Calendar isn't open"});
    }
    let next = parse_meetings(&out);
    let ev = match &next {
        Some((secs, title, url)) => {
            let starts = now_ms() + secs * 1000;
            json!({"type": "meeting", "title": title, "starts_at": starts, "join_url": url})
        }
        None => json!({"type": "meeting"}),
    };
    let changed = {
        let mut cal = core.connect.cal.lock().unwrap();
        let same = cal.last.as_ref().map(|l| (l.get("title").cloned(), l.get("join_url").cloned())) == next.as_ref().map(|_| (ev.get("title").cloned(), ev.get("join_url").cloned()));
        cal.last = next.as_ref().map(|_| ev.clone());
        !same
    };
    if changed {
        core.emit(ev.clone());
    }
    ev
}

/// Lines `seconds<TAB>title<TAB>location url notes` → the soonest (seconds, title, join URL).
fn parse_meetings(out: &str) -> Option<(i64, String, Option<String>)> {
    out.lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            let secs: f64 = p.next()?.trim().replace(',', ".").parse().ok()?;
            let title = p.next()?.trim().to_owned();
            let rest = p.next().unwrap_or("");
            Some((secs as i64, title, meeting_url(rest)))
        })
        .min_by_key(|m| m.0)
}

/// A meeting link in free text (Zoom, Meet, Teams, Webex, Whereby…, else the first https URL).
pub fn meeting_url(text: &str) -> Option<String> {
    let urls: Vec<String> = text
        .split(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"' || c == '(' || c == ')')
        .filter(|w| w.starts_with("https://"))
        .map(|w| w.trim_end_matches(['.', ',', ';']).to_owned())
        .collect();
    const KNOWN: &[&str] = &["zoom.us/", "meet.google.com/", "teams.microsoft.com/", "teams.live.com/", "webex.com/", "whereby.com/", "around.co/", "facetime.apple.com/"];
    urls.iter().find(|u| KNOWN.iter().any(|k| u.contains(k))).cloned().or_else(|| urls.first().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meeting_links() {
        assert_eq!(meeting_url("Room 4 https://acme.zoom.us/j/123?pwd=x. see you").as_deref(), Some("https://acme.zoom.us/j/123?pwd=x"));
        assert_eq!(meeting_url("https://example.com/agenda https://meet.google.com/abc-defg-hij").as_deref(), Some("https://meet.google.com/abc-defg-hij"));
        assert_eq!(meeting_url("no link here http://insecure.example").as_deref(), None);
        let m = parse_meetings("600\tStandup\tZoom https://zoom.us/j/1 \n120\tSync\t  \n").unwrap();
        assert_eq!((m.0, m.1.as_str(), m.2), (120, "Sync", None));
        assert!(parse_meetings("").is_none());
    }

    #[test]
    fn ui_entries() {
        let (e, t) = entry_from_ui(&json!({"name": "echo", "transport": "stdio", "command": "python3", "args": ["-u", "/tmp/echo.py"], "env": {"A": "1"}})).unwrap();
        assert_eq!(e.kind_str(), "stdio");
        assert!(t.is_none());
        let (e, t) = entry_from_ui(&json!({"name": "s", "transport": "http", "url": "https://mcp.example.com/mcp", "headers": {"X": "y"}, "bearer_token": "tok"})).unwrap();
        assert!(matches!(e.kind, McpKind::Http { auth: HttpAuth::Token, .. }));
        assert_eq!(t.as_deref(), Some("tok"));
        assert!(entry_from_ui(&json!({"name": "bad name", "command": "x"})).is_err());
        assert!(entry_from_ui(&json!({"name": "h", "transport": "http", "url": "http://example.com"})).is_err());
    }

    #[test]
    fn trims_the_catalog() {
        let app = |id: &str, name: &str, linked: bool| AppInfo { id: id.into(), name: name.into(), is_accessible: linked, is_enabled: true, ..Default::default() };
        let kept = trim_apps(vec![app("1", "Zebra Quiz", false), app("2", "Gmail", true), app("3", "Notion", false), app("4", "Pets", true)]);
        let names: Vec<&str> = kept.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["Gmail", "Pets", "Notion"]);
    }

    #[test]
    fn browser_names() {
        assert_eq!(split_browser(Some("Chrome 131.0.1")), (Some("Chrome".into()), Some("131.0.1".into())));
        assert_eq!(split_browser(Some("Chromium")), (Some("Chromium".into()), None));
        assert_eq!(split_browser(None), (None, None));
    }
}
