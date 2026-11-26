//! browser-bridge: the local end of Kite's browser control (see docs/plan/CONTRACTS.md, WS4).
//!
//! A tokio server on `127.0.0.1:47823` (fallbacks 47824–47826; the bound address is written
//! to `<data>/browser.addr`). The "Kite Browser Bridge" Chrome extension connects to
//! `ws://127.0.0.1:<port>/ext`; only the pinned extension origin is accepted. Kite calls
//! [`Bridge::call`] (raw JSON) or [`Bridge::handle_tool`] (Codex dynamic tools) and the
//! extension performs the action with the Chrome DevTools Protocol.
//!
//! Wire protocol (JSON text frames):
//! - ext → bridge `{"type":"hello","version","browser","protocol"}`; bridge → ext
//!   `{"type":"welcome","app":"kite-bridge","bridge_id","protocol"}`.
//! - bridge → ext `{"id","action","args","session","timeout_ms"}`; ext → bridge
//!   `{"id","ok":true,"data"}` or `{"id","ok":false,"error":{"code","message"}}`.
//! - ext → bridge `{"type":"ping"}` every 20 s; bridge → ext `{"type":"pong"}`.

mod files;
mod http;
mod tools;
pub mod ws;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc, oneshot};

pub use files::{MAX_UPLOAD_BYTES, MAX_UPLOAD_FILES, check_upload_path};
pub use tools::{TOOL_PREFIX, action_for_tool};

/// The extension ID, pinned by the public `key` in `browser/extension/manifest.json`.
pub const KITE_EXT_ID: &str = "alenhaegjfinnodeieajaamlnbglcoef";
/// Ports tried in order; the first free one wins.
pub const DEFAULT_PORTS: [u16; 4] = [47823, 47824, 47825, 47826];
/// Wire protocol version (bumped on breaking changes).
pub const PROTOCOL: u32 = 1;
/// Every action the extension implements.
pub const ACTIONS: &[&str] = &[
    "navigate",
    "find_tab",
    "list_tabs",
    "list_browser_tabs",
    "attach_tab",
    "snapshot",
    "click",
    "fill",
    "press",
    "scroll",
    "evaluate",
    "screenshot",
    "upload",
    "save_as_pdf",
    "close_tab",
    "close_session",
];

