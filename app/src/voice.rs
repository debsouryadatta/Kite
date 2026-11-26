//! OpenAI live voice for route A (Codex sign-in), native WebRTC via the `live-voice` crate.
//!
//! - Connect ahead of time (key-down) and keep warm; idle-close after a few minutes.
//! - The live voice drops/merges a line if a new `appendSpeech` arrives mid-sentence, so lines
//!   are queued and sent as one batch whenever the voice is free.
//! - Line timing for the drawing pacer comes from the voice's own transcript: as the spoken
//!   text grows past each line's share, we emit `line_start`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use codex_rpc::{RealtimeEvent, ThreadOptions};
use live_voice::{LiveVoice, Options, VoiceEvent};
use serde_json::json;
use tokio::sync::Mutex;

use crate::core::{Codex, Core};

const VOICE_RULE: &str = "You are the voice of a screen assistant. When you receive a speech message, say its text aloud word for word, \
naturally, adding nothing and never commenting. Never reply to anything else and never speak on your own. Do not reply to this message.";

const IDLE_CLOSE: Duration = Duration::from_secs(300);

struct Pending {
    turn: u64,
    line: usize,
    text: String,
}

struct InFlight {
    /// (turn, line, cumulative char end) for each line in the batch.
    lines: Vec<(u64, usize, usize)>,
    total: usize,
    spoken: usize,
    started: usize,
    sent_at: Instant,
}

pub struct Session {
    voice: LiveVoice,
    thread: String,
    queue: VecDeque<Pending>,
    inflight: Option<InFlight>,
    last_use: Instant,
}

#[derive(Default)]
pub struct Live {
    session: Mutex<Option<Session>>,
    connecting: Mutex<()>,
    /// Lines that arrived while the voice was still connecting (kept in order).
    waiting: Mutex<VecDeque<Pending>>,
    pub busy_connecting: std::sync::atomic::AtomicBool,
}

impl Live {
    /// Make sure a live voice session is up (no-op if already connected).
    pub async fn ensure(core: &Arc<Core>, codex: &Arc<Codex>) -> anyhow::Result<()> {
        let live = &core.live;
        if live.session.lock().await.as_ref().is_some_and(|s| s.voice.is_alive()) {
            return Ok(());
        }
        let _g = live.connecting.lock().await;
        if live.session.lock().await.as_ref().is_some_and(|s| s.voice.is_alive()) {
            return Ok(());
        }
        live.busy_connecting.store(true, std::sync::atomic::Ordering::SeqCst);
        let r = Self::connect_inner(core, codex).await;
        live.busy_connecting.store(false, std::sync::atomic::Ordering::SeqCst);
        // Hand over (or fail over) lines that queued up while connecting.
        let waiting: Vec<Pending> = live.waiting.lock().await.drain(..).collect();
        if r.is_ok() {
            let mut g = live.session.lock().await;
            if let Some(s) = g.as_mut() {
                s.queue.extend(waiting);
                if s.inflight.is_none() {
                    Self::flush(core, codex, s).await;
                }
            }
        } else {
            for p in waiting {
                core.emit(json!({"type": "voice_fallback", "turn": p.turn, "line": p.line}));
            }
        }
        r
    }

