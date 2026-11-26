//! The natural on-device voice (Supertonic 3 via the `local-tts` crate): model download,
//! lazy loading, and line start/end events for the overlay's drawing pacer.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use local_tts::{LocalVoice, SpeakOpts, TtsEvent};
use serde_json::{Value, json};

use crate::core::Core;

pub fn model_dir() -> PathBuf {
    crate::settings::dir().join("models/supertonic-3")
}

#[derive(Default)]
pub struct Neural {
    voice: Mutex<Option<Arc<LocalVoice>>>,
    loading: tokio::sync::Mutex<()>,
    pub downloading: AtomicBool,
    pub downloaded: AtomicU64,
    pub error: Mutex<Option<String>>,
}

impl Neural {
    pub fn installed(&self) -> bool {
        local_tts::is_installed(&model_dir())
    }

    pub fn loaded(&self) -> Option<Arc<LocalVoice>> {
        self.voice.lock().unwrap().clone()
    }

    pub fn interrupt(&self) {
        if let Some(v) = self.loaded() {
            v.interrupt();
        }
    }

    /// Load the model once (1–3 s), then reuse it.
    pub async fn ensure(core: &Arc<Core>) -> anyhow::Result<Arc<LocalVoice>> {
        if let Some(v) = core.neural.loaded() {
            return Ok(v);
        }
        let _g = core.neural.loading.lock().await;
        if let Some(v) = core.neural.loaded() {
            return Ok(v);
        }
        if !core.neural.installed() {
            anyhow::bail!("the natural voice isn't downloaded yet (Settings → Voice)");
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<TtsEvent>();
        let dir = model_dir();
        let v = tokio::task::spawn_blocking(move || LocalVoice::start(&dir, tx)).await??;
        let v = Arc::new(v);
        *core.neural.voice.lock().unwrap() = Some(v.clone());
        let c = core.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    // Turn 0 is used for acknowledgements and tests: no pacing.
                    TtsEvent::Started { turn, .. } | TtsEvent::Ended { turn, .. } if turn == 0 => {}
                    TtsEvent::Started { turn, line } => c.emit(json!({"type": "line_start", "turn": turn, "line": line})),
                    TtsEvent::Ended { turn, line } => c.emit(json!({"type": "line_end", "turn": turn, "line": line})),
                    TtsEvent::Failed { turn, line, error } => {
                        tracing::warn!("natural voice line {line}: {error}");
                        if turn != 0 {
                            c.emit(json!({"type": "voice_fallback", "turn": turn, "line": line}));
                        }
                    }
                }
            }
        });
        Ok(v)
    }

    /// Load in the background when the natural voice is chosen (startup / settings change).
    pub fn preload(core: &Arc<Core>) {
        if core.settings().voice_mode != crate::settings::VoiceMode::Neural || !core.neural.installed() || core.neural.loaded().is_some() {
            return;
        }
        let c = core.clone();
        tokio::spawn(async move {
            if let Err(e) = Neural::ensure(&c).await {
                tracing::warn!("natural voice preload: {e:#}");
            }
        });
    }

    pub fn opts(core: &Core) -> SpeakOpts {
        let s = core.settings();
        SpeakOpts { voice: s.neural_voice.clone(), speed: s.local_rate, steps: s.neural_steps as usize, lang: s.neural_lang.clone() }
    }

    /// Speak a line of an answer. Falls back to the Mac voice if the model isn't available.
    pub async fn speak(core: &Arc<Core>, turn: u64, line: usize, text: &str) {
        match Neural::ensure(core).await {
            Ok(v) => v.speak(turn, line, text, &Neural::opts(core)),
            Err(e) => {
                tracing::warn!("natural voice: {e:#}");
                if line == 0 {
                    core.emit(json!({"type": "toast", "message": format!("Natural voice unavailable ({e}); using the Mac voice.")}));
                }
                core.emit(json!({"type": "voice_fallback", "turn": turn, "line": line}));
            }
        }
    }

    pub fn download(core: &Arc<Core>) {
        if core.neural.downloading.swap(true, Ordering::SeqCst) {
            return;
        }
        *core.neural.error.lock().unwrap() = None;
        let c = core.clone();
        tokio::spawn(async move {
            let c2 = c.clone();
            let r = local_tts::install(model_dir(), move |done, _total| c2.neural.downloaded.store(done, Ordering::SeqCst)).await;
            c.neural.downloading.store(false, Ordering::SeqCst);
            match r {
                Ok(()) => {
                    tracing::info!("natural voice downloaded");
                    Neural::preload(&c);
                }
                Err(e) => {
                    tracing::warn!("natural voice download: {e:#}");
                    *c.neural.error.lock().unwrap() = Some(format!("{e:#}"));
                }
            }
        });
    }

    pub fn status(&self) -> Value {
        json!({
            "installed": self.installed(),
            "loaded": self.loaded().is_some(),
            "downloading": self.downloading.load(Ordering::SeqCst),
            "downloaded": self.downloaded.load(Ordering::SeqCst),
            "total": local_tts::total_bytes(),
            "error": self.error.lock().unwrap().clone(),
            "last_synth_ms": self.loaded().map(|v| v.last_synth_ms.load(Ordering::SeqCst)),
            "voices": local_tts::VOICES,
        })
    }
}