/// Largest message we accept from the extension (a big PDF, base64-encoded).
const MAX_MESSAGE: usize = 96 * 1024 * 1024;
/// A connection that sends nothing (the extension pings every 20 s) for this long is dropped.
const IDLE_DEAD: Duration = Duration::from_secs(65);
/// A socket must say hello this soon after the upgrade.
const HELLO_WITHIN: Duration = Duration::from_secs(10);
const HEAD_WITHIN: Duration = Duration::from_secs(5);
/// How long `call` waits for a (re)connecting extension before giving up.
const CONNECT_GRACE: Duration = Duration::from_secs(4);
/// Close code sent to an older connection when a newer one takes over (the user pressed
/// Reconnect in that browser's popup, or the old one went quiet).
pub const CLOSE_REPLACED: u16 = 4001;
/// Close code sent to a newcomer while another browser profile holds the bridge: it should
/// stand by (not retry) until the bridge is free.
pub const CLOSE_BUSY: u16 = 4002;
/// A connection silent this long (pings come every 20 s) may be replaced by a newcomer.
const STALE_AFTER: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Status {
    pub connected: bool,
    pub ext_version: Option<String>,
    pub browser: Option<String>,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BridgeError {
    #[error("the Kite Browser Bridge extension is not connected")]
    NotConnected,
    #[error("no reply from the browser within {0} ms")]
    Timeout(u64),
    #[error("the browser extension disconnected before replying")]
    Disconnected,
    #[error("{message}")]
    Remote { code: String, message: String },
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Io(String),
}

impl BridgeError {
    pub fn code(&self) -> &str {
        match self {
            BridgeError::NotConnected => "not_connected",
            BridgeError::Timeout(_) => "timeout",
            BridgeError::Disconnected => "disconnected",
            BridgeError::Remote { code, .. } => code,
            BridgeError::BadRequest(_) => "bad_request",
            BridgeError::Io(_) => "io_error",
        }
    }
}

type Reply = Result<Value, BridgeError>;

struct Conn {
    generation: u64,
    tx: mpsc::UnboundedSender<ws::Message>,
    ext_version: Option<String>,
    browser: Option<String>,
    /// Last message from this connection.
    last_seen: std::time::Instant,
}

struct Pending {
    generation: u64,
    tx: oneshot::Sender<Reply>,
}

struct Inner {
    ext_id: String,
    out_dir: PathBuf,
    port: u16,
    bridge_id: String,
    conn: Mutex<Option<Conn>>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_id: AtomicU64,
    next_gen: AtomicU64,
    connected: Notify,
}

pub struct Bridge {
    inner: Arc<Inner>,
    accept: tokio::task::JoinHandle<()>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.accept.abort();
        if let Some(c) = lock(&self.inner.conn).take() {
            let _ = c.tx.send(ws::Message::Close(Some(1001), "bridge stopped".into()));
            self.inner.fail_generation(c.generation, BridgeError::Disconnected);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Bridge {
    /// Bind the first free default port, write `<data_dir>/browser.addr`, start serving.
    pub async fn start(data_dir: PathBuf) -> anyhow::Result<Arc<Bridge>> {
        Self::start_on(data_dir, &DEFAULT_PORTS).await
    }

    /// Like [`Bridge::start`] with an explicit port list (`0` = any free port; for tests).
    pub async fn start_on(data_dir: PathBuf, ports: &[u16]) -> anyhow::Result<Arc<Bridge>> {
        let mut last_err = None;
        let mut bound = None;
        for &p in ports {
            match TcpListener::bind(("127.0.0.1", p)).await {
                Ok(l) => {
                    bound = Some(l);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        let Some(listener) = bound else {
            anyhow::bail!("browser bridge: no free port in {ports:?} ({})", last_err.map(|e| e.to_string()).unwrap_or_default());
        };
        let port = listener.local_addr()?.port();
        tokio::fs::create_dir_all(&data_dir).await?;
        let bridge_id = load_or_create_id(&data_dir.join("browser.id")).await;
        write_atomic(&data_dir.join("browser.addr"), format!("127.0.0.1:{port}\n").as_bytes()).await?;
        let out_dir = data_dir.join("browser");
        {
            let d = out_dir.clone();
            tokio::task::spawn_blocking(move || files::prune_old(&d, files::KEEP_OUTPUT));
        }
        let inner = Arc::new(Inner {
            ext_id: KITE_EXT_ID.to_string(),
            out_dir,
            port,
            bridge_id,
            conn: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            next_gen: AtomicU64::new(1),
            connected: Notify::new(),
        });
        let acc = inner.clone();
        let accept = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((sock, _)) => {
                        let i = acc.clone();
                        tokio::spawn(async move { i.serve_socket(sock).await });
                    }
                    Err(e) => {
                        tracing::warn!("browser bridge accept: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        });
        tracing::info!("browser bridge listening on 127.0.0.1:{port}");
        Ok(Arc::new(Bridge { inner, accept }))
    }

    pub fn status(&self) -> Status {
        self.inner.status()
    }

    /// The bound port.
    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// Where screenshots and PDFs are written (`<data>/browser`).
    pub fn output_dir(&self) -> &Path {
        &self.inner.out_dir
    }

    /// Wait until an extension is connected (or the timeout passes). Returns `connected`.
    pub async fn wait_connected(&self, timeout: Duration) -> bool {
        self.inner.wait_connected(timeout).await
    }

    /// Send one action to the extension and wait for its reply.
    ///
    /// `screenshot` and `save_as_pdf` replies are written to `<data>/browser/` and the
    /// returned data carries `path` instead of the bytes.
    pub async fn call(&self, session: &str, action: &str, args: Value, timeout: Duration) -> Result<Value, BridgeError> {
        self.inner.call(session, action, args, timeout).await.map(|(v, _)| v)
    }

    /// Codex dynamic tool specs (`{type:"function", name, description, inputSchema}`),
    /// names `browser_navigate`, `browser_snapshot`, ….
    pub fn tool_specs() -> Vec<Value> {
        tools::specs()
    }

    /// Run a `browser_*` tool for the model. Returns a Codex tool-call result
    /// `{"success": bool, "contentItems": [{"type":"inputText","text"}, …]}`; screenshots
    /// also carry an `inputImage` data URL.
    pub async fn handle_tool(&self, session: &str, name: &str, args: Value) -> Value {
        tools::handle(&self.inner, session, name, args, serde_json::Map::new()).await
    }

    /// [`Bridge::handle_tool`] with extra arguments from Kite itself (`kite_*` keys, e.g. the
    /// user-approved tabs). Any `kite_*` key in the model's `args` is dropped first, so only
    /// Kite can set them.
    pub async fn handle_tool_with(&self, session: &str, name: &str, args: Value, trusted: serde_json::Map<String, Value>) -> Value {
        tools::handle(&self.inner, session, name, args, trusted).await
    }
}

impl Inner {
    fn status(&self) -> Status {
        let c = lock(&self.conn);
        Status {
            connected: c.is_some(),
            ext_version: c.as_ref().and_then(|c| c.ext_version.clone()),
            browser: c.as_ref().and_then(|c| c.browser.clone()),
            port: self.port,
        }
    }

    async fn wait_connected(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.connected.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if lock(&self.conn).is_some() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return lock(&self.conn).is_some();
            }
        }
    }

    fn fail_generation(&self, generation: u64, err: BridgeError) {
        let drained: Vec<Pending> = {
            let mut p = lock(&self.pending);
            let ids: Vec<u64> = p.iter().filter(|(_, v)| v.generation == generation).map(|(k, _)| *k).collect();
            ids.into_iter().filter_map(|k| p.remove(&k)).collect()
        };
        for d in drained {
            let _ = d.tx.send(Err(err.clone()));
        }
    }

    /// Returns the reply data and, for screenshots, a data URL of the image.
    async fn call(&self, session: &str, action: &str, mut args: Value, timeout: Duration) -> Result<(Value, Option<String>), BridgeError> {
        if !ACTIONS.contains(&action) {
            return Err(BridgeError::BadRequest(format!("unknown browser action {action:?}")));
        }
        let session = session.trim();
        if session.is_empty() || session.chars().count() > 100 {
            return Err(BridgeError::BadRequest("session must be 1–100 characters".into()));
        }
        if args.is_null() {
            args = json!({});
        }
        if !args.is_object() {
            return Err(BridgeError::BadRequest("args must be a JSON object".into()));
        }
        if action == "upload" {
            screen_uploads(&mut args)?;
        }
        let started = tokio::time::Instant::now();
        if lock(&self.conn).is_none() && !self.wait_connected(CONNECT_GRACE.min(timeout)).await {
            return Err(BridgeError::NotConnected);
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let conn = lock(&self.conn);
            let Some(c) = conn.as_ref() else { return Err(BridgeError::NotConnected) };
            // Leave the extension a little headroom so its own error beats our timeout.
            let ext_ms = remaining.as_millis().saturating_sub(750).max(500) as u64;
            let msg = json!({"id": id, "action": action, "args": args, "session": session, "timeout_ms": ext_ms});
            lock(&self.pending).insert(id, Pending { generation: c.generation, tx });
            if c.tx.send(ws::Message::Text(msg.to_string())).is_err() {
                lock(&self.pending).remove(&id);
                return Err(BridgeError::NotConnected);
            }
        }
        let reply = match tokio::time::timeout(remaining, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(BridgeError::Disconnected),
            Err(_) => {
                lock(&self.pending).remove(&id);
                Err(BridgeError::Timeout(timeout.as_millis() as u64))
            }
        }?;
        match action {
            "screenshot" => self.save_binary(reply, "screenshot").await,
            "save_as_pdf" => self.save_binary(reply, "pdf").await,
            _ => Ok((reply, None)),
        }
    }

    /// Decode `data.data` (base64), write it under `out_dir`, replace it with `path`.
    async fn save_binary(&self, mut data: Value, kind: &str) -> Result<(Value, Option<String>), BridgeError> {
        let Some(obj) = data.as_object_mut() else { return Err(BridgeError::Io("bad reply from the extension".into())) };
        let b64 = obj.remove("data").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map_err(|_| BridgeError::Io("the extension returned invalid base64".into()))?;
        if bytes.is_empty() {
            return Err(BridgeError::Io("the extension returned an empty file".into()));
        }
        let (name, image) = if kind == "pdf" {
            let title = obj.get("title").and_then(Value::as_str).unwrap_or("page").to_string();
            (files::output_name(&title, "pdf"), None)
        } else {
            let fmt = if obj.get("format").and_then(Value::as_str) == Some("jpeg") { "jpeg" } else { "png" };
            let ext = if fmt == "jpeg" { "jpg" } else { "png" };
            (files::output_name("screenshot", ext), Some(format!("data:image/{fmt};base64,{b64}")))
        };
        let path = files::write_output(&self.out_dir, &name, &bytes).await.map_err(|e| BridgeError::Io(format!("writing {name}: {e}")))?;
        obj.insert("path".into(), json!(path.to_string_lossy()));
        obj.insert("size_bytes".into(), json!(bytes.len()));
        Ok((data, image))
    }

    async fn serve_socket(self: Arc<Self>, mut sock: TcpStream) {
        let head = match tokio::time::timeout(HEAD_WITHIN, http::read_head(&mut sock)).await {
            Ok(Ok(Some(h))) => h,
            _ => {
                let _ = sock.write_all(&http::response(400, "Bad Request", "text/plain", &[], b"bad request")).await;
                return;
            }
        };
        let origin = head.header("origin").map(str::to_owned);
        let ours = http::origin_allowed(origin.as_deref(), &self.ext_id);
        let forbidden = http::response(403, "Forbidden", "text/plain", &[], b"forbidden");
        if !http::host_allowed(head.header("host")) {
            let _ = sock.write_all(&forbidden).await;
            return;
        }
        match (head.method.as_str(), head.route()) {
            ("GET", "/status") => {
                // Readable cross-origin only by our extension (it checks the port before
                // connecting); no secrets in here either way.
                let s = self.status();
                let body = json!({
                    "app": "kite-bridge", "protocol": PROTOCOL, "connected": s.connected,
                    "ext_version": s.ext_version, "browser": s.browser, "port": s.port,
                })
                .to_string();
                let mut extra = vec![];
                if ours {
                    extra.push(("Access-Control-Allow-Origin", http::expected_origin(&self.ext_id)));
                    extra.push(("Vary", "Origin".to_string()));
                }
                let _ = sock.write_all(&http::response(200, "OK", "application/json", &extra, body.as_bytes())).await;
            }
            ("GET", "/ext") => {
                if !ours {
                    tracing::warn!("browser bridge: refused /ext from origin {:?}", origin.as_deref().unwrap_or("(none)"));
                    let _ = sock.write_all(&forbidden).await;
                    return;
                }
                let key = head.header("sec-websocket-key").map(str::to_owned);
                let upgrade_ok = head.header_has_token("upgrade", "websocket")
                    && head.header_has_token("connection", "upgrade")
                    && head.header("sec-websocket-version") == Some("13");
                let Some(key) = key.filter(|_| upgrade_ok) else {
                    let _ = sock.write_all(&http::response(400, "Bad Request", "text/plain", &[], b"websocket upgrade required")).await;
                    return;
                };
                let resp = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                    ws::accept_key(&key)
                );
                if sock.write_all(resp.as_bytes()).await.is_err() {
                    return;
                }
                let _ = sock.set_nodelay(true);
                self.run_ws(sock).await;
            }
            _ => {
                let _ = sock.write_all(&http::response(404, "Not Found", "text/plain", &[], b"not found")).await;
            }
        }
    }

    async fn run_ws(self: Arc<Self>, sock: TcpStream) {
        let generation = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let (rd, mut wr) = sock.into_split();
        let (tx, mut rx) = mpsc::unbounded_channel::<ws::Message>();
        let writer = tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let is_close = matches!(m, ws::Message::Close(..));
                if ws::write_message(&mut wr, &m, None).await.is_err() || is_close {
                    break;
                }
            }
            let _ = wr.shutdown().await;
        });
        let mut reader = ws::Reader::new(rd, MAX_MESSAGE, true);
        let mut partial = None;
        let mut said_hello = false;
        loop {
            let wait = if said_hello { IDLE_DEAD } else { HELLO_WITHIN };
            let msg = match tokio::time::timeout(wait, reader.next(&mut partial)).await {
                Ok(Ok(m)) => m,
                Ok(Err(e)) => {
                    if !matches!(e, ws::WsError::Io(_)) {
                        let _ = tx.send(ws::Message::Close(Some(e.close_code()), String::new()));
                    }
                    break;
                }
                Err(_) => {
                    let _ = tx.send(ws::Message::Close(Some(1001), "idle".into()));
                    break;
                }
            };
            match msg {
                ws::Message::Text(t) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    if !said_hello {
                        if v.get("type").and_then(Value::as_str) != Some("hello") {
                            continue;
                        }
                        if !self.register(generation, tx.clone(), &v) {
                            break;
                        }
                        said_hello = true;
                        continue;
                    }
                    if let Some(c) = lock(&self.conn).as_mut().filter(|c| c.generation == generation) {
                        c.last_seen = std::time::Instant::now();
                    }
                    self.on_message(generation, &tx, v);
                }
                ws::Message::Ping(p) => {
                    let _ = tx.send(ws::Message::Pong(p));
                }
                ws::Message::Close(code, _) => {
                    let _ = tx.send(ws::Message::Close(code.filter(|c| *c != 1005 && *c != 1006).or(Some(1000)), String::new()));
                    break;
                }
                ws::Message::Pong(_) | ws::Message::Binary(_) => {}
            }
        }
        let was_current = {
            let mut c = lock(&self.conn);
            if c.as_ref().is_some_and(|c| c.generation == generation) {
                *c = None;
                true
            } else {
                false
            }
        };
        if was_current {
            tracing::info!("browser bridge: extension disconnected");
        }
        self.fail_generation(generation, BridgeError::Disconnected);
        drop(tx);
        let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    }

    /// A hello. One owner at a time: the connection that holds the bridge keeps it while it is
    /// alive; a newcomer gets `busy` (close 4002) and stands by, unless it asks to take over
    /// (`takeover: true`, the user's Reconnect) or the holder went quiet. Returns false when
    /// the newcomer was turned away.
    fn register(&self, generation: u64, tx: mpsc::UnboundedSender<ws::Message>, hello: &Value) -> bool {
        let s = |k: &str| hello.get(k).and_then(Value::as_str).map(|v| v.chars().take(80).collect::<String>());
        let takeover = hello.get("takeover").and_then(Value::as_bool) == Some(true);
        let old = {
            let mut c = lock(&self.conn);
            if let Some(cur) = c.as_ref()
                && !takeover
                && cur.last_seen.elapsed() < STALE_AFTER
            {
                drop(c);
                tracing::info!("browser bridge: another browser is already connected; asked the new one ({}) to stand by", s("browser").unwrap_or_default());
                let _ = tx.send(ws::Message::Text(json!({"type": "busy", "app": "kite-bridge", "bridge_id": self.bridge_id, "protocol": PROTOCOL}).to_string()));
                let _ = tx.send(ws::Message::Close(Some(CLOSE_BUSY), "another browser profile is connected".into()));
                return false;
            }
            let welcome = json!({"type": "welcome", "app": "kite-bridge", "bridge_id": self.bridge_id, "protocol": PROTOCOL});
            let _ = tx.send(ws::Message::Text(welcome.to_string()));
            c.replace(Conn { generation, tx, ext_version: s("version"), browser: s("browser"), last_seen: std::time::Instant::now() })
        };
        if let Some(old) = old {
            tracing::info!("browser bridge: {} connection replaced the old one", if takeover { "the user's Reconnect" } else { "a newer" });
            let _ = old.tx.send(ws::Message::Close(Some(CLOSE_REPLACED), "replaced by a newer connection".into()));
            self.fail_generation(old.generation, BridgeError::Disconnected);
        }
        tracing::info!("browser bridge: extension connected ({} {})", s("browser").unwrap_or_default(), s("version").unwrap_or_default());
        self.connected.notify_waiters();
        true
    }

    fn on_message(&self, generation: u64, tx: &mpsc::UnboundedSender<ws::Message>, v: Value) {
        if v.get("type").and_then(Value::as_str) == Some("ping") {
            let _ = tx.send(ws::Message::Text(json!({"type": "pong"}).to_string()));
            return;
        }
        let Some(id) = v.get("id").and_then(Value::as_u64) else { return };
        let pending = {
            let mut p = lock(&self.pending);
            match p.get(&id) {
                Some(x) if x.generation == generation => p.remove(&id),
                _ => None,
            }
        };
        let Some(pending) = pending else {
            tracing::debug!("browser bridge: late or unknown reply {id}");
            return;
        };
        let reply = if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(v.get("data").cloned().unwrap_or(Value::Null))
        } else {
            let e = v.get("error");
            let code = e.and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("error").to_string();
            let message = e.and_then(|e| e.get("message")).and_then(Value::as_str).unwrap_or("the browser action failed").to_string();
            Err(BridgeError::Remote { code, message })
        };
        let _ = pending.tx.send(reply);
    }
}

