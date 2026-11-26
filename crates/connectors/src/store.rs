//! `<data>/connectors.json`: Kite's own MCP entries plus suggest-connect snoozes.
//!
//! - Writes are atomic (temp file in the same folder, fsync, rename) and the file is 0600.
//! - Bearer tokens never go in the JSON: they live in a [`SecretStore`] (the Keychain in the app).
//!   So do stdio `env` values and HTTP header values whose names look secret (`API_KEY`,
//!   `X-Api-Token`, `Cookie`…, see [`looks_secret`]): the JSON keeps the name with an empty
//!   value and the entry lists it in `secret_keys`.
//! - [`Store::to_codex_mcp_config`] builds the `config.mcp_servers` table for `thread/start`.
//!   Codex refuses inline `bearer_token` ("uses unsupported `bearer_token`; set
//!   `bearer_token_env_var`") and reads that variable from the **app-server's own environment**,
//!   so the app spawns Codex with [`Store::secret_env`] set. [`Store::to_codex_mcp_config_inline`]
//!   is the alternative that sends `Authorization` in `http_headers` instead (no respawn needed).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::secrets::{Keychain, SecretStore};

/// Prefix of the env var that carries a stored token to Codex (`bearer_token_env_var`).
pub const TOKEN_ENV_PREFIX: &str = "KITE_MCP_TOKEN_";
/// Names Codex uses for its own servers; a Kite entry must not shadow them.
pub const RESERVED_NAMES: &[&str] = &["codex_apps", "codex_app", "codex"];
pub const DAY_SECS: u64 = 86_400;
/// "Not now" on a suggest-connect card.
pub const SNOOZE_DAYS: u32 = 7;
/// After "Connect", don't suggest the same app again for a while.
pub const CONNECTED_QUIET_DAYS: u32 = 30;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpEntry {
    /// Codex server name: 1–64 of `A-Z a-z 0-9 _ -`. Tools appear as `mcp__<name>__<tool>`.
    pub name: String,
    #[serde(flatten)]
    pub kind: McpKind,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_timeout_sec: Option<u64>,
    /// `env:NAME` / `header:Name` keys whose values live in the Keychain (their JSON value
    /// is empty). Filled in by the store; anything sent in is recomputed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub secret_keys: BTreeSet<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum McpKind {
    /// A command on this Mac. `env` values whose names look secret go to the Keychain.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
    },
    /// A streamable-HTTP server. Header values whose names look secret go to the Keychain
    /// (no `Authorization`; use `auth`).
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default)]
        auth: HttpAuth,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HttpAuth {
    #[default]
    None,
    /// Bearer token kept in the Keychain (account = entry name).
    Token,
    /// Bearer token from an env var the user already exports to Codex.
    EnvVar { name: String },
    /// Codex runs the OAuth flow (`mcpServer/oauth/login`) and keeps the tokens.
    Oauth,
}

impl McpEntry {
    pub fn stdio(name: &str, command: &str, args: &[&str]) -> Self {
        Self {
            name: name.into(),
            kind: McpKind::Stdio { command: command.into(), args: args.iter().map(|s| s.to_string()).collect(), env: BTreeMap::new(), cwd: None },
            enabled: true,
            startup_timeout_sec: None,
            tool_timeout_sec: None,
            secret_keys: BTreeSet::new(),
        }
    }
    pub fn http(name: &str, url: &str, auth: HttpAuth) -> Self {
        Self {
            name: name.into(),
            kind: McpKind::Http { url: url.into(), headers: BTreeMap::new(), auth },
            enabled: true,
            startup_timeout_sec: None,
            tool_timeout_sec: None,
            secret_keys: BTreeSet::new(),
        }
    }
    pub fn kind_str(&self) -> &'static str {
        match self.kind {
            McpKind::Stdio { .. } => "stdio",
            McpKind::Http { .. } => "http",
        }
    }
    fn uses_token(&self) -> bool {
        matches!(&self.kind, McpKind::Http { auth: HttpAuth::Token, .. })
    }
}

/// The env var name that carries `name`'s stored token to Codex.
pub fn token_env_var(name: &str) -> String {
    let mut s = String::from(TOKEN_ENV_PREFIX);
    s.extend(name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }));
    s
}

