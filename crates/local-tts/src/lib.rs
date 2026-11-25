//! On-device neural voice for Kite: Supertonic 3 on ONNX Runtime, synthesized one spoken
//! line at a time on a worker thread and played gaplessly. Line start/end events let the
//! overlay draw in step with the voice, the same way the OpenAI voice does.

pub mod download;
pub mod player;
pub mod supertonic;
pub mod text;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

pub use download::{VOICES, install, is_installed, total_bytes};
pub use player::Player;
pub use supertonic::{Style, Supertonic};

#[derive(Debug, Clone, PartialEq)]
pub enum TtsEvent {
    Started { turn: u64, line: usize },
    Ended { turn: u64, line: usize },
    Failed { turn: u64, line: usize, error: String },
}

#[derive(Debug, Clone)]
pub struct SpeakOpts {
    /// Preset voice: F1–F5, M1–M5.
    pub voice: String,
    /// 1.0 = normal; higher is faster.
    pub speed: f32,
    /// Denoising steps: 4 (fastest) … 10 (best).
    pub steps: usize,
    /// Language code, or "auto" (guess from the script, else English).
    pub lang: String,
}

impl Default for SpeakOpts {
    fn default() -> Self {
        Self { voice: "F1".into(), speed: 1.05, steps: 6, lang: "auto".into() }
    }
}

struct Job {
    gen_id: u64,
    turn: u64,
    line: usize,
    text: String,
    opts: SpeakOpts,
}

pub struct LocalVoice {
    jobs: std::sync::mpsc::Sender<Job>,
    gen_id: Arc<AtomicU64>,
    player: Arc<Player>,
    pub load_ms: u128,
    pub last_synth_ms: Arc<AtomicU64>,
    pending: Arc<AtomicUsize>,
}

impl LocalVoice {
    /// Load the model (blocking, ~1–3 s) and open the speaker. Call from a blocking thread.
    pub fn start(model_dir: &Path, events: UnboundedSender<TtsEvent>) -> anyhow::Result<Self> {
        let t0 = Instant::now();
        let engine = Supertonic::load(model_dir)?;
        let player = Arc::new(Player::start(events.clone())?);
        // Warm up ONNX Runtime so the first real line isn't slow.
        if let Ok(style) = engine.style("F1") {
            let _ = engine.synth("Hi.", "en", &style, 2, 1.0);
        }
        let load_ms = t0.elapsed().as_millis();
        tracing::info!("local voice ready in {load_ms} ms");
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let gen_id = Arc::new(AtomicU64::new(0));
        let last_synth_ms = Arc::new(AtomicU64::new(0));
        let pending = Arc::new(AtomicUsize::new(0));
        let (g, p, last, pend) = (gen_id.clone(), player.clone(), last_synth_ms.clone(), pending.clone());
        std::thread::Builder::new().name("kite-tts".into()).spawn(move || {
            let mut styles: HashMap<String, Style> = HashMap::new();
            while let Ok(job) = rx.recv() {
                let _done = Defer(&pend);
                if job.gen_id != g.load(Ordering::SeqCst) {
                    continue;
                }
                let style = match styles.get(&job.opts.voice) {
                    Some(s) => s.clone(),
                    None => match engine.style(&job.opts.voice).or_else(|_| engine.style("F1")) {
                        Ok(s) => {
                            styles.insert(job.opts.voice.clone(), s.clone());
                            s
                        }
                        Err(e) => {
                            let _ = events.send(TtsEvent::Failed { turn: job.turn, line: job.line, error: format!("{e:#}") });
                            continue;
                        }
                    },
                };
                let lang = if job.opts.lang == "auto" { text::detect_lang(&job.text, "en") } else { text::detect_lang(&job.text, &job.opts.lang) };
                let t = Instant::now();
                match engine.synth(&job.text, &lang, &style, job.opts.steps.clamp(2, 12), job.opts.speed.clamp(0.6, 1.8)) {
                    Ok(wav) if job.gen_id == g.load(Ordering::SeqCst) => {
                        last.store(t.elapsed().as_millis() as u64, Ordering::SeqCst);
                        tracing::debug!("tts line {} synth {:?} ({} samples)", job.line, t.elapsed(), wav.len());
                        p.push(job.turn, job.line, &wav, engine.sample_rate());
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let _ = events.send(TtsEvent::Failed { turn: job.turn, line: job.line, error: format!("{e:#}") });
                    }
                }
            }
        })?;
        Ok(Self { jobs: tx, gen_id, player, load_ms, last_synth_ms, pending })
    }

    /// Queue a line. Lines play in the order they're queued.
    pub fn speak(&self, turn: u64, line: usize, text: &str, opts: &SpeakOpts) {
        self.pending.fetch_add(1, Ordering::SeqCst);
        let _ = self.jobs.send(Job { gen_id: self.gen_id.load(Ordering::SeqCst), turn, line, text: text.to_owned(), opts: opts.clone() });
    }

    /// Barge-in: drop queued and playing audio.
    pub fn interrupt(&self) {
        self.gen_id.fetch_add(1, Ordering::SeqCst);
        self.player.flush();
    }

    /// Speaking now or lines still being synthesized.
    pub fn is_playing(&self) -> bool {
        self.pending.load(Ordering::SeqCst) > 0 || self.player.is_playing()
    }
}

struct Defer<'a>(&'a AtomicUsize);
impl Drop for Defer<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Wait helper for examples/tests.
pub fn wait_idle(v: &LocalVoice, max: Duration) {
    let t = Instant::now();
    std::thread::sleep(Duration::from_millis(200));
    while v.is_playing() && t.elapsed() < max {
        std::thread::sleep(Duration::from_millis(50));
    }
}