fn screen_uploads(args: &mut Value) -> Result<(), BridgeError> {
    let files = args.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
    if files.is_empty() {
        return Err(BridgeError::BadRequest("upload needs a non-empty `files` list of absolute paths".into()));
    }
    if files.len() > MAX_UPLOAD_FILES {
        return Err(BridgeError::BadRequest(format!("at most {MAX_UPLOAD_FILES} files per upload")));
    }
    let mut ok = Vec::new();
    for f in files {
        let s = f.as_str().ok_or_else(|| BridgeError::BadRequest("files must be strings".into()))?;
        let p = check_upload_path(s).map_err(|e| BridgeError::Remote { code: "upload_refused".into(), message: e })?;
        ok.push(json!(p.to_string_lossy()));
    }
    args["files"] = Value::Array(ok);
    Ok(())
}

async fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!("tmp{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(&tmp, path).await
}

/// A stable random id for this bridge (the extension pins it on first use).
async fn load_or_create_id(path: &Path) -> String {
    if let Ok(s) = tokio::fs::read_to_string(path).await {
        let s = s.trim();
        if s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit()) {
            return s.to_string();
        }
    }
    let mut buf = [0u8; 16];
    let random = tokio::fs::File::open("/dev/urandom").await;
    let filled = match random {
        Ok(mut f) => tokio::io::AsyncReadExt::read_exact(&mut f, &mut buf).await.is_ok(),
        Err(_) => false,
    };
    if !filled {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        buf.copy_from_slice(&(t ^ ((std::process::id() as u128) << 64)).to_le_bytes());
    }
    let id: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    if write_atomic(path, id.as_bytes()).await.is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).await;
        }
    }
    id
}

#[cfg(test)]
mod tests;
