//! On-device speech-to-text with Apple's Speech framework (no download, free, private).
//!
//! Key-down → start the mic tap and a recognition task (partials stream in).
//! Key-up → stop audio, `endAudio()`, and take the final result (usually 100–300 ms), or the
//! latest partial if the final is slow.

use std::ptr::NonNull;
use std::sync::mpsc as smpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::AllocAnyThread;
use objc2_avf_audio::{AVAudioEngine, AVAudioPCMBuffer, AVAudioTime};
use objc2_foundation::{NSError, NSString};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask, SFSpeechRecognizer,
    SFSpeechRecognizerAuthorizationStatus,
};

#[derive(Debug, Clone, PartialEq)]
pub enum SttEvent {
    Partial(String),
    Level(f32),
}

enum Cmd {
    Start { hints: Vec<String> },
    Stop { reply: smpsc::Sender<String> },
    Cancel,
}

#[derive(Clone)]
pub struct Stt {
    tx: smpsc::Sender<Cmd>,
}

struct Shared {
    latest: Mutex<String>,
    final_text: Mutex<Option<String>>,
}

/// Set when macOS refuses speech recognition because Siri and Dictation are turned off.
static DICTATION_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn dictation_off() -> bool {
    DICTATION_OFF.load(std::sync::atomic::Ordering::SeqCst)
}

pub fn open_dictation_settings() {
    let _ = std::process::Command::new("open").arg("x-apple.systempreferences:com.apple.Keyboard-Settings.extension").spawn();
}

pub fn authorization() -> &'static str {
    let s = unsafe { SFSpeechRecognizer::authorizationStatus() };
    match s {
        SFSpeechRecognizerAuthorizationStatus::Authorized => "granted",
        SFSpeechRecognizerAuthorizationStatus::Denied => "denied",
        SFSpeechRecognizerAuthorizationStatus::Restricted => "restricted",
        _ => "not_determined",
    }
}

pub fn request_authorization() {
    let block = RcBlock::new(|_s: SFSpeechRecognizerAuthorizationStatus| {});
    unsafe { SFSpeechRecognizer::requestAuthorization(&block) };
}

/// Debug-only test audio (dev tools socket): mono f32 samples at the mic's rate that replace
/// the mic input until they run out. Lets talk mode and push-to-talk be tested end to end on a
/// machine whose mic gives silence (remote session, no speaker-to-mic path).
static TEST_AUDIO: Mutex<Option<(Vec<f32>, usize)>> = Mutex::new(None);

/// Queue a 32-bit float mono WAV (e.g. `say -o q.wav --data-format=LEF32@48000 "…"`) to be fed
/// to the recognizer in place of the mic. Returns the duration in seconds.
pub fn inject_test_audio(path: &std::path::Path) -> anyhow::Result<f64> {
    let bytes = std::fs::read(path)?;
    anyhow::ensure!(bytes.len() > 44 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE", "not a WAV file");
    let (mut i, mut rate, mut fmt_ok, mut data) = (12usize, 0u32, false, None);
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap()) as usize;
        let body = &bytes[i + 8..(i + 8 + len).min(bytes.len())];
        if id == b"fmt " && body.len() >= 16 {
            let tag = u16::from_le_bytes([body[0], body[1]]);
            let ch = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            let bits = u16::from_le_bytes([body[14], body[15]]);
            fmt_ok = (tag == 3 || tag == 0xFFFE) && ch == 1 && bits == 32;
        } else if id == b"data" {
            data = Some(body);
        }
        i += 8 + len + (len & 1);
    }
    anyhow::ensure!(fmt_ok, "need mono 32-bit float WAV");
    let data = data.ok_or_else(|| anyhow::anyhow!("no data chunk"))?;
    let samples: Vec<f32> = data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
    let secs = samples.len() as f64 / rate.max(1) as f64;
    *TEST_AUDIO.lock().unwrap() = Some((samples, 0));
    tracing::info!("stt: test audio queued ({secs:.1} s at {rate} Hz)");
    Ok(secs)
}

impl Stt {
    /// Spawn the STT worker. `events` receives partials and mic levels while listening.
    pub fn spawn(events: tokio::sync::mpsc::UnboundedSender<SttEvent>) -> Self {
        let (tx, rx) = smpsc::channel::<Cmd>();
        std::thread::Builder::new()
            .name("kite-stt".into())
            .spawn(move || worker(rx, events))
            .expect("stt thread");
        Self { tx }
    }

    pub fn start(&self, hints: Vec<String>) {
        let _ = self.tx.send(Cmd::Start { hints });
    }

    /// Stop listening and get the transcript (blocking up to ~0.7 s; call via spawn_blocking).
    pub fn stop(&self) -> String {
        let (reply, rx) = smpsc::channel();
        if self.tx.send(Cmd::Stop { reply }).is_err() {
            return String::new();
        }
        rx.recv_timeout(Duration::from_millis(1500)).unwrap_or_default()
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(Cmd::Cancel);
    }
}

struct Session {
    engine: Retained<AVAudioEngine>,
    request: Retained<SFSpeechAudioBufferRecognitionRequest>,
    task: Retained<SFSpeechRecognitionTask>,
    shared: Arc<Shared>,
}

