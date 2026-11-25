//! JSON-RPC over stdio to `codex app-server --listen stdio://`.
//!
//! Wire format (observed): one JSON object per line, no `jsonrpc` field.
//! - client → server request: `{"id": n, "method": "...", "params": {...}}`
//! - server → client response: `{"id": n, "result": ...}` or `{"id": n, "error": {...}}`
//! - server → client notification: `{"method": "...", "params": {...}}`
//! - server → client request (e.g. `item/tool/call`): `{"id": .., "method": "...", "params": {...}}`

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::discover::CodexBinary;

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("codex error {code}: {message}")]
    Server { code: i64, message: String, data: Option<Value> },
    #[error("timed out waiting for `{0}`")]
    Timeout(String),
    #[error("codex app-server is not running")]
    Closed,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub method: String,
    pub params: Value,
}

impl Notification {
    pub fn thread_id(&self) -> Option<&str> {
        self.params.get("threadId").and_then(Value::as_str)
    }
}

/// A request the server sends to us (dynamic tool calls, approvals, elicitations).
#[derive(Debug, Clone)]
pub struct ServerRequest {
    pub id: Value,
    pub method: String,
    pub params: Value,
}

type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>;

struct Inner {
    out_tx: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: AtomicU64,
    notif_tx: broadcast::Sender<Notification>,
    requests_tx: Mutex<Option<mpsc::UnboundedSender<ServerRequest>>>,
    child: Mutex<Option<Child>>,
    alive: std::sync::atomic::AtomicBool,
}

/// Cheap-to-clone handle to one running App Server process.
#[derive(Clone)]
pub struct CodexClient {
    inner: Arc<Inner>,
}

#[derive(Debug, Clone)]
pub struct SpawnOptions {
    pub client_name: String,
    pub client_version: String,
    pub cwd: Option<std::path::PathBuf>,
    /// Extra `-c key=value` overrides passed to the app server.
    pub config_overrides: Vec<String>,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        Self {
            client_name: "kite".into(),
            client_version: env!("CARGO_PKG_VERSION").into(),
            cwd: None,
            config_overrides: Vec::new(),
        }
    }
}

