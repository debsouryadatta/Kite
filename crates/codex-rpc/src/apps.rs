//! Codex app-server wrappers for apps (ChatGPT connectors), plugins, MCP servers and skills.
//! Owned by WS6. Shapes are checked against the generated app-server TypeScript (codex-cli
//! 0.172.0, `v2/`), and every response struct is tolerant: unknown fields are ignored and
//! missing fields fall back to defaults, so a newer server never breaks decoding.
//!
//! Notes from the live server (0.172.0, ChatGPT sign-in):
//! - `app/list` / `app/read` are marked EXPERIMENTAL; they need `capabilities.experimentalApi`
//!   at `initialize` (which [`CodexClient::spawn`] always sends). Without it the server answers
//!   "`<method>` requires experimentalApi capability". The rest are stable v2 methods.
//! - `app/list` can take ~60 s and sometimes fails server-side with "Failed to send request",
//!   while still publishing the list as an `app/list/updated` notification. [`CodexClient::apps_list`]
//!   uses a long timeout and falls back to that notification.
//! - An unknown method comes back as `-32600 Invalid request: unknown variant ...` (not -32601).
//!   Use [`is_unsupported`] to treat both as "this Codex is too old / lacks the feature".
//! - Thread-scoped MCP servers (from `thread/start` `config.mcp_servers`) are only visible to
//!   `mcpServerStatus/list`, `mcpServer/oauth/login` and `mcpServer/tool/call` when the same
//!   `threadId` is passed. Without it the server says "No MCP server named '<x>' found."

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;

use crate::client::{CodexClient, Notification, RpcError};

/// `app/list` is slow (directory fetch); the server itself gives up after about 60 s.
const APP_LIST_TIMEOUT: Duration = Duration::from_secs(150);
/// `plugin/list` returns the whole remote catalog (15k+ entries observed) and can be slow.
const PLUGIN_LIST_TIMEOUT: Duration = Duration::from_secs(180);
const PLUGIN_INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
const MCP_STATUS_TIMEOUT: Duration = Duration::from_secs(90);
const MCP_OAUTH_TIMEOUT: Duration = Duration::from_secs(60);
const MCP_TOOL_TIMEOUT: Duration = Duration::from_secs(300);
const SKILLS_TIMEOUT: Duration = Duration::from_secs(60);
/// Safety stop for cursor loops (the live app directory was ~5k entries = 51 pages of 100).
const MAX_PAGES: usize = 500;

// ---- errors ---------------------------------------------------------------------------------

/// True when the error means "this server doesn't offer that method or feature": the method is
/// unknown (`-32601`, or `-32600 ... unknown variant`), it needs the experimental API, or the
/// feature is switched off. Callers can then hide the UI instead of showing an error.
pub fn is_unsupported(e: &RpcError) -> bool {
    match e {
        RpcError::Server { code, message, .. } => {
            let m = message.to_ascii_lowercase();
            *code == -32601
                || (*code == -32600 && m.contains("unknown variant"))
                || m.contains("method not found")
                || m.contains("requires experimentalapi")
                || m.contains("experimentalapi capability")
                || m.contains("feature is disabled")
        }
        _ => false,
    }
}

fn decode<T: DeserializeOwned>(method: &str, v: Value) -> Result<T, RpcError> {
    serde_json::from_value(v).map_err(|e| {
        RpcError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("bad `{method}` response: {e}")))
    })
}

fn invalid_input(msg: String) -> RpcError {
    RpcError::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))
}

// ---- apps (ChatGPT connectors) -----------------------------------------------------------

/// One entry of `app/list` (`v2/AppInfo.ts`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub logo_url: Option<String>,
    pub logo_url_dark: Option<String>,
    pub distribution_channel: Option<String>,
    pub branding: Option<AppBranding>,
    /// Raw `appMetadata` (categories, developer, review…), kept untyped.
    pub app_metadata: Option<Value>,
    pub labels: Option<Value>,
    /// Where the user connects (links) this app in the browser. Open it with the system browser;
    /// after linking, the server publishes `app/list/updated` and `isAccessible` turns true.
    pub install_url: Option<String>,
    /// True once the user's account has linked this app (it can be used).
    pub is_accessible: bool,
    /// False when `[apps.<id>] enabled = false` in config (or a thread override).
    pub is_enabled: bool,
    pub plugin_display_names: Vec<String>,
}