fn worker(rx: smpsc::Receiver<Cmd>, events: tokio::sync::mpsc::UnboundedSender<SttEvent>) {
    let recognizer: Option<Retained<SFSpeechRecognizer>> = unsafe { SFSpeechRecognizer::init(SFSpeechRecognizer::alloc()) };
    let mut session: Option<Session> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Start { hints } => {
                if let Some(s) = session.take() {
                    stop_session(&s);
                    unsafe { s.task.cancel() };
                }
                let Some(rec) = recognizer.as_ref() else {
                    tracing::warn!("speech recognizer unavailable for this language");
                    continue;
                };
                match start_session(rec, &hints, events.clone()) {
                    Ok(s) => session = Some(s),
                    Err(e) => tracing::warn!("stt start failed: {e}"),
                }
            }
            Cmd::Stop { reply } => {
                let Some(s) = session.take() else {
                    let _ = reply.send(String::new());
                    continue;
                };
                stop_session(&s);
                unsafe { s.request.endAudio() };
                // Wait briefly for the final result; fall back to the latest partial.
                let t0 = Instant::now();
                let text = loop {
                    if let Some(f) = s.shared.final_text.lock().unwrap().clone() {
                        break f;
                    }
                    if t0.elapsed() > Duration::from_millis(700) {
                        break s.shared.latest.lock().unwrap().clone();
                    }
                    std::thread::sleep(Duration::from_millis(15));
                };
                // Dictation can be anything the user says into any app: log only its length (L1).
                tracing::info!("stt final in {:?}: {} chars", t0.elapsed(), text.chars().count());
                let _ = reply.send(text);
                unsafe { s.task.finish() };
            }
            Cmd::Cancel => {
                if let Some(s) = session.take() {
                    stop_session(&s);
                    unsafe { s.task.cancel() };
                }
            }
        }
    }
}

fn stop_session(s: &Session) {
    unsafe {
        s.engine.stop();
        s.engine.inputNode().removeTapOnBus(0);
    }
}

fn start_session(
    rec: &SFSpeechRecognizer,
    hints: &[String],
    events: tokio::sync::mpsc::UnboundedSender<SttEvent>,
) -> anyhow::Result<Session> {
    unsafe {
        let request = SFSpeechAudioBufferRecognitionRequest::new();
        request.setShouldReportPartialResults(true);
        request.setAddsPunctuation(true);
        if rec.supportsOnDeviceRecognition() {
            request.setRequiresOnDeviceRecognition(true);
        }
        if !hints.is_empty() {
            let strs: Vec<Retained<NSString>> = hints.iter().take(50).map(|h| NSString::from_str(h)).collect();
            let arr = objc2_foundation::NSArray::from_retained_slice(&strs);
            request.setContextualStrings(&arr);
        }

        let shared = Arc::new(Shared { latest: Mutex::new(String::new()), final_text: Mutex::new(None) });
        let sh = shared.clone();
        let ev = events.clone();
        let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, err: *mut NSError| {
            if let Some(r) = result.as_ref() {
                DICTATION_OFF.store(false, std::sync::atomic::Ordering::SeqCst);
                let text = r.bestTranscription().formattedString().to_string();
                *sh.latest.lock().unwrap() = text.clone();
                let _ = ev.send(SttEvent::Partial(text.clone()));
                if r.isFinal() {
                    *sh.final_text.lock().unwrap() = Some(text);
                }
            }
            if let Some(e) = err.as_ref() {
                let msg = e.localizedDescription().to_string();
                tracing::warn!("stt error: {} (domain {}, code {})", msg, e.domain(), e.code());
                if msg.contains("Dictation") || e.code() == 201 {
                    DICTATION_OFF.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                let mut f = sh.final_text.lock().unwrap();
                if f.is_none() {
                    *f = Some(sh.latest.lock().unwrap().clone());
                }
            }
        });
        let task = rec.recognitionTaskWithRequest_resultHandler(&request, &handler);

        let engine = AVAudioEngine::new();
        let input = engine.inputNode();
        let format = input.outputFormatForBus(0);
        let req2 = request.clone();
        let last_level = Mutex::new(Instant::now());
        tracing::info!("stt: mic format {} Hz, {} ch", format.sampleRate(), format.channelCount());
        let tap = RcBlock::new(move |buf: NonNull<AVAudioPCMBuffer>, _when: NonNull<AVAudioTime>| {
            let b = buf.as_ref();
            {
                let mut t = TEST_AUDIO.lock().unwrap();
                if let Some((samples, pos)) = t.as_mut() {
                    let n = b.frameLength() as usize;
                    let data = b.floatChannelData();
                    if !data.is_null() && n > 0 {
                        let ch0 = std::slice::from_raw_parts_mut((*data).as_ptr(), n);
                        let take = n.min(samples.len() - *pos);
                        ch0[..take].copy_from_slice(&samples[*pos..*pos + take]);
                        *pos += take;
                    }
                    if *pos >= samples.len() {
                        *t = None;
                    }
                }
            }
            req2.appendAudioPCMBuffer(b);
            let mut last = last_level.lock().unwrap();
            if last.elapsed() >= Duration::from_millis(50) {
                *last = Instant::now();
                let n = b.frameLength() as usize;
                let data = b.floatChannelData();
                if !data.is_null() && n > 0 {
                    let ch0 = *data;
                    let samples = std::slice::from_raw_parts(ch0.as_ptr(), n);
                    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / n as f32).sqrt();
                    let _ = events.send(SttEvent::Level(rms));
                }
            }
        });
        input.installTapOnBus_bufferSize_format_block(0, 1024, Some(&format), RcBlock::as_ptr(&tap));
        engine.prepare();
        engine.startAndReturnError().map_err(|e| anyhow::anyhow!("mic start failed: {}", e.localizedDescription()))?;
        // AVAudioNode copies the tap block, so ours can be dropped here.
        drop(tap);
        Ok(Session { engine, request, task, shared })
    }
}