impl CodexClient {
    /// Spawn the app server, run the `initialize` handshake (with the experimental API) and
    /// return a ready client.
    pub async fn spawn(bin: &CodexBinary, opts: SpawnOptions) -> anyhow::Result<Self> {
        let mut cmd = Command::new(&bin.path);
        cmd.arg("app-server").arg("--listen").arg("stdio://");
        for o in &opts.config_overrides {
            cmd.arg("-c").arg(o);
        }
        if let Some(cwd) = &opts.cwd {
            cmd.current_dir(cwd);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let (notif_tx, _) = broadcast::channel(8192);
        let inner = Arc::new(Inner {
            out_tx,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            notif_tx,
            requests_tx: Mutex::new(None),
            child: Mutex::new(Some(child)),
            alive: std::sync::atomic::AtomicBool::new(true),
        });

        // Writer task.
        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(line) = out_rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.write_all(b"\n").await.is_err() {
                    break;
                }
                let _ = stdin.flush().await;
            }
        });

        // Reader task.
        let rd = inner.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::with_capacity(1 << 20, stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                route_incoming(&rd, msg);
            }
            rd.alive.store(false, Ordering::SeqCst);
            let pending: Vec<_> = rd.pending.lock().unwrap().drain().collect();
            for (_, tx) in pending {
                let _ = tx.send(Err(RpcError::Closed));
            }
            let _ = rd.notif_tx.send(Notification { method: "kite/server_exited".into(), params: Value::Null });
        });

        let client = Self { inner };
        client
            .request_timeout(
                "initialize",
                json!({
                    "clientInfo": {"name": opts.client_name, "title": "Kite", "version": opts.client_version},
                    "capabilities": {"experimentalApi": true}
                }),
                Duration::from_secs(30),
            )
            .await?;
        client.notify("initialized", None);
        Ok(client)
    }

    pub fn is_alive(&self) -> bool {
        self.inner.alive.load(Ordering::SeqCst)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Notification> {
        self.inner.notif_tx.subscribe()
    }

    /// Take the stream of server→client requests. Until this is called, every server
    /// request is answered with "method not found" so the server never blocks.
    pub fn take_server_requests(&self) -> mpsc::UnboundedReceiver<ServerRequest> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.inner.requests_tx.lock().unwrap() = Some(tx);
        rx
    }

    pub fn respond(&self, id: &Value, result: Value) {
        let _ = self.inner.out_tx.send(json!({"id": id, "result": result}).to_string());
    }

    pub fn respond_error(&self, id: &Value, code: i64, message: &str) {
        let _ = self.inner.out_tx.send(json!({"id": id, "error": {"code": code, "message": message}}).to_string());
    }

    pub fn notify(&self, method: &str, params: Option<Value>) {
        let mut m = json!({ "method": method });
        if let Some(p) = params {
            m["params"] = p;
        }
        let _ = self.inner.out_tx.send(m.to_string());
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.request_timeout(method, params, Duration::from_secs(60)).await
    }

    pub async fn request_timeout(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RpcError> {
        if !self.is_alive() {
            return Err(RpcError::Closed);
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().unwrap().insert(id, tx);
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        if self.inner.out_tx.send(line).is_err() {
            self.inner.pending.lock().unwrap().remove(&id);
            return Err(RpcError::Closed);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(RpcError::Closed),
            Err(_) => {
                self.inner.pending.lock().unwrap().remove(&id);
                Err(RpcError::Timeout(method.to_string()))
            }
        }
    }

    pub async fn shutdown(&self) {
        let child = self.inner.child.lock().unwrap().take();
        if let Some(mut c) = child {
            let _ = c.kill().await;
        }
    }

    // ---- account ----------------------------------------------------------------------

    pub async fn account(&self) -> Result<AccountInfo, RpcError> {
        let v = self.request("account/read", json!({})).await?;
        let acct = v.get("account").cloned().unwrap_or(Value::Null);
        Ok(AccountInfo {
            signed_in: !acct.is_null(),
            auth_type: acct.get("type").and_then(Value::as_str).map(str::to_owned),
            plan: acct.get("planType").and_then(Value::as_str).map(str::to_owned),
            requires_openai_auth: v.get("requiresOpenaiAuth").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    pub async fn rate_limits(&self) -> Result<Value, RpcError> {
        self.request("account/rateLimits/read", json!({})).await
    }

    /// Start a ChatGPT browser sign-in; returns the server's response (contains the login URL).
    pub async fn login_chatgpt(&self) -> Result<Value, RpcError> {
        self.request("account/login/start", json!({"type": "chatgpt"})).await
    }

    pub async fn config(&self) -> Result<Value, RpcError> {
        Ok(self.request("config/read", json!({})).await?.get("config").cloned().unwrap_or(Value::Null))
    }

    pub async fn models(&self) -> Result<Vec<Value>, RpcError> {
        let v = self.request("model/list", json!({})).await?;
        Ok(v.get("data").and_then(Value::as_array).cloned().unwrap_or_default())
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AccountInfo {
    pub signed_in: bool,
    pub auth_type: Option<String>,
    pub plan: Option<String>,
    pub requires_openai_auth: bool,
}

fn route_incoming(inner: &Arc<Inner>, msg: Value) {
    let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
    let id = msg.get("id").cloned();
    match (method, id) {
        // Response to one of our requests.
        (None, Some(id)) => {
            let Some(n) = id.as_u64() else { return };
            let Some(tx) = inner.pending.lock().unwrap().remove(&n) else { return };
            let r = if let Some(err) = msg.get("error") {
                Err(RpcError::Server {
                    code: err.get("code").and_then(Value::as_i64).unwrap_or(-1),
                    message: err.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_owned(),
                    data: err.get("data").cloned(),
                })
            } else {
                Ok(msg.get("result").cloned().unwrap_or(Value::Null))
            };
            let _ = tx.send(r);
        }
        // Server → client request.
        (Some(method), Some(id)) => {
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let sent = inner
                .requests_tx
                .lock()
                .unwrap()
                .as_ref()
                .map(|tx| tx.send(ServerRequest { id: id.clone(), method: method.clone(), params }).is_ok())
                .unwrap_or(false);
            if !sent {
                let _ = inner.out_tx.send(
                    json!({"id": id, "error": {"code": -32601, "message": format!("Kite does not handle {method}")}})
                        .to_string(),
                );
            }
        }
        // Notification.
        (Some(method), None) => {
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let _ = inner.notif_tx.send(Notification { method, params });
        }
        (None, None) => {}
    }
}

/// Convenience: path → `localImage` input item.
pub fn local_image(path: &Path) -> Value {
    json!({"type": "localImage", "path": path.to_string_lossy()})
}

pub fn text_input(text: &str) -> Value {
    json!({"type": "text", "text": text})
}