impl AppInfo {
    /// Linked to the account and not switched off.
    pub fn is_connected(&self) -> bool {
        self.is_accessible && self.is_enabled
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppBranding {
    pub category: Option<String>,
    pub developer: Option<String>,
    pub website: Option<String>,
    pub is_discoverable_app: bool,
}

/// One entry of `app/installed` (`v2/InstalledApp.ts`): the runtime view of linked connectors.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InstalledApp {
    pub id: String,
    /// Best-effort display name from the runtime tool catalog.
    pub runtime_name: Option<String>,
    /// Effective enabled state (global + thread config).
    pub enabled: bool,
    /// Enabled and has at least one model-visible tool.
    pub callable: bool,
}

#[derive(Debug, Clone)]
pub struct AppsListOptions {
    /// Page size (`limit`); the server picks a default when `None`.
    pub page_size: Option<u32>,
    /// Evaluate feature gating against this loaded thread's config.
    pub thread_id: Option<String>,
    /// Bypass the server's app caches.
    pub force_refetch: bool,
    /// When the request fails, how long to wait for an `app/list/updated` notification.
    pub fallback_wait: Duration,
}

impl Default for AppsListOptions {
    fn default() -> Self {
        Self { page_size: Some(100), thread_id: None, force_refetch: false, fallback_wait: Duration::from_secs(20) }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Page<T> {
    data: Vec<T>,
    next_cursor: Option<String>,
}

/// Parse an `app/list/updated` notification (EXPERIMENTAL; carries the full list).
pub fn parse_app_list_updated(n: &Notification) -> Option<Vec<AppInfo>> {
    if n.method != "app/list/updated" {
        return None;
    }
    let data = n.params.get("data")?.clone();
    serde_json::from_value(data).ok()
}

async fn wait_app_list_updated(rx: &mut broadcast::Receiver<Notification>, wait: Duration) -> Option<Vec<AppInfo>> {
    let deadline = tokio::time::Instant::now() + wait;
    let mut latest: Option<Vec<AppInfo>> = None;
    loop {
        // Once one list is found, only drain what is already buffered (keep the newest);
        // until then, block up to the deadline.
        let n = if latest.is_some() {
            match rx.try_recv() {
                Ok(n) => n,
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => return latest,
            }
        } else {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(n)) => n,
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => return None,
            }
        };
        if n.method == "kite/server_exited" {
            return latest;
        }
        if let Some(apps) = parse_app_list_updated(&n) {
            latest = Some(apps);
        }
    }
}

// ---- plugins ----------------------------------------------------------------------------

/// `plugin/list` response (`v2/PluginListResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginList {
    pub marketplaces: Vec<PluginMarketplace>,
    pub marketplace_load_errors: Vec<Value>,
    pub featured_plugin_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginMarketplace {
    pub name: String,
    /// Local marketplace file; `None` for remote-only catalogs (e.g. `openai-curated-remote`).
    pub path: Option<PathBuf>,
    pub interface: Option<Value>,
    pub plugins: Vec<PluginSummary>,
}

/// `v2/PluginSummary.ts`. Enum-like fields stay strings so new variants decode.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginSummary {
    /// `<name>@<marketplace>`, e.g. `gmail@openai-curated-remote`.
    pub id: String,
    pub remote_plugin_id: Option<String>,
    pub version: Option<String>,
    pub local_version: Option<String>,
    pub name: String,
    pub source: Value,
    pub installed: bool,
    pub installed_at: Option<i64>,
    pub enabled: bool,
    /// `NOT_AVAILABLE` | `AVAILABLE` | `INSTALLED_BY_DEFAULT`.
    pub install_policy: String,
    /// `ON_INSTALL` | `ON_USE`.
    pub auth_policy: String,
    /// `AVAILABLE` | `DISABLED_BY_ADMIN`.
    pub availability: String,
    pub disabled_reason: Option<Value>,
    pub interface: Option<PluginInterface>,
    pub keywords: Vec<String>,
}