    async fn connect_inner(core: &Arc<Core>, codex: &Arc<Codex>) -> anyhow::Result<()> {
        let live = &core.live;
        let s = core.settings();
        let mut o = ThreadOptions::toolless(crate::settings::dir().join("codex-cwd"));
        o.model = Some("gpt-6-luna".into());
        o.base_instructions = Some("You are a voice relay. Do nothing on your own.".into());
        o.disable_mcp = codex.mcp_off.clone();
        let thread = codex.client.start_thread(&o).await?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let voice = LiveVoice::connect(&codex.client, thread.clone(), Options { voice: s.live_voice.clone(), ..Default::default() }, tx).await?;
        codex.client.realtime_append_text(&thread, VOICE_RULE, None).await?;
        // Give the voice a moment to take the rule on board: speech sent right after it gets
        // folded into the rule's "do not reply" turn and is never spoken.
        tokio::time::sleep(Duration::from_millis(800)).await;
        tracing::info!("live voice connected in {:?} (voice {})", voice.connected_in, s.live_voice);
        *live.session.lock().await = Some(Session { voice, thread: thread.clone(), queue: VecDeque::new(), inflight: None, last_use: Instant::now() });

        // Speaking events → line starts / batch completion.
        let c = core.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    VoiceEvent::SpeakingStarted => c.live.on_audio_start(&c).await,
                    VoiceEvent::SpeakingStopped => {}
                    VoiceEvent::Closed(why) => {
                        tracing::info!("live voice closed: {why}");
                        c.live.drop_session().await;
                        break;
                    }
                    VoiceEvent::Connected => {}
                }
            }
        });
        // Transcripts (what the voice actually said) → precise line progress.
        let (c, cx, t) = (core.clone(), codex.clone(), thread.clone());
        tokio::spawn(async move {
            let mut notes = cx.client.subscribe();
            while let Ok(n) = notes.recv().await {
                if n.thread_id() != Some(t.as_str()) {
                    continue;
                }
                match RealtimeEvent::from_notification(&n) {
                    Some(RealtimeEvent::TranscriptDelta { role, delta }) if role == "assistant" => c.live.on_transcript(&c, &delta).await,
                    Some(RealtimeEvent::TranscriptDone { role, .. }) if role == "assistant" => c.live.on_batch_done(&c, &cx).await,
                    Some(RealtimeEvent::Error { message }) => tracing::warn!("live voice error: {message}"),
                    Some(RealtimeEvent::Closed { .. }) => {
                        c.live.drop_session().await;
                        break;
                    }
                    _ => {}
                }
            }
        });
        // Idle close.
        let c = core.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let idle = c.live.session.lock().await.as_ref().map(|s| s.last_use.elapsed() > IDLE_CLOSE);
                match idle {
                    Some(true) => {
                        c.live.close().await;
                        break;
                    }
                    Some(false) => {}
                    None => break,
                }
            }
        });
        Ok(())
    }

    pub async fn is_connected(&self) -> bool {
        self.session.lock().await.as_ref().is_some_and(|s| s.voice.is_alive())
    }

    async fn drop_session(&self) {
        if let Some(s) = self.session.lock().await.take() {
            s.voice.close().await;
        }
    }

    pub async fn close(&self) {
        self.drop_session().await;
    }

    /// Queue a line to speak; sends immediately if the voice is free. While the voice is still
    /// connecting the line waits (in order). Returns false if there's no voice at all.
    pub async fn speak(&self, core: &Arc<Core>, codex: &Arc<Codex>, turn: u64, line: usize, text: &str) -> bool {
        let mut g = self.session.lock().await;
        if g.is_none() && self.busy_connecting.load(std::sync::atomic::Ordering::SeqCst) {
            self.waiting.lock().await.push_back(Pending { turn, line, text: text.to_owned() });
            return true;
        }
        let Some(s) = g.as_mut() else { return false };
        if !s.voice.is_alive() {
            return false;
        }
        s.last_use = Instant::now();
        s.queue.push_back(Pending { turn, line, text: text.to_owned() });
        if s.inflight.is_none() {
            Self::flush(core, codex, s).await;
        }
        true
    }

    async fn flush(core: &Arc<Core>, codex: &Arc<Codex>, s: &mut Session) {
        if s.queue.is_empty() {
            return;
        }
        let turn = s.queue.front().map(|p| p.turn).unwrap_or(0);
        let mut text = String::new();
        let mut lines = Vec::new();
        while let Some(p) = s.queue.front() {
            if p.turn != turn {
                break;
            }
            let p = s.queue.pop_front().unwrap();
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(p.text.trim());
            lines.push((p.turn, p.line, text.chars().count()));
        }
        let total = text.chars().count().max(1);
        s.inflight = Some(InFlight { lines, total, spoken: 0, started: 0, sent_at: Instant::now() });
        if let Err(e) = codex.client.realtime_append_speech(&s.thread, &text).await {
            tracing::warn!("appendSpeech failed: {e}");
            if let Some(f) = s.inflight.take() {
                for (t, l, _) in f.lines {
                    core.emit(json!({"type": "voice_fallback", "turn": t, "line": l}));
                }
            }
        }
    }

    async fn on_audio_start(&self, core: &Arc<Core>) {
        let mut g = self.session.lock().await;
        let Some(s) = g.as_mut() else { return };
        if let Some(f) = s.inflight.as_mut() {
            if f.started == 0 {
                if let Some(&(t, l, _)) = f.lines.first() {
                    tracing::info!("live voice audio {}ms after send", f.sent_at.elapsed().as_millis());
                    core.emit(json!({"type": "line_start", "turn": t, "line": l}));
                    f.started = 1;
                }
            }
        }
    }

    async fn on_transcript(&self, core: &Arc<Core>, delta: &str) {
        let mut g = self.session.lock().await;
        let Some(s) = g.as_mut() else { return };
        let Some(f) = s.inflight.as_mut() else { return };
        f.spoken += delta.chars().count();
        // The voice may paraphrase slightly; compare progress as a fraction.
        let frac = f.spoken as f64 / f.total as f64;
        while f.started < f.lines.len() {
            let prev_end = if f.started == 0 { 0 } else { f.lines[f.started - 1].2 };
            if frac * f.total as f64 >= prev_end as f64 + 1.0 || f.started == 0 {
                let (t, l, _) = f.lines[f.started];
                core.emit(json!({"type": "line_start", "turn": t, "line": l}));
                f.started += 1;
            } else {
                break;
            }
        }
    }

    async fn on_batch_done(&self, core: &Arc<Core>, codex: &Arc<Codex>) {
        let mut g = self.session.lock().await;
        let Some(s) = g.as_mut() else { return };
        if let Some(f) = s.inflight.take() {
            for &(t, l, _) in &f.lines {
                core.emit(json!({"type": "line_end", "turn": t, "line": l}));
            }
        }
        Self::flush(core, codex, s).await;
    }

    /// Barge-in: drop queued lines and audio already buffered.
    pub async fn interrupt(&self) {
        self.waiting.lock().await.clear();
        let mut g = self.session.lock().await;
        if let Some(s) = g.as_mut() {
            s.queue.clear();
            s.inflight = None;
            s.voice.flush();
        }
    }
}
