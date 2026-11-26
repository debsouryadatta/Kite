//! Kite's own talk mode: a hands-free loop built from the same pieces as push-to-talk.
//!
//! listen (Apple speech-to-text, mic level) → you start talking: grab a fresh screenshot →
//! you stop talking (~0.9 s of quiet) → run the normal turn (sees the screen, draws, speaks in
//! the chosen voice) → wait until the answer has been spoken → listen again.
//!
//! The mic is off while Kite speaks (no echo, no headphones needed). Hold ⌃⌥ to cut an answer
//! short and talk; Esc ends talk mode.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::Notify;

use crate::core::Core;
use crate::mac::native;

/// Quiet time after speech that ends an utterance.
const END_SILENCE: Duration = Duration::from_millis(900);
/// Apple recognition sessions are capped at about a minute; restart idle ones before that.
const IDLE_RESTART: Duration = Duration::from_secs(50);
/// Longest single utterance.
const MAX_UTTERANCE: Duration = Duration::from_secs(40);

pub struct HandsFree {
    stop: Arc<AtomicBool>,
    /// Wakes the loop: stop, or "barge in" (stop the answer and listen now).
    wake: Arc<Notify>,
    barge: Arc<AtomicBool>,
}

impl HandsFree {
    pub fn start(core: &Arc<Core>) -> Self {
        let hf = Self { stop: Arc::new(AtomicBool::new(false)), wake: Arc::new(Notify::new()), barge: Arc::new(AtomicBool::new(false)) };
        let (c, stop, wake, barge) = (core.clone(), hf.stop.clone(), hf.wake.clone(), hf.barge.clone());
        tokio::spawn(async move {
            run(c.clone(), stop, wake, barge).await;
            c.stt.cancel();
            tracing::info!("talk (kite): loop ended");
        });
        hf
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// ⌃⌥ during talk mode: stop the current answer and listen right away.
    pub fn barge_in(&self) {
        self.barge.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }
}

async fn run(core: Arc<Core>, stop: Arc<AtomicBool>, wake: Arc<Notify>, barge: Arc<AtomicBool>) {
    let mut finished = core.finished.subscribe();
    'outer: while !stop.load(Ordering::SeqCst) {
        barge.store(false, Ordering::SeqCst);
        // Quiet mode (another app has the mic, sharing, Focus) or Kite driving the screen: don't
        // listen until it's over (consent cards still take a spoken yes: Kite isn't acting then).
        if core.quiet_now() || core.drive.is_acting() {
            let mut told = false;
            while (core.quiet_now() || core.drive.is_acting()) && !stop.load(Ordering::SeqCst) {
                if !told {
                    tracing::info!("talk (kite): paused ({})", if core.quiet_now() { "quiet" } else { "driving" });
                    core.emit(json!({"type": "talk_paused", "on": true}));
                    told = true;
                }
                tokio::select! {
                    _ = wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(400)) => {}
                }
            }
            if told {
                core.emit(json!({"type": "talk_paused", "on": false}));
            }
            continue 'outer;
        }
        // ---- listen -------------------------------------------------------------------------
        let (app_name, bundle) = native::front_app();
        core.partial.send_replace(String::new());
        core.stt.start(core.speech_hints(app_name.as_deref()));
        core.emit(json!({"type": "listening", "talk": true}));
        let listen_t0 = Instant::now();

        // Wait for speech: words from the recognizer, or the mic clearly above the room noise.
        let mut floor = 0.004f32;
        let mut loud_since: Option<Instant> = None;
        let speech_t0 = loop {
            if stop.load(Ordering::SeqCst) {
                break 'outer;
            }
            let lvl = *core.level.borrow();
            if !core.partial.borrow().trim().is_empty() {
                break Instant::now();
            }
            // Track the noise floor slowly; speech is a few times louder.
            floor = if lvl < floor { floor * 0.9 + lvl * 0.1 } else { floor * 0.995 + lvl * 0.005 };
            if lvl > (floor * 3.5).max(0.012) {
                let since = *loud_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(160) {
                    break since;
                }
            } else {
                loud_since = None;
            }
            if core.quiet_now() || core.drive.is_acting() {
                core.stt.cancel();
                continue 'outer;
            }
            if listen_t0.elapsed() > IDLE_RESTART {
                core.stt.cancel(); // fresh recognition session
                continue 'outer;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        };

        // You started talking: take the screenshot now so it matches what you're asking about.
        let cursor = *core.cursor.lock().unwrap();
        crate::overlay::follow_display(&core.app, cursor);
        let prepare = core.start_prepare(cursor, app_name, bundle, "talk");

        // Wait for the end of the utterance: no new words and a quiet mic for END_SILENCE.
        let mut last_text = core.partial.borrow().clone();
        let mut last_activity = Instant::now();
        loop {
            if stop.load(Ordering::SeqCst) {
                prepare.abort();
                break 'outer;
            }
            let text = core.partial.borrow().clone();
            let lvl = *core.level.borrow();
            if text != last_text || lvl > (floor * 3.5).max(0.012) {
                if text != last_text {
                    last_text = text;
                }
                last_activity = Instant::now();
            }
            let quiet = last_activity.elapsed();
            if (!last_text.trim().is_empty() && quiet >= END_SILENCE) || quiet >= Duration::from_millis(2500) || speech_t0.elapsed() > MAX_UTTERANCE {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        // ---- answer -------------------------------------------------------------------------
        let id = core.begin_turn();
        let t_up = Instant::now();
        core.emit(json!({"type": "thinking", "press": id, "talk": true}));
        let stt = core.stt.clone();
        let transcript = tokio::task::spawn_blocking(move || stt.stop()).await.unwrap_or_default();
        let stt_ms = t_up.elapsed().as_millis();
        if transcript.trim().is_empty() {
            prepare.abort();
            if crate::mac::stt::dictation_off() {
                core.emit(json!({"type": "heard_nothing", "reason": "dictation"}));
                core.emit(json!({"type": "toast", "message": "Turn on Dictation: System Settings → Keyboard → Dictation. Kite needs it to hear you."}));
                break;
            }
            continue;
        }
        tracing::info!("talk (kite): heard {:?} ({} ms after you stopped)", transcript, stt_ms + END_SILENCE.as_millis());
        let c = core.clone();
        let turn = tokio::spawn(async move { c.run_heard(id, transcript, prepare, t_up, stt_ms).await });

        // Wait until the overlay has spoken the whole answer (or a barge-in / stop / timeout).
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if *finished.borrow() >= id && turn.is_finished() {
                break;
            }
            tokio::select! {
                _ = finished.changed() => {}
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
            if stop.load(Ordering::SeqCst) {
                break 'outer;
            }
            if barge.load(Ordering::SeqCst) {
                core.cancel("barge-in");
                break;
            }
            if Instant::now() > deadline {
                tracing::warn!("talk (kite): answer never finished; listening again");
                break;
            }
        }
        // Let the last syllable leave the speakers before the mic opens again.
        tokio::time::sleep(Duration::from_millis(280)).await;
    }
}