impl PluginSummary {
    pub fn display_name(&self) -> &str {
        self.interface.as_ref().and_then(|i| i.display_name.as_deref()).filter(|s| !s.is_empty()).unwrap_or(&self.name)
    }
    pub fn can_install(&self) -> bool {
        !self.installed && self.availability == "AVAILABLE" && self.install_policy != "NOT_AVAILABLE"
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginInterface {
    pub display_name: Option<String>,
    pub short_description: Option<String>,
    pub developer_name: Option<String>,
    pub category: Option<String>,
    pub capabilities: Vec<String>,
    pub website_url: Option<String>,
    pub logo_url: Option<String>,
}

impl PluginList {
    pub fn plugin_count(&self) -> usize {
        self.marketplaces.iter().map(|m| m.plugins.len()).sum()
    }
    pub fn iter(&self) -> impl Iterator<Item = (&PluginMarketplace, &PluginSummary)> {
        self.marketplaces.iter().flat_map(|m| m.plugins.iter().map(move |p| (m, p)))
    }
    pub fn find(&self, id: &str) -> Option<(&PluginMarketplace, &PluginSummary)> {
        self.iter().find(|(_, p)| p.id == id)
    }
    /// The `plugin/install` target for a plugin id from this list.
    pub fn install_ref(&self, id: &str) -> Option<PluginRef> {
        self.find(id).map(|(m, p)| PluginRef::new(m, p))
    }
}

/// What `plugin/install` needs: the plugin's `name` plus where its marketplace lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRef {
    pub plugin_name: String,
    pub marketplace_path: Option<PathBuf>,
    pub remote_marketplace_name: Option<String>,
}

impl PluginRef {
    pub fn new(m: &PluginMarketplace, p: &PluginSummary) -> Self {
        match &m.path {
            Some(path) => Self { plugin_name: p.name.clone(), marketplace_path: Some(path.clone()), remote_marketplace_name: None },
            None => Self { plugin_name: p.name.clone(), marketplace_path: None, remote_marketplace_name: Some(m.name.clone()) },
        }
    }
    fn to_params(&self) -> Value {
        let mut p = json!({ "pluginName": self.plugin_name });
        if let Some(path) = &self.marketplace_path {
            p["marketplacePath"] = json!(path.to_string_lossy());
        }
        if let Some(r) = &self.remote_marketplace_name {
            p["remoteMarketplaceName"] = json!(r);
        }
        p
    }
}

#[derive(Debug, Clone, Default)]
pub struct PluginListOptions {
    /// Working dirs for repo marketplaces (must be absolute).
    pub cwds: Vec<PathBuf>,
    /// `local` | `vertical` | `workspace-directory` | `shared-with-me` | `created-by-me-remote`.
    /// Empty = server default (local marketplaces plus the default remote catalog).
    pub marketplace_kinds: Vec<String>,
    pub force_refetch: bool,
}

/// `plugin/install` response (`v2/PluginInstallResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginInstallResult {
    pub auth_policy: String,
    /// Apps the user still has to link; open each `install_url` in the browser.
    pub apps_needing_auth: Vec<AppSummary>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSummary {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub install_url: Option<String>,
    pub category: Option<String>,
}

// ---- MCP --------------------------------------------------------------------------------

/// One entry of `mcpServerStatus/list` (`v2/McpServerStatus.ts`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpStatus {
    pub name: String,
    pub environment_id: Option<String>,
    /// `notStarted` | `starting` | `connected` | `authenticationRequired` | `failed` |
    /// `cancelled` | `disabled`; `None` without a thread runtime.
    pub runtime_status: Option<String>,
    pub plugin_id: Option<String>,
    pub http_origin: Option<String>,
    pub server_info: Option<Value>,
    /// Tool name → MCP `Tool` JSON.
    pub tools: BTreeMap<String, Value>,
    pub tools_error: Option<String>,
    /// `unknown` | `unsupported` | `notLoggedIn` | `bearerToken` | `oAuth`.
    pub auth_status: String,
}

impl McpStatus {
    pub fn tool_names(&self) -> Vec<&str> {
        self.tools.keys().map(String::as_str).collect()
    }
    pub fn needs_login(&self) -> bool {
        self.auth_status == "notLoggedIn" || self.runtime_status.as_deref() == Some("authenticationRequired")
    }
}

#[derive(Debug, Clone, Default)]
pub struct McpStatusOptions {
    /// Needed to see thread-scoped servers (Kite's own entries) and live `runtimeStatus`.
    pub thread_id: Option<String>,
    pub server_name: Option<String>,
    /// `false` (default) asks for `toolsAndAuthOnly`, which skips resources and is faster.
    pub full_detail: bool,
}