/// Env var or header names whose values are secrets (kept in the Keychain, not the JSON):
/// anything with KEY, TOKEN, SECRET, PASSWORD/PASS/PWD, AUTH, CREDENTIAL, COOKIE, SESSION,
/// PRIVATE, BEARER or SIGNATURE in it (`OPENAI_API_KEY`, `X-Api-Token`, `Cookie`…).
pub fn looks_secret(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    if matches!(n.as_str(), "PATH" | "HOME" | "LANG" | "USER" | "SHELL" | "TERM") {
        return false;
    }
    const PARTS: &[&str] = &["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "PWD", "AUTH", "CREDENTIAL", "COOKIE", "SESSION", "PRIVATE", "BEARER", "SIGNATURE", "APIKEY"];
    let words: Vec<&str> = n.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    PARTS.iter().any(|p| n.contains(p)) || words.iter().any(|w| matches!(*w, "PASS" | "PAT" | "SID" | "CSRF" | "XSRF"))
}

/// Keychain account for one secret env/header value of an entry (`name/env:KEY`). Entry
/// names never contain `/`, so this can't clash with the bearer-token account (`name`).
fn secret_account(entry: &str, key: &str) -> String {
    format!("{entry}/{key}")
}

/// Move secret-looking env/header values out of `e` (their JSON value becomes empty and the
/// key is listed in `secret_keys`). Returns the `(key, value)` pairs to store. An empty value
/// for a key `previous` already kept in the Keychain keeps the stored one.
fn split_secrets(e: &mut McpEntry, previous: Option<&McpEntry>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut keys = BTreeSet::new();
    let (map, prefix) = match &mut e.kind {
        McpKind::Stdio { env, .. } => (env, "env:"),
        McpKind::Http { headers, .. } => (headers, "header:"),
    };
    for (name, value) in map.iter_mut() {
        if !looks_secret(name) {
            continue;
        }
        let key = format!("{prefix}{name}");
        if !value.is_empty() {
            out.push((key.clone(), std::mem::take(value)));
            keys.insert(key);
        } else if previous.is_some_and(|p| p.secret_keys.contains(&key)) {
            keys.insert(key);
        }
    }
    e.secret_keys = keys;
    out
}

// ---- suggest-connect state ------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct SuggestState {
    /// key → unix seconds until which the key is quiet.
    snoozed_until: BTreeMap<String, u64>,
    never: BTreeSet<String>,
    /// Last time any card was shown (global 1-per-day limit).
    last_shown_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestAnswer {
    Connect,
    NotNow,
    Never,
}

impl SuggestAnswer {
    /// `"connect" | "not_now" | "never"` (also accepts "not now", "notnow", "later", "dismiss").
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace([' ', '-'], "_").as_str() {
            "connect" | "yes" => Some(Self::Connect),
            "not_now" | "notnow" | "later" | "dismiss" | "no" => Some(Self::NotNow),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

// ---- file -----------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
struct Data {
    mcp: Vec<McpEntry>,
    suggest: SuggestState,
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    mcp: &'a [McpEntry],
    suggest: &'a SuggestState,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FileIn {
    mcp: Vec<Value>,
    suggest: SuggestState,
}

fn parse_file(text: &str) -> anyhow::Result<Data> {
    let raw: FileIn = serde_json::from_str(text)?;
    let mut mcp: Vec<McpEntry> = Vec::new();
    for v in raw.mcp {
        // One bad entry must not lose the others.
        match serde_json::from_value::<McpEntry>(v) {
            Ok(e) if mcp.iter().all(|x| x.name != e.name) => mcp.push(e),
            Ok(e) => tracing::warn!("connectors.json: duplicate MCP entry `{}` skipped", e.name),
            Err(e) => tracing::warn!("connectors.json: bad MCP entry skipped: {e}"),
        }
    }
    Ok(Data { mcp, suggest: raw.suggest })
}

/// Write `bytes` to `path` atomically: temp file in the same folder, fsync, rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let file_name = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| "connectors.json".into());
    // Unique per write (several writers of one file can run at once, e.g. two catalog
    // updates): they never share a temp file; the last rename wins with a whole file.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let tmp = dir.join(format!(".{file_name}.tmp-{}-{n}-{nanos}", std::process::id()));
    let result = (|| -> anyhow::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---- store ----------------------------------------------------------------------------------

pub struct Store {
    path: PathBuf,
    secrets: Arc<dyn SecretStore>,
    data: Mutex<Data>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").field("path", &self.path).finish_non_exhaustive()
    }
}

impl Store {
    /// Open `<data>/connectors.json` with tokens in the macOS Keychain.
    pub fn open(path: PathBuf) -> anyhow::Result<Self> {
        Self::open_with(path, Arc::new(Keychain::default()))
    }

    /// Open with a custom secret store (tests use `MemorySecrets`). A missing file is an empty
    /// store; an unreadable one is moved aside to `connectors.json.corrupt` and started fresh.
    pub fn open_with(path: PathBuf, secrets: Arc<dyn SecretStore>) -> anyhow::Result<Self> {
        let data = match std::fs::read_to_string(&path) {
            Ok(text) => match parse_file(&text) {
                Ok(d) => d,
                Err(e) => {
                    let bad = path.with_extension("json.corrupt");
                    tracing::warn!("connectors.json is not valid ({e}); moved to {}", bad.display());
                    std::fs::rename(&path, &bad)?;
                    Data::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, secrets, data: Mutex::new(data) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Apply `f` to a copy, persist it, then commit it in memory (so a failed write changes nothing).
    fn mutate<R>(&self, f: impl FnOnce(&mut Data) -> anyhow::Result<R>) -> anyhow::Result<R> {
        let mut guard = self.lock();
        let mut next = guard.clone();
        let r = f(&mut next)?;
        if next != *guard {
            let out = FileOut { version: 1, mcp: &next.mcp, suggest: &next.suggest };
            write_atomic(&self.path, serde_json::to_string_pretty(&out)?.as_bytes())?;
            *guard = next;
        }
        Ok(r)
    }

    // ---- MCP entries ----

    pub fn list(&self) -> Vec<McpEntry> {
        self.lock().mcp.clone()
    }

    pub fn get(&self, name: &str) -> Option<McpEntry> {
        self.lock().mcp.iter().find(|e| e.name == name).cloned()
    }

    /// Whether a token is stored for `name` (for the UI; never returns the token).
    pub fn has_token(&self, name: &str) -> bool {
        matches!(self.secrets.get(name), Ok(Some(_)))
    }

    /// Add a new entry. `token` is required for [`HttpAuth::Token`] and refused otherwise.
    /// Bare commands (`npx`) are resolved to a full path, since an app opened from Finder
    /// has almost no `PATH`.
    pub fn add(&self, entry: McpEntry, token: Option<&str>) -> anyhow::Result<McpEntry> {
        self.upsert(entry, token, false)
    }

    /// Replace an existing entry with the same name. With `token: None` a stored token is kept
    /// (if the entry still uses one).
    pub fn update(&self, entry: McpEntry, token: Option<&str>) -> anyhow::Result<McpEntry> {
        self.upsert(entry, token, true)
    }

    fn upsert(&self, entry: McpEntry, token: Option<&str>, replace: bool) -> anyhow::Result<McpEntry> {
        let entry = normalize(entry)?;
        let token = token.map(clean_token).transpose()?;
        let exists = self.get(&entry.name).is_some();
        match (replace, exists) {
            (false, true) => anyhow::bail!("a connector named `{}` already exists", entry.name),
            (true, false) => anyhow::bail!("no connector named `{}`", entry.name),
            _ => {}
        }
        if entry.uses_token() {
            if token.is_none() && !(replace && self.has_token(&entry.name)) {
                anyhow::bail!("`{}` needs a token", entry.name);
            }
        } else if token.is_some() {
            anyhow::bail!("a token only applies to an HTTP connector with token auth");
        }
        let env = token_env_var(&entry.name);
        if let Some(other) = self.lock().mcp.iter().find(|e| e.name != entry.name && token_env_var(&e.name) == env) {
            anyhow::bail!("`{}` is too similar to the existing connector `{}`", entry.name, other.name);
        }
        let previous = self.get(&entry.name);
        let mut entry = entry;
        let moved = split_secrets(&mut entry, previous.as_ref());
        let previous_token = match &token {
            Some(_) => self.secrets.get(&entry.name).ok().flatten(),
            None => None,
        };
        // Secret env/header values first (each put back as it was if anything fails).
        let mut undo: Vec<(String, Option<String>)> = Vec::new();
        for (key, value) in &moved {
            let account = secret_account(&entry.name, key);
            let before = self.secrets.get(&account).ok().flatten();
            if let Err(e) = self.secrets.set(&account, value) {
                for (a, b) in undo {
                    let _ = match b {
                        Some(v) => self.secrets.set(&a, &v),
                        None => self.secrets.delete(&a),
                    };
                }
                return Err(e);
            }
            undo.push((account, before));
        }
        let restore_secrets = |undo: Vec<(String, Option<String>)>| {
            for (a, b) in undo {
                let _ = match b {
                    Some(v) => self.secrets.set(&a, &v),
                    None => self.secrets.delete(&a),
                };
            }
        };
        if let Some(t) = &token
            && let Err(e) = self.secrets.set(&entry.name, t)
        {
            restore_secrets(undo);
            return Err(e);
        }
        let saved = entry.clone();
        let r = self.mutate(|d| {
            // Re-check under the lock: another caller may have added or removed it meanwhile.
            match (d.mcp.iter_mut().find(|e| e.name == saved.name), replace) {
                (Some(slot), true) => *slot = saved.clone(),
                (None, false) => d.mcp.push(saved.clone()),
                (Some(_), false) => anyhow::bail!("a connector named `{}` already exists", saved.name),
                (None, true) => anyhow::bail!("no connector named `{}`", saved.name),
            }
            Ok(())
        });
        if let Err(e) = r {
            // Put the Keychain back the way it was.
            if token.is_some() {
                let _ = match &previous_token {
                    Some(p) => self.secrets.set(&entry.name, p),
                    None => self.secrets.delete(&entry.name),
                };
            }
            restore_secrets(undo);
            return Err(e);
        }
        // Secret values the entry no longer has.
        if let Some(p) = &previous {
            for key in p.secret_keys.difference(&entry.secret_keys) {
                let _ = self.secrets.delete(&secret_account(&entry.name, key));
            }
        }
        if !entry.uses_token() {
            // Auth changed away from a stored token: drop it.
            if let Err(e) = self.secrets.delete(&entry.name) {
                tracing::warn!("could not delete the old token for `{}`: {e}", entry.name);
            }
        }
        Ok(entry)
    }

    /// Remove an entry and its stored token. Returns false if there was none.
    pub fn remove(&self, name: &str) -> anyhow::Result<bool> {
        let old = self.get(name);
        let removed = self.mutate(|d| {
            let before = d.mcp.len();
            d.mcp.retain(|e| e.name != name);
            Ok(d.mcp.len() != before)
        })?;
        if removed && let Err(e) = self.secrets.delete(name) {
            tracing::warn!("could not delete the token for `{name}`: {e}");
        }
        if removed && let Some(old) = old {
            for key in &old.secret_keys {
                let _ = self.secrets.delete(&secret_account(name, key));
            }
        }
        Ok(removed)
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> anyhow::Result<bool> {
        self.mutate(|d| match d.mcp.iter_mut().find(|e| e.name == name) {
            Some(e) => {
                e.enabled = enabled;
                Ok(true)
            }
            None => Ok(false),
        })
    }

    /// Replace the stored token of a token-auth entry.
    pub fn set_token(&self, name: &str, token: &str) -> anyhow::Result<()> {
        let e = self.get(name).ok_or_else(|| anyhow::anyhow!("no connector named `{name}`"))?;
        if !e.uses_token() {
            anyhow::bail!("`{name}` doesn't use token auth");
        }
        self.secrets.set(name, &clean_token(token)?)
    }

    /// The `config.mcp_servers` table for `thread/start` (stored tokens go through
    /// `bearer_token_env_var`; spawn Codex with [`Store::secret_env`]). Disabled entries are
    /// included with `enabled = false`.
    /// Secret env/header values are left out of this shape (only the inline one carries them).
    pub fn to_codex_mcp_config(&self) -> Map<String, Value> {
        self.lock().mcp.iter().map(|e| (e.name.clone(), codex_entry(e, None))).collect()
    }

    /// Like [`Store::to_codex_mcp_config`] but stored tokens are sent inline as an
    /// `Authorization: Bearer …` header, so no env var (and no Codex respawn) is needed.
    /// The token then travels in the `thread/start` request: never log those params.
    pub fn to_codex_mcp_config_inline(&self) -> anyhow::Result<Map<String, Value>> {
        let entries = self.list();
        let mut out = Map::new();
        for e in &entries {
            let token = if e.uses_token() && e.enabled { self.secrets.get(&e.name)? } else { None };
            if e.uses_token() && e.enabled && token.is_none() {
                tracing::warn!("no stored token for `{}`; it will fail to connect", e.name);
            }
            let mut filled = e.clone();
            if e.enabled {
                self.fill_secrets(&mut filled)?;
            }
            out.insert(e.name.clone(), codex_entry(&filled, token.as_deref()));
        }
        Ok(out)
    }

    /// Put the Keychain values of `e.secret_keys` back into its env / headers.
    fn fill_secrets(&self, e: &mut McpEntry) -> anyhow::Result<()> {
        let name = e.name.clone();
        let keys = e.secret_keys.clone();
        for key in &keys {
            let Some(value) = self.secrets.get(&secret_account(&name, key))? else {
                tracing::warn!("no stored value for `{key}` of `{name}`");
                continue;
            };
            match (&mut e.kind, key.split_once(':')) {
                (McpKind::Stdio { env, .. }, Some(("env", k))) => {
                    env.insert(k.to_owned(), value);
                }
                (McpKind::Http { headers, .. }, Some(("header", k))) => {
                    headers.insert(k.to_owned(), value);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// `(VAR, token)` pairs to put in the Codex app-server's environment, one per enabled
    /// token-auth entry. Entries whose token is missing are skipped (with a warning).
    pub fn secret_env(&self) -> anyhow::Result<Vec<(String, String)>> {
        let entries = self.list();
        let mut out = Vec::new();
        for e in entries.iter().filter(|e| e.enabled && e.uses_token()) {
            match self.secrets.get(&e.name)? {
                Some(t) => out.push((token_env_var(&e.name), t)),
                None => tracing::warn!("no stored token for `{}`", e.name),
            }
        }
        Ok(out)
    }

    // ---- suggest-connect ----

    pub fn snooze(&self, key: &str, days: u32) -> anyhow::Result<()> {
        self.snooze_at(key, days, now_secs())
    }

    pub fn snooze_at(&self, key: &str, days: u32, now: u64) -> anyhow::Result<()> {
        let until = now.saturating_add(u64::from(days) * DAY_SECS);
        self.mutate(|d| {
            let slot = d.suggest.snoozed_until.entry(key.to_owned()).or_insert(0);
            *slot = (*slot).max(until);
            Ok(())
        })
    }

    pub fn never(&self, key: &str) -> anyhow::Result<()> {
        self.mutate(|d| {
            d.suggest.never.insert(key.to_owned());
            Ok(())
        })
    }

    /// Undo "Never" and any snooze for `key`.
    pub fn allow_again(&self, key: &str) -> anyhow::Result<()> {
        self.mutate(|d| {
            d.suggest.never.remove(key);
            d.suggest.snoozed_until.remove(key);
            Ok(())
        })
    }

    pub fn may_suggest(&self, key: &str) -> bool {
        self.may_suggest_at(key, now_secs())
    }

    /// Not "never", not snoozed, and no card at all in the last 24 h.
    pub fn may_suggest_at(&self, key: &str, now: u64) -> bool {
        let d = self.lock();
        let s = &d.suggest;
        !s.never.contains(key)
            && s.snoozed_until.get(key).is_none_or(|&until| now >= until)
            && s.last_shown_at.is_none_or(|t| now.saturating_sub(t) >= DAY_SECS || now < t)
    }

    /// Record that a card was shown now (starts the global 1-per-day window).
    pub fn mark_suggested(&self, key: &str) -> anyhow::Result<()> {
        self.mark_suggested_at(key, now_secs())
    }

    pub fn mark_suggested_at(&self, _key: &str, now: u64) -> anyhow::Result<()> {
        self.mutate(|d| {
            d.suggest.last_shown_at = Some(now);
            Ok(())
        })
    }

    /// Check and record in one step: true means "show the card now".
    pub fn try_suggest(&self, key: &str) -> anyhow::Result<bool> {
        self.try_suggest_at(key, now_secs())
    }

    pub fn try_suggest_at(&self, key: &str, now: u64) -> anyhow::Result<bool> {
        if !self.may_suggest_at(key, now) {
            return Ok(false);
        }
        self.mark_suggested_at(key, now)?;
        Ok(true)
    }

    /// The card's answer: Connect → quiet for 30 days, Not now → 7 days, Never → never.
    pub fn answer(&self, key: &str, answer: SuggestAnswer) -> anyhow::Result<()> {
        self.answer_at(key, answer, now_secs())
    }

    pub fn answer_at(&self, key: &str, answer: SuggestAnswer, now: u64) -> anyhow::Result<()> {
        match answer {
            SuggestAnswer::Connect => self.snooze_at(key, CONNECTED_QUIET_DAYS, now),
            SuggestAnswer::NotNow => self.snooze_at(key, SNOOZE_DAYS, now),
            SuggestAnswer::Never => self.never(key),
        }
    }
}

/// Reject names Codex shadows itself (`codex_apps`…) or the user's own servers from
/// `config/read` (a per-thread entry with the same name would merge with theirs).
pub fn check_name_free(name: &str, user_server_names: &[String]) -> anyhow::Result<()> {
    if RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(name)) {
        anyhow::bail!("`{name}` is reserved by Codex");
    }
    if user_server_names.iter().any(|u| u == name) {
        anyhow::bail!("you already have an MCP server named `{name}` in Codex; pick another name");
    }
    Ok(())
}

fn codex_entry(e: &McpEntry, inline_token: Option<&str>) -> Value {
    let mut v = match &e.kind {
        McpKind::Stdio { command, args, env, cwd } => {
            let mut o = json!({ "command": command, "args": args });
            let mut env = env.clone();
            env.retain(|k, v| !(v.is_empty() && e.secret_keys.contains(&format!("env:{k}"))));
            let env = effective_env(command, &env);
            if !env.is_empty() {
                o["env"] = json!(env);
            }
            if let Some(c) = cwd {
                o["cwd"] = json!(c.to_string_lossy());
            }
            o
        }
        McpKind::Http { url, headers, auth } => {
            let mut o = json!({ "url": url });
            let mut headers = headers.clone();
            headers.retain(|k, v| !(v.is_empty() && e.secret_keys.contains(&format!("header:{k}"))));
            match auth {
                HttpAuth::Token => match inline_token {
                    Some(t) => {
                        headers.insert("Authorization".into(), format!("Bearer {t}"));
                    }
                    None => o["bearer_token_env_var"] = json!(token_env_var(&e.name)),
                },
                HttpAuth::EnvVar { name } => o["bearer_token_env_var"] = json!(name),
                HttpAuth::None | HttpAuth::Oauth => {}
            }
            if !headers.is_empty() {
                o["http_headers"] = json!(headers);
            }
            o
        }
    };
    v["enabled"] = json!(e.enabled);
    if let Some(s) = e.startup_timeout_sec {
        v["startup_timeout_sec"] = json!(s);
    }
    if let Some(s) = e.tool_timeout_sec {
        v["tool_timeout_sec"] = json!(s);
    }
    v
}

/// Codex starts stdio servers with a minimal inherited environment, and an app opened from
/// Finder has `PATH=/usr/bin:/bin:/usr/sbin:/sbin`. Scripts like `npx` need `node` next to
/// them, so unless the user set `PATH`, send one with the command's own folder first, then
/// Homebrew and the system folders.
fn effective_env(command: &str, env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = env.clone();
    if !env.contains_key("PATH")
        && let Some(dir) = Path::new(command).parent().filter(|d| d.is_absolute())
    {
        let dir = dir.to_string_lossy();
        let mut parts: Vec<&str> = vec![&dir];
        parts.extend(SYSTEM_PATH.split(':').filter(|d| *d != dir));
        env.insert("PATH".into(), parts.join(":"));
    }
    env
}

const SYSTEM_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

// ---- validation -----------------------------------------------------------------------------

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_env_name(n: &str) -> bool {
    let mut b = n.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_alphabetic() || c == b'_') && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn valid_header_name(n: &str) -> bool {
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn has_control(s: &str) -> bool {
    s.chars().any(|c| c.is_control())
}

fn clean_token(t: &str) -> anyhow::Result<String> {
    let t = t.trim();
    let t = t.strip_prefix("Bearer ").or_else(|| t.strip_prefix("bearer ")).unwrap_or(t).trim();
    if t.is_empty() {
        anyhow::bail!("the token is empty");
    }
    if t.chars().any(|c| c.is_control() || c.is_whitespace()) {
        anyhow::bail!("the token has spaces or control characters");
    }
    Ok(t.to_owned())
}

/// Validate and tidy an entry (resolve bare commands, trim fields).
pub fn normalize(mut e: McpEntry) -> anyhow::Result<McpEntry> {
    e.name = e.name.trim().to_owned();
    if !valid_name(&e.name) {
        anyhow::bail!("name must be 1–64 letters, digits, `_` or `-`");
    }
    check_name_free(&e.name, &[])?;
    if let Some(s) = e.startup_timeout_sec
        && !(1..=600).contains(&s)
    {
        anyhow::bail!("startup timeout must be 1–600 s");
    }
    if let Some(s) = e.tool_timeout_sec
        && !(1..=86_400).contains(&s)
    {
        anyhow::bail!("tool timeout must be 1–86400 s");
    }
    match &mut e.kind {
        McpKind::Stdio { command, args, env, cwd } => {
            *command = command.trim().to_owned();
            if command.is_empty() || has_control(command) {
                anyhow::bail!("enter the command to run");
            }
            if !command.contains('/') {
                match resolve_command(command) {
                    Some(p) => *command = p.to_string_lossy().into_owned(),
                    None => anyhow::bail!("`{command}` wasn't found on this Mac; use its full path"),
                }
            } else if !Path::new(command.as_str()).is_absolute() {
                anyhow::bail!("use a full path for the command, not a relative one");
            }
            if args.iter().any(|a| a.contains('\0')) {
                anyhow::bail!("arguments can't contain NUL");
            }
            for (k, v) in env.iter() {
                if !valid_env_name(k) {
                    anyhow::bail!("`{k}` isn't a valid environment variable name");
                }
                if v.contains('\0') {
                    anyhow::bail!("the value of `{k}` can't contain NUL");
                }
            }
            if let Some(c) = cwd
                && !c.is_absolute()
            {
                anyhow::bail!("the working folder must be a full path");
            }
        }
        McpKind::Http { url, headers, auth } => {
            *url = url.trim().to_owned();
            validate_url(url)?;
            for (k, v) in headers.iter() {
                if !valid_header_name(k) {
                    anyhow::bail!("`{k}` isn't a valid header name");
                }
                if k.eq_ignore_ascii_case("authorization") {
                    anyhow::bail!("put the token in the token field, not in a header");
                }
                if v.contains(['\r', '\n', '\0']) {
                    anyhow::bail!("the value of header `{k}` has a line break");
                }
            }
            if let HttpAuth::EnvVar { name } = auth
                && !valid_env_name(name)
            {
                anyhow::bail!("`{name}` isn't a valid environment variable name");
            }
        }
    }
    Ok(e)
}

/// https anywhere; plain http only for loopback. No credentials inside the URL.
pub fn validate_url(url: &str) -> anyhow::Result<()> {
    if has_control(url) || url.contains(' ') {
        anyhow::bail!("the URL has spaces or control characters");
    }
    let lower = url.to_ascii_lowercase();
    let (secure, rest) = if let Some(r) = lower.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = lower.strip_prefix("http://") {
        (false, r)
    } else {
        anyhow::bail!("the URL must start with https://");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        anyhow::bail!("don't put a username or password in the URL; use the token field");
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, _)| h)
    };
    if host.is_empty() {
        anyhow::bail!("the URL has no host");
    }
    if !secure && !matches!(host, "localhost" | "127.0.0.1" | "::1") {
        anyhow::bail!("use https:// (plain http is only allowed for localhost)");
    }
    Ok(())
}

/// Find a bare command in `PATH` and the usual developer folders (Homebrew, cargo, bun,
/// volta, ~/.local/bin, nvm), like a login shell would.
pub fn resolve_command(cmd: &str) -> Option<PathBuf> {
    if cmd.is_empty() || cmd.contains('/') {
        return None;
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [".cargo/bin", ".bun/bin", ".volta/bin", ".local/bin"] {
            dirs.push(home.join(d));
        }
        let mut nvm: Vec<PathBuf> = std::fs::read_dir(home.join(".nvm/versions/node"))
            .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path().join("bin"))).collect())
            .unwrap_or_default();
        nvm.sort();
        dirs.extend(nvm.into_iter().rev());
    }
    dirs.extend(SYSTEM_PATH.split(':').map(PathBuf::from));
    dirs.into_iter().filter(|d| d.is_absolute()).map(|d| d.join(cmd)).find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let p = std::env::temp_dir().join(format!("kite-connectors-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn file(&self) -> PathBuf {
            self.0.join("connectors.json")
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn store(dir: &TempDir) -> (Store, Arc<MemorySecrets>) {
        let s = Arc::new(MemorySecrets::default());
        (Store::open_with(dir.file(), s.clone()).unwrap(), s)
    }

    #[test]
    fn add_list_remove_persist() {
        let dir = TempDir::new("persist");
        let (st, secrets) = store(&dir);
        assert!(st.list().is_empty());
        let mut e = McpEntry::stdio("files", "/bin/echo", &["hello"]);
        if let McpKind::Stdio { env, .. } = &mut e.kind {
            env.insert("MODE".into(), "ro".into());
        }
        st.add(e.clone(), None).unwrap();
        st.add(McpEntry::http("linear", "https://mcp.linear.app/mcp", HttpAuth::Token), Some("Bearer  sk-123 ")).unwrap();
        assert!(st.add(e.clone(), None).is_err(), "duplicate name");
        assert_eq!(secrets.get("linear").unwrap().as_deref(), Some("sk-123"));

        // The JSON never contains the token, and reopening gives the same entries.
        let text = std::fs::read_to_string(dir.file()).unwrap();
        assert!(!text.contains("sk-123"));
        let st2 = Store::open_with(dir.file(), secrets.clone()).unwrap();
        assert_eq!(st2.list(), st.list());
        assert_eq!(st2.get("files").unwrap(), e);

        assert!(st.set_enabled("files", false).unwrap());
        assert!(!st.set_enabled("nope", false).unwrap());
        assert!(!st.get("files").unwrap().enabled);
        assert!(st.remove("linear").unwrap());
        assert!(!st.remove("linear").unwrap());
        assert_eq!(secrets.get("linear").unwrap(), None, "token deleted with the entry");
        assert_eq!(Store::open_with(dir.file(), secrets).unwrap().list().len(), 1);
    }

    #[test]
    fn writes_are_atomic_and_private() {
        let dir = TempDir::new("atomic");
        let (st, _) = store(&dir);
        st.add(McpEntry::stdio("a", "/bin/echo", &[]), None).unwrap();
        let names: Vec<String> = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["connectors.json".to_string()], "no temp files left behind");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.file()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // A failed write leaves memory and disk unchanged.
        let blocked = TempDir::new("blocked");
        let bad = Store::open_with(blocked.0.join("sub"), Arc::new(MemorySecrets::default())).unwrap();
        std::fs::create_dir_all(blocked.0.join("sub")).unwrap(); // the target path is now a directory
        assert!(bad.add(McpEntry::stdio("a", "/bin/echo", &[]), None).is_err());
        assert!(bad.list().is_empty());
    }

    #[test]
    fn secret_env_and_headers_go_to_the_keychain() {
        let dir = TempDir::new("secret-kv");
        let (st, secrets) = store(&dir);
        let mut s = McpEntry::stdio("files", "/bin/echo", &[]);
        if let McpKind::Stdio { env, .. } = &mut s.kind {
            env.insert("OPENAI_API_KEY".into(), "sk-live-123".into());
            env.insert("MODE".into(), "ro".into());
        }
        st.add(s, None).unwrap();
        let mut h = McpEntry::http("svc", "https://example.com/mcp", HttpAuth::None);
        if let McpKind::Http { headers, .. } = &mut h.kind {
            headers.insert("X-Api-Token".into(), "hdr-secret".into());
            headers.insert("X-Region".into(), "eu".into());
        }
        st.add(h.clone(), None).unwrap();
        // Nothing secret on disk; the names stay, with the keys listed.
        let text = std::fs::read_to_string(dir.file()).unwrap();
        assert!(!text.contains("sk-live-123") && !text.contains("hdr-secret"), "{text}");
        assert!(text.contains("OPENAI_API_KEY") && text.contains("\"ro\""));
        assert_eq!(secrets.get("files/env:OPENAI_API_KEY").unwrap().as_deref(), Some("sk-live-123"));
        assert_eq!(secrets.get("svc/header:X-Api-Token").unwrap().as_deref(), Some("hdr-secret"));
        // The per-thread (inline) config gets the real values back; the env-var shape doesn't.
        let inline = st.to_codex_mcp_config_inline().unwrap();
        assert_eq!(inline["files"]["env"]["OPENAI_API_KEY"], json!("sk-live-123"));
        assert_eq!(inline["files"]["env"]["MODE"], json!("ro"));
        assert_eq!(inline["svc"]["http_headers"]["X-Api-Token"], json!("hdr-secret"));
        let plain = serde_json::to_string(&st.to_codex_mcp_config()).unwrap();
        assert!(!plain.contains("sk-live-123") && !plain.contains("hdr-secret"));
        // Updating with an empty value keeps the stored one; dropping the header deletes it.
        st.update(h.clone(), None).unwrap();
        if let McpKind::Http { headers, .. } = &mut h.kind {
            headers.insert("X-Api-Token".into(), String::new());
        }
        st.update(h.clone(), None).unwrap();
        assert_eq!(secrets.get("svc/header:X-Api-Token").unwrap().as_deref(), Some("hdr-secret"));
        if let McpKind::Http { headers, .. } = &mut h.kind {
            headers.remove("X-Api-Token");
        }
        st.update(h, None).unwrap();
        assert_eq!(secrets.get("svc/header:X-Api-Token").unwrap(), None);
        // Removing the entry deletes its secrets.
        assert!(st.remove("files").unwrap());
        assert_eq!(secrets.get("files/env:OPENAI_API_KEY").unwrap(), None);
        assert!(looks_secret("GITHUB_PERSONAL_ACCESS_TOKEN") && looks_secret("Cookie") && looks_secret("DB_PASS"));
        assert!(!looks_secret("PATH") && !looks_secret("X-Region") && !looks_secret("MODE"));
    }

    #[test]
    fn concurrent_atomic_writes_dont_collide() {
        let dir = TempDir::new("concurrent");
        let path = dir.0.join("apps-cache.json");
        let payloads: Vec<String> = (0..8).map(|i| format!("{{\"n\":{i},\"pad\":\"{}\"}}", "x".repeat(200_000))).collect();
        std::thread::scope(|sc| {
            for p in &payloads {
                let path = path.clone();
                sc.spawn(move || {
                    for _ in 0..5 {
                        write_atomic(&path, p.as_bytes()).expect("every write succeeds");
                    }
                });
            }
        });
        let got = std::fs::read_to_string(&path).unwrap();
        assert!(payloads.contains(&got), "the file is one whole payload");
        let names: Vec<String> = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["apps-cache.json".to_string()], "no temp files left");
    }

    #[test]
    fn corrupt_or_partial_files_are_survivable() {
        let dir = TempDir::new("corrupt");
        std::fs::write(dir.file(), "{not json").unwrap();
        let (st, _) = store(&dir);
        assert!(st.list().is_empty());
        assert!(dir.0.join("connectors.json.corrupt").exists());
        // One bad entry is skipped; the rest load.
        std::fs::write(
            dir.file(),
            r#"{"version":1,"mcp":[{"name":"ok","kind":"stdio","command":"/bin/echo"},{"name":"bad","kind":"carrier-pigeon"}],"future":1}"#,
        )
        .unwrap();
        let (st, _) = store(&dir);
        assert_eq!(st.list().len(), 1);
        assert!(st.get("ok").unwrap().enabled, "enabled defaults to true");
    }

    #[test]
    fn codex_mcp_config_shape() {
        let dir = TempDir::new("shape");
        let (st, _) = store(&dir);
        let mut s = McpEntry::stdio("notes", "/usr/local/bin/notes-mcp", &["--stdio"]);
        s.startup_timeout_sec = Some(20);
        s.tool_timeout_sec = Some(120);
        st.add(s, None).unwrap();
        let mut h = McpEntry::http("linear", "https://mcp.linear.app/mcp", HttpAuth::Token);
        if let McpKind::Http { headers, .. } = &mut h.kind {
            headers.insert("X-Region".into(), "eu".into());
        }
        st.add(h, Some("tok")).unwrap();
        st.add(McpEntry::http("figma", "https://mcp.figma.com/mcp", HttpAuth::Oauth), None).unwrap();
        st.add(McpEntry::http("own", "http://127.0.0.1:3845/mcp", HttpAuth::EnvVar { name: "MY_TOKEN".into() }), None).unwrap();
        st.set_enabled("figma", false).unwrap();

        let c = st.to_codex_mcp_config();
        // Exact shapes.
        assert_eq!(c["notes"]["command"], json!("/usr/local/bin/notes-mcp"));
        assert_eq!(c["notes"]["args"], json!(["--stdio"]));
        assert_eq!(c["notes"]["env"], json!({"PATH": "/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"}));
        assert_eq!(c["notes"]["enabled"], json!(true));
        assert_eq!(c["notes"]["tool_timeout_sec"], json!(120));
        assert!(c["notes"].get("cwd").is_none());
        assert_eq!(c["notes"]["startup_timeout_sec"], json!(20));
        assert_eq!(
            c["linear"],
            json!({"url": "https://mcp.linear.app/mcp", "bearer_token_env_var": "KITE_MCP_TOKEN_LINEAR", "http_headers": {"X-Region": "eu"}, "enabled": true})
        );
        assert_eq!(c["figma"], json!({"url": "https://mcp.figma.com/mcp", "enabled": false}));
        assert_eq!(c["own"], json!({"url": "http://127.0.0.1:3845/mcp", "bearer_token_env_var": "MY_TOKEN", "enabled": true}));
        assert!(!serde_json::to_string(&c).unwrap().contains("tok\""), "no token in the env-var shape");

        assert_eq!(st.secret_env().unwrap(), vec![("KITE_MCP_TOKEN_LINEAR".to_string(), "tok".to_string())]);
        let inline = st.to_codex_mcp_config_inline().unwrap();
        assert_eq!(inline["linear"]["http_headers"]["Authorization"], json!("Bearer tok"));
        assert!(inline["linear"].get("bearer_token_env_var").is_none());
    }

    #[test]
    fn stdio_path_gets_command_dir() {
        let env = effective_env("/Users/x/.nvm/versions/node/v24/bin/npx", &BTreeMap::new());
        assert_eq!(env["PATH"], format!("/Users/x/.nvm/versions/node/v24/bin:{SYSTEM_PATH}"));
        let mut own = BTreeMap::new();
        own.insert("PATH".to_string(), "/mine".to_string());
        assert_eq!(effective_env("/a/b", &own)["PATH"], "/mine");
        assert_eq!(effective_env("/bin/echo", &BTreeMap::new())["PATH"], "/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/usr/sbin:/sbin");
    }

    #[test]
    fn validation() {
        let ok = |e: McpEntry| normalize(e).is_ok();
        assert!(!ok(McpEntry::stdio("bad name", "/bin/echo", &[])));
        assert!(!ok(McpEntry::stdio("codex_apps", "/bin/echo", &[])));
        assert!(!ok(McpEntry::stdio("rel", "bin/echo", &[])));
        assert!(!ok(McpEntry::stdio("missing", "definitely-not-a-command-kite", &[])));
        assert!(ok(McpEntry::stdio("x", "/bin/echo", &[])));
        if let Some(sh) = resolve_command("sh") {
            let e = normalize(McpEntry::stdio("sh", "sh", &[])).unwrap();
            assert!(matches!(e.kind, McpKind::Stdio { command, .. } if Path::new(&command) == sh), "bare commands become full paths");
        }
        assert!(!ok(McpEntry::http("h", "http://example.com/mcp", HttpAuth::None)));
        assert!(!ok(McpEntry::http("h", "https://user:pw@example.com/mcp", HttpAuth::None)));
        assert!(!ok(McpEntry::http("h", "ftp://example.com", HttpAuth::None)));
        assert!(ok(McpEntry::http("h", "http://localhost:8080/mcp", HttpAuth::None)));
        assert!(ok(McpEntry::http("h", "https://example.com:8443/mcp?x=1", HttpAuth::None)));
        assert!(!ok(McpEntry::http("h", "https://example.com", HttpAuth::EnvVar { name: "1BAD".into() })));
        let mut h = McpEntry::http("h", "https://example.com", HttpAuth::None);
        if let McpKind::Http { headers, .. } = &mut h.kind {
            headers.insert("Authorization".into(), "Bearer x".into());
        }
        assert!(!ok(h));
        assert!(check_name_free("github", &["github".into()]).is_err());
        assert!(check_name_free("kite-github", &["github".into()]).is_ok());
    }

    #[test]
    fn token_rules() {
        let dir = TempDir::new("tokens");
        let (st, secrets) = store(&dir);
        let e = McpEntry::http("svc", "https://example.com/mcp", HttpAuth::Token);
        assert!(st.add(e.clone(), None).is_err(), "token auth needs a token");
        assert!(st.add(McpEntry::stdio("s", "/bin/echo", &[]), Some("t")).is_err(), "stdio takes no token");
        assert!(st.add(e.clone(), Some("two words")).is_err());
        st.add(e.clone(), Some("t1")).unwrap();
        assert!(st.add(McpEntry::http("SVC", "https://example.com/mcp", HttpAuth::None), None).is_err(), "env var collision");
        // Update keeps the token when none is given; switching auth drops it.
        st.update(e.clone(), None).unwrap();
        assert_eq!(secrets.get("svc").unwrap().as_deref(), Some("t1"));
        st.set_token("svc", "t2").unwrap();
        assert_eq!(secrets.get("svc").unwrap().as_deref(), Some("t2"));
        st.update(McpEntry::http("svc", "https://example.com/mcp", HttpAuth::Oauth), None).unwrap();
        assert_eq!(secrets.get("svc").unwrap(), None);
        assert!(st.set_token("svc", "t3").is_err());
        assert!(st.update(McpEntry::stdio("ghost", "/bin/echo", &[]), None).is_err());
        assert_eq!(token_env_var("my-server.1"), "KITE_MCP_TOKEN_MY_SERVER_1");
    }

    #[test]
    fn suggest_limits() {
        let dir = TempDir::new("suggest");
        let (st, secrets) = store(&dir);
        let t0 = 1_800_000_000;
        assert!(st.may_suggest_at("gmail", t0));
        assert!(st.try_suggest_at("gmail", t0).unwrap());
        // Global: at most one card per day, any key.
        assert!(!st.may_suggest_at("slack", t0 + 3600));
        assert!(!st.try_suggest_at("slack", t0 + DAY_SECS - 1).unwrap());
        assert!(st.may_suggest_at("slack", t0 + DAY_SECS));
        // Not now → 7 days.
        st.answer_at("gmail", SuggestAnswer::NotNow, t0).unwrap();
        assert!(!st.may_suggest_at("gmail", t0 + 6 * DAY_SECS));
        assert!(st.may_suggest_at("gmail", t0 + 7 * DAY_SECS));
        // Never sticks across reopen; allow_again undoes it.
        st.answer_at("notion", SuggestAnswer::Never, t0).unwrap();
        let st2 = Store::open_with(dir.file(), secrets).unwrap();
        assert!(!st2.may_suggest_at("notion", t0 + 365 * DAY_SECS));
        assert!(!st2.may_suggest_at("slack", t0 + 3600), "last_shown_at persisted");
        st2.allow_again("notion").unwrap();
        assert!(st2.may_suggest_at("notion", t0 + 2 * DAY_SECS));
        // Connect → quiet 30 days.
        st2.answer_at("linear", SuggestAnswer::Connect, t0).unwrap();
        assert!(!st2.may_suggest_at("linear", t0 + 29 * DAY_SECS));
        assert_eq!(SuggestAnswer::parse("Not now"), Some(SuggestAnswer::NotNow));
        assert_eq!(SuggestAnswer::parse("never"), Some(SuggestAnswer::Never));
        assert_eq!(SuggestAnswer::parse("??"), None);
    }

    #[test]
    fn entry_json_roundtrip_matches_ui_shape() {
        let e: McpEntry = serde_json::from_value(json!({
            "name": "gh", "kind": "http", "url": "https://api.githubcopilot.com/mcp/", "auth": {"type": "token"}, "tool_timeout_sec": 60
        }))
        .unwrap();
        assert_eq!(e.kind, McpKind::Http { url: "https://api.githubcopilot.com/mcp/".into(), headers: BTreeMap::new(), auth: HttpAuth::Token });
        assert!(e.enabled);
        let back = serde_json::to_value(&e).unwrap();
        assert_eq!(back["kind"], json!("http"));
        assert_eq!(back["auth"], json!({"type": "token"}));
        assert_eq!(e.kind_str(), "http");
    }
}
