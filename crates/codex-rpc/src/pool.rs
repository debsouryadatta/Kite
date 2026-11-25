//! Warm thread pool.
//!
//! Measured on Codex 0.172: the first turn on a brand-new thread is ~3 s to first token,
//! later turns on the same thread ~1.3 s. The cost is per thread (same prompt on another new
//! thread is just as slow), so we keep a spare thread that has already run a tiny turn.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::Mutex;

use crate::client::CodexClient;
use crate::thread::{ThreadOptions, TurnOptions};

#[derive(Debug, Clone)]
pub struct WarmThread {
    pub id: String,
    pub warmed_at: Instant,
    pub model: Option<String>,
}

pub struct WarmPool {
    client: CodexClient,
    opts: ThreadOptions,
    warm_turn: TurnOptions,
    spare: Mutex<Option<WarmThread>>,
    warming: Mutex<()>,
}

impl WarmPool {
    pub fn new(client: CodexClient, opts: ThreadOptions) -> Arc<Self> {
        let warm_turn = TurnOptions { model: opts.model.clone(), effort: Some("low".into()), service_tier: None };
        Arc::new(Self { client, opts, warm_turn, spare: Mutex::new(None), warming: Mutex::new(()) })
    }

    /// Create a thread and run a tiny turn on it so its first real turn is fast.
    pub async fn make_warm(&self) -> anyhow::Result<WarmThread> {
        let id = self.client.start_thread(&self.opts).await?;
        let turn = self
            .client
            .start_turn(
                &id,
                vec![json!({"type": "text", "text": "(warm-up: reply with exactly `ok` and nothing else)"})],
                &self.warm_turn,
            )
            .await?;
        let _ = turn.collect_text(Duration::from_secs(45)).await;
        Ok(WarmThread { id, warmed_at: Instant::now(), model: self.opts.model.clone() })
    }

    /// Make sure a spare exists (call at launch and after every `take`).
    pub async fn fill(self: &Arc<Self>) -> anyhow::Result<()> {
        let _g = self.warming.lock().await;
        if self.spare.lock().await.is_some() {
            return Ok(());
        }
        let w = self.make_warm().await?;
        *self.spare.lock().await = Some(w);
        Ok(())
    }

    pub fn fill_in_background(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.fill().await {
                tracing::warn!("warm pool fill failed: {e:#}");
            }
        });
    }

    /// Take the spare (or make one now if none is ready). The caller should call
    /// [`fill_in_background`](Self::fill_in_background) once its own turn has finished:
    /// warming concurrently with a live turn slowed that turn from ~2 s to ~10 s in testing.
    pub async fn take(self: &Arc<Self>) -> anyhow::Result<WarmThread> {
        let got = self.spare.lock().await.take();
        match got {
            Some(t) => Ok(t),
            None => self.make_warm().await,
        }
    }

    pub async fn has_spare(&self) -> bool {
        self.spare.lock().await.is_some()
    }
}