/// `mcpServer/oauth/login` response. Open `authorization_url` in the browser; completion
/// arrives as `mcpServer/oauthLogin/completed` (see [`parse_oauth_completed`]).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OauthLogin {
    pub authorization_url: String,
    pub login_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OauthCompleted {
    pub name: String,
    pub thread_id: Option<String>,
    pub login_id: Option<String>,
    pub success: bool,
    pub error: Option<String>,
}

pub fn parse_oauth_completed(n: &Notification) -> Option<OauthCompleted> {
    if n.method != "mcpServer/oauthLogin/completed" {
        return None;
    }
    serde_json::from_value(n.params.clone()).ok()
}

/// `mcpServer/tool/call` response (`v2/McpServerToolCallResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolCallResult {
    pub content: Vec<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
    #[serde(rename = "_meta")]
    pub meta: Option<Value>,
}

impl ToolCallResult {
    /// Concatenated `text` content items.
    pub fn text(&self) -> String {
        let parts: Vec<&str> = self
            .content
            .iter()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect();
        parts.join("\n")
    }
}

// ---- skills -----------------------------------------------------------------------------

/// One `skills/list` entry per cwd (`v2/SkillsListEntry.ts`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillsListEntry {
    pub cwd: String,
    pub skills: Vec<SkillMetadata>,
    pub errors: Vec<SkillError>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillMetadata {
    pub name: String,
    pub description: String,
    pub short_description: Option<String>,
    pub interface: Option<Value>,
    /// Path of the SKILL.md.
    pub path: String,
    /// `user` | `repo` | `system` | `admin`.
    pub scope: String,
    pub enabled: bool,
    pub plugin_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillError {
    pub path: String,
    pub message: String,
}

// ---- config -----------------------------------------------------------------------------

/// `config/read` response. `config` is the effective config as JSON (keys as in config.toml).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigRead {
    pub config: Value,
    pub origins: Value,
    pub layers: Option<Value>,
}

impl ConfigRead {
    /// Names of MCP servers in the user's effective config (never their settings or secrets).
    pub fn mcp_server_names(&self) -> Vec<String> {
        self.config.get("mcp_servers").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default()
    }
}

// ---- client methods ---------------------------------------------------------------------

impl CodexClient {
    /// Every app (connector) the account can see, across all pages (`app/list`, EXPERIMENTAL).
    pub async fn apps_list(&self) -> Result<Vec<AppInfo>, RpcError> {
        self.apps_list_with(&AppsListOptions::default()).await
    }

    pub async fn apps_list_with(&self, opts: &AppsListOptions) -> Result<Vec<AppInfo>, RpcError> {
        // Subscribe first so an `app/list/updated` published during a slow request is kept.
        let mut rx = self.subscribe();
        let mut out: Vec<AppInfo> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        for _ in 0..MAX_PAGES {
            let mut p = json!({});
            if let Some(n) = opts.page_size {
                p["limit"] = json!(n);
            }
            if let Some(c) = &cursor {
                p["cursor"] = json!(c);
            }
            if let Some(t) = &opts.thread_id {
                p["threadId"] = json!(t);
            }
            if opts.force_refetch && cursor.is_none() {
                p["forceRefetch"] = json!(true);
            }
            match self.request_timeout("app/list", p, APP_LIST_TIMEOUT).await {
                Ok(v) => {
                    let page: Page<AppInfo> = decode("app/list", v)?;
                    out.extend(page.data);
                    match page.next_cursor {
                        Some(c) if !c.is_empty() && seen.insert(c.clone()) => cursor = Some(c),
                        _ => return Ok(out),
                    }
                }
                Err(e) if !matches!(e, RpcError::Closed) && !is_unsupported(&e) => {
                    // Observed on 0.172: the directory fetch times out server-side after ~60 s
                    // ("Failed to send request") while the full list still arrives as
                    // `app/list/updated`. A partial page set is never returned as complete.
                    tracing::warn!("app/list failed ({e}); waiting for app/list/updated");
                    return match wait_app_list_updated(&mut rx, opts.fallback_wait).await {
                        Some(apps) => Ok(apps),
                        None => Err(e),
                    };
                }
                Err(e) => return Err(e),
            }
        }
        tracing::warn!("app/list: stopped after {MAX_PAGES} pages");
        Ok(out)
    }

