//! Gapless speaker queue: segments (one per spoken line) play back to back; the audio thread
//! reports when each one starts and ends so drawings can follow the voice.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tokio::sync::mpsc::UnboundedSender;

use crate::TtsEvent;

struct Seg {
    turn: u64,
    line: usize,
    samples: Vec<f32>,
    pos: usize,
    started: bool,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Seg>,
}

pub struct Player {
    state: Arc<Mutex<State>>,
    pub device_rate: u32,
    stop: Arc<AtomicBool>,
}

impl Player {
    /// Open the default output device on its own thread (cpal streams aren't Send).
    pub fn start(events: UnboundedSender<TtsEvent>) -> anyhow::Result<Self> {
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<anyhow::Result<u32>>();
        let (st, sp) = (state.clone(), stop.clone());
        std::thread::Builder::new().name("kite-tts-out".into()).spawn(move || {
            let host = cpal::default_host();
            let Some(dev) = host.default_output_device() else {
                let _ = tx.send(Err(anyhow::anyhow!("no audio output device")));
                return;
            };
            let cfg = match dev.default_output_config() {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(Err(anyhow::anyhow!("output config: {e}")));
                    return;
                }
            };
            let channels = cfg.channels() as usize;
            let rate = cfg.sample_rate();
            let stream = dev.build_output_stream(
                cfg.config(),
                move |data: &mut [f32], _| {
                    let mut s = st.lock().unwrap();
                    for frame in data.chunks_mut(channels) {
                        let mut v = 0.0;
                        while let Some(seg) = s.queue.front_mut() {
                            if !seg.started {
                                seg.started = true;
                                let _ = events.send(TtsEvent::Started { turn: seg.turn, line: seg.line });
                            }
                            if seg.pos < seg.samples.len() {
                                v = seg.samples[seg.pos];
                                seg.pos += 1;
                                break;
                            }
                            let _ = events.send(TtsEvent::Ended { turn: seg.turn, line: seg.line });
                            s.queue.pop_front();
                        }
                        for x in frame.iter_mut() {
                            *x = v;
                        }
                    }
                },
                |e| tracing::warn!("tts output: {e}"),
                None,
            );
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    let _ = tx.send(Err(anyhow::anyhow!("output stream: {e}")));
                    return;
                }
            };
            if let Err(e) = stream.play() {
                let _ = tx.send(Err(anyhow::anyhow!("output play: {e}")));
                return;
            }
            let _ = tx.send(Ok(rate));
            while !sp.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(100));
            }
            drop(stream);
        })?;
        let device_rate = rx.recv_timeout(Duration::from_secs(5)).map_err(|_| anyhow::anyhow!("audio output didn't start"))??;
        Ok(Self { state, device_rate, stop })
    }

    /// Queue a line (samples at `rate`; resampled to the device rate here).
    pub fn push(&self, turn: u64, line: usize, samples: &[f32], rate: u32) {
        let samples = resample_linear(samples, self.device_rate as f64 / rate as f64);
        self.state.lock().unwrap().queue.push_back(Seg { turn, line, samples, pos: 0, started: false });
    }

    /// Stop now and drop everything queued.
    pub fn flush(&self) {
        self.state.lock().unwrap().queue.clear();
    }

    pub fn is_playing(&self) -> bool {
        !self.state.lock().unwrap().queue.is_empty()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Linear resampler (fine for speech).
pub fn resample_linear(input: &[f32], ratio: f64) -> Vec<f32> {
    if (ratio - 1.0).abs() < 1e-6 || input.is_empty() {
        return input.to_vec();
    }
    let out_len = ((input.len() as f64) * ratio).round() as usize;
    (0..out_len)
        .map(|i| {
            let src = i as f64 / ratio;
            let i0 = (src.floor() as usize).min(input.len() - 1);
            let i1 = (i0 + 1).min(input.len() - 1);
            let f = (src - i0 as f64) as f32;
            input[i0] * (1.0 - f) + input[i1] * f
        })
        .collect()
}