    /// Linked connectors as the runtime sees them (`app/installed`). Pass a thread id to get
    /// that thread's effective `enabled`/`callable` (after its `apps` / `features` overrides).
    pub async fn apps_installed(&self, thread_id: Option<&str>) -> Result<Vec<InstalledApp>, RpcError> {
        let mut p = json!({});
        if let Some(t) = thread_id {
            p["threadId"] = json!(t);
        }
        let v = self.request_timeout("app/installed", p, APP_LIST_TIMEOUT).await?;
        Ok(v.get("apps").cloned().map(|a| decode("app/installed", a)).transpose()?.unwrap_or_default())
    }

    /// `plugin/list` with the server defaults (local marketplaces + the default remote catalog).
    pub async fn plugins_list(&self) -> Result<PluginList, RpcError> {
        self.plugins_list_with(&PluginListOptions::default()).await
    }

    pub async fn plugins_list_with(&self, opts: &PluginListOptions) -> Result<PluginList, RpcError> {
        let mut p = json!({});
        if !opts.cwds.is_empty() {
            p["cwds"] = json!(abs_paths(&opts.cwds)?);
        }
        if !opts.marketplace_kinds.is_empty() {
            p["marketplaceKinds"] = json!(opts.marketplace_kinds);
        }
        if opts.force_refetch {
            p["forceRefetch"] = json!(true);
        }
        let v = self.request_timeout("plugin/list", p, PLUGIN_LIST_TIMEOUT).await?;
        decode("plugin/list", v)
    }

    /// Install a plugin (`plugin/install`). This changes the user's Codex setup, so only call it
    /// after the user asked. Apps it still needs linked come back in `apps_needing_auth`.
    pub async fn plugin_install(&self, target: &PluginRef) -> Result<PluginInstallResult, RpcError> {
        if target.plugin_name.trim().is_empty() {
            return Err(invalid_input("plugin name is empty".into()));
        }
        if let Some(p) = &target.marketplace_path
            && !p.is_absolute()
        {
            return Err(invalid_input(format!("marketplace path must be absolute: {}", p.display())));
        }
        let v = self.request_timeout("plugin/install", target.to_params(), PLUGIN_INSTALL_TIMEOUT).await?;
        decode("plugin/install", v)
    }

    /// MCP servers and their auth/tool state (`mcpServerStatus/list`, all pages). Without a thread
    /// this lists the user's configured servers (and `codex_apps`), with `runtime_status: None`.
    pub async fn mcp_status(&self, thread_id: Option<&str>) -> Result<Vec<McpStatus>, RpcError> {
        self.mcp_status_with(&McpStatusOptions { thread_id: thread_id.map(str::to_owned), ..Default::default() }).await
    }

    pub async fn mcp_status_with(&self, opts: &McpStatusOptions) -> Result<Vec<McpStatus>, RpcError> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        for _ in 0..MAX_PAGES {
            let mut p = json!({ "detail": if opts.full_detail { "full" } else { "toolsAndAuthOnly" } });
            if let Some(t) = &opts.thread_id {
                p["threadId"] = json!(t);
            }
            if let Some(s) = &opts.server_name {
                p["serverName"] = json!(s);
            }
            if let Some(c) = &cursor {
                p["cursor"] = json!(c);
            }
            let v = self.request_timeout("mcpServerStatus/list", p, MCP_STATUS_TIMEOUT).await?;
            let page: Page<McpStatus> = decode("mcpServerStatus/list", v)?;
            out.extend(page.data);
            match page.next_cursor {
                Some(c) if !c.is_empty() && seen.insert(c.clone()) => cursor = Some(c),
                _ => return Ok(out),
            }
        }
        Ok(out)
    }

    /// Start an OAuth login for an HTTP MCP server and return the URL to open in the browser.
    /// For Kite's own (thread-scoped) servers pass the thread that carries their config.
    pub async fn mcp_oauth_login(&self, name: &str, thread_id: Option<&str>) -> Result<OauthLogin, RpcError> {
        let mut p = json!({ "name": name });
        if let Some(t) = thread_id {
            p["threadId"] = json!(t);
        }
        let v = self.request_timeout("mcpServer/oauth/login", p, MCP_OAUTH_TIMEOUT).await?;
        let login: OauthLogin = decode("mcpServer/oauth/login", v)?;
        if login.authorization_url.is_empty() {
            return Err(invalid_input("server returned no authorization URL".into()));
        }
        Ok(login)
    }

    /// Re-read MCP server config from disk (`config/mcpServer/reload`, no params).
    pub async fn mcp_reload(&self) -> Result<(), RpcError> {
        self.request("config/mcpServer/reload", Value::Null).await.map(|_| ())
    }

    /// Skills visible for the given working dirs (empty = the server's cwd).
    pub async fn skills_list(&self, cwds: &[PathBuf], force_reload: bool) -> Result<Vec<SkillsListEntry>, RpcError> {
        let mut p = json!({});
        if !cwds.is_empty() {
            p["cwds"] = json!(cwds.iter().map(|c| c.to_string_lossy().into_owned()).collect::<Vec<_>>());
        }
        if force_reload {
            p["forceReload"] = json!(true);
        }
        let v = self.request_timeout("skills/list", p, SKILLS_TIMEOUT).await?;
        Ok(v.get("data").cloned().map(|d| decode("skills/list", d)).transpose()?.unwrap_or_default())
    }

    /// Replace the extra skill roots for this app-server process (`skills/extraRoots/set`).
    /// Paths must be absolute. Not persisted: call again after every (re)spawn.
    pub async fn skills_extra_roots(&self, roots: &[PathBuf]) -> Result<(), RpcError> {
        let roots = abs_paths(roots)?;
        self.request_timeout("skills/extraRoots/set", json!({ "extraRoots": roots }), SKILLS_TIMEOUT).await.map(|_| ())
    }

    /// Call one MCP tool directly, without a model turn (`mcpServer/tool/call`). The server
    /// requires a loaded thread; its MCP config decides which servers exist.
    pub async fn mcp_tool_call(&self, thread_id: &str, server: &str, tool: &str, args: Value) -> Result<ToolCallResult, RpcError> {
        let mut p = json!({ "threadId": thread_id, "server": server, "tool": tool });
        if !args.is_null() {
            p["arguments"] = args;
        }
        let v = self.request_timeout("mcpServer/tool/call", p, MCP_TOOL_TIMEOUT).await?;
        decode("mcpServer/tool/call", v)
    }

    /// `config/read` with options (the plain [`CodexClient::config`] returns just `config`).
    pub async fn config_read(&self, cwd: Option<&Path>, include_layers: bool) -> Result<ConfigRead, RpcError> {
        let mut p = json!({});
        if let Some(c) = cwd {
            p["cwd"] = json!(c.to_string_lossy());
        }
        if include_layers {
            p["includeLayers"] = json!(true);
        }
        let v = self.request("config/read", p).await?;
        decode("config/read", v)
    }

    /// Start an ephemeral, read-only, toolless thread that carries `mcp_servers` (e.g. Kite's
    /// connector entries) so their status, OAuth login and direct tool calls can be reached
    /// without a model turn. `apps` toggles the ChatGPT connectors (`features.apps`).
    /// Unsubscribe it with [`CodexClient::archive_or_forget`] when done.
    pub async fn start_mcp_thread(&self, cwd: &Path, mcp_servers: Map<String, Value>, apps: bool) -> Result<String, RpcError> {
        let p = json!({
            "ephemeral": true,
            "cwd": cwd.to_string_lossy(),
            "sandbox": "read-only",
            "approvalPolicy": "never",
            "config": {
                "mcp_servers": mcp_servers,
                "features": { "apps": apps, "shell_tool": false, "unified_exec": false, "view_image": false, "image_generation": false },
                "web_search": "disabled",
            }
        });
        let v = self.request("thread/start", p).await?;
        v.get("thread")
            .and_then(|t| t.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| invalid_input("thread/start returned no thread id".into()))
    }
}

fn abs_paths(paths: &[PathBuf]) -> Result<Vec<String>, RpcError> {
    paths
        .iter()
        .map(|p| {
            if p.is_absolute() {
                Ok(p.to_string_lossy().into_owned())
            } else {
                Err(invalid_input(format!("path must be absolute: {}", p.display())))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_tolerates_missing_and_unknown_fields() {
        let a: AppInfo = serde_json::from_value(json!({
            "id": "connector_x", "name": "X", "isAccessible": true, "isEnabled": true,
            "installUrl": "https://chatgpt.com/apps/x", "somethingNew": {"a": 1}
        }))
        .unwrap();
        assert_eq!(a.id, "connector_x");
        assert!(a.is_connected());
        assert_eq!(a.install_url.as_deref(), Some("https://chatgpt.com/apps/x"));
        assert!(a.plugin_display_names.is_empty());
        let empty: AppInfo = serde_json::from_value(json!({})).unwrap();
        assert!(!empty.is_connected());
    }

    #[test]
    fn plugin_ref_uses_path_or_remote_name() {
        let list: PluginList = serde_json::from_value(json!({
            "marketplaces": [
                {"name": "openai-bundled", "path": "/x/marketplace.json", "plugins": [{"id": "latex@openai-bundled", "name": "latex", "availability": "AVAILABLE", "installPolicy": "AVAILABLE"}]},
                {"name": "openai-curated-remote", "path": null, "plugins": [{"id": "gmail@openai-curated-remote", "name": "gmail", "installed": true}]}
            ],
            "featuredPluginIds": ["gmail@openai-curated-remote"]
        }))
        .unwrap();
        assert_eq!(list.plugin_count(), 2);
        let local = list.install_ref("latex@openai-bundled").unwrap();
        assert_eq!(local.to_params(), json!({"pluginName": "latex", "marketplacePath": "/x/marketplace.json"}));
        let remote = list.install_ref("gmail@openai-curated-remote").unwrap();
        assert_eq!(remote.to_params(), json!({"pluginName": "gmail", "remoteMarketplaceName": "openai-curated-remote"}));
        assert!(list.find("latex@openai-bundled").unwrap().1.can_install());
        assert!(!list.find("gmail@openai-curated-remote").unwrap().1.can_install());
        assert!(list.install_ref("nope").is_none());
    }

    #[test]
    fn unsupported_errors_are_recognised() {
        let e = |code, m: &str| RpcError::Server { code, message: m.into(), data: None };
        assert!(is_unsupported(&e(-32601, "x")));
        assert!(is_unsupported(&e(-32600, "Invalid request: unknown variant `app/list`, expected one of ...")));
        assert!(is_unsupported(&e(-32600, "app/list requires experimentalApi capability")));
        assert!(!is_unsupported(&e(-32603, "failed to list apps: Failed to send request")));
        assert!(!is_unsupported(&e(-32600, "No MCP server named 'x' found.")));
        assert!(!is_unsupported(&RpcError::Closed));
    }

    #[test]
    fn notifications_parse() {
        let n = Notification {
            method: "mcpServer/oauthLogin/completed".into(),
            params: json!({"name": "linear", "threadId": null, "loginId": "l1", "success": true}),
        };
        let c = parse_oauth_completed(&n).unwrap();
        assert!(c.success);
        assert_eq!(c.login_id.as_deref(), Some("l1"));
        let n = Notification { method: "app/list/updated".into(), params: json!({"data": [{"id": "a", "name": "A"}]}) };
        assert_eq!(parse_app_list_updated(&n).unwrap()[0].name, "A");
        assert!(parse_app_list_updated(&Notification { method: "x".into(), params: json!({}) }).is_none());
    }

    #[test]
    fn statuses_and_tool_results_decode() {
        let s: McpStatus = serde_json::from_value(json!({
            "name": "kite_echo", "runtimeStatus": "connected", "authStatus": "unsupported",
            "tools": {"echo": {"name": "echo"}}, "resources": [], "newField": 1
        }))
        .unwrap();
        assert_eq!(s.tool_names(), vec!["echo"]);
        assert!(!s.needs_login());
        let r: ToolCallResult = serde_json::from_value(json!({"content": [{"type": "text", "text": "hi"}, {"type": "image"}]})).unwrap();
        assert_eq!(r.text(), "hi");
        assert!(!r.is_error);
        let k: Vec<SkillsListEntry> = serde_json::from_value(json!([{"cwd": "/", "skills": [{"name": "gmail", "description": "d", "path": "/s/gmail/SKILL.md", "scope": "user", "enabled": true}]}])).unwrap();
        assert_eq!(k[0].skills[0].name, "gmail");
    }

    #[test]
    fn relative_paths_are_rejected() {
        assert!(abs_paths(&[PathBuf::from("skills")]).is_err());
        assert_eq!(abs_paths(&[PathBuf::from("/a/b")]).unwrap(), vec!["/a/b".to_string()]);
    }
}
