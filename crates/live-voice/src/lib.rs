//! OpenAI live voice over native WebRTC, brokered by the Codex App Server (ChatGPT sign-in).
//!
//! Why native: inside WKWebView, WebRTC only offers mDNS host candidates until the page has
//! mic access, and ICE never started against OpenAI's ICE-lite servers. A native peer (like
//! the aiortc probe that worked) uses real addresses and plays audio straight to CoreAudio.
//!
//! Flow: build an offer (audio + "oai-events" data channel) → `thread/realtime/start`
//! (WebRTC, v3, a real v3 voice) → apply the SDP answer → decode Opus → speaker.
//! Text to speak goes through `thread/realtime/appendSpeech` (after a verbatim rule).

pub mod opus;

use std::collections::VecDeque;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use codex_rpc::{CodexClient, RealtimeStart};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rtc::interceptor::Registry;
use rtc::media_stream::MediaStreamTrack;
use rtc::peer_connection::configuration::RTCConfigurationBuilder;
use rtc::peer_connection::configuration::interceptor_registry::register_default_interceptors;
use rtc::peer_connection::configuration::media_engine::MediaEngine;
use rtc::peer_connection::sdp::RTCSessionDescription;
use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodingParameters, RTCRtpEncodingParameters, RtpCodecKind};
use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use tokio::sync::mpsc;
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
use webrtc::peer_connection::{PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState, RTCPeerConnectionState};

/// Events for the UI / pacer.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    Connected,
    /// The assistant started making sound (a spoken line began).
    SpeakingStarted,
    /// ~450 ms of silence after speech.
    SpeakingStopped,
    /// Connection lost or failed.
    Closed(String),
}

#[derive(Clone, Default)]
pub struct Options {
    pub voice: String,
    /// Capture the microphone (talk mode). Off = speak-only.
    pub mic: bool,
    /// Test hook: stream this 16-bit mono WAV as the "mic" (then silence).
    pub mic_wav: Option<std::path::PathBuf>,
    /// Let the voice say a short acknowledgement while the backing model works (talk mode).
    pub ack_filler: bool,
    /// Receives every JSON event from the "oai-events" data channel (direct Realtime API).
    pub on_message: Option<mpsc::UnboundedSender<String>>,
    /// Debug: save everything the voice plays (48 kHz mono 16-bit WAV) to this path.
    pub record: Option<std::path::PathBuf>,
}

/// How the SDP offer is exchanged for an answer.
pub enum Signal {
    /// Through the Codex App Server (ChatGPT sign-in): `thread/realtime/start`.
    Codex { client: CodexClient, thread_id: String },
    /// Any other exchange, e.g. the Realtime API with an API key: offer SDP → answer SDP.
    Direct(Box<dyn FnOnce(String) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>> + Send>),
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options").field("voice", &self.voice).field("mic", &self.mic).finish()
    }
}

/// Shared audio output buffer (mono f32 at the device rate).
struct Output {
    buf: Mutex<VecDeque<f32>>,
    device_rate: u32,
}

pub struct LiveVoice {
    pc: Arc<dyn PeerConnection>,
    pub thread_id: String,
    pub connected_in: Duration,
    output: Arc<Output>,
    stop: Arc<AtomicBool>,
    mic_on: Arc<AtomicBool>,
    speaking: Arc<AtomicBool>,
    dc: Arc<dyn webrtc::data_channel::DataChannel>,
}

#[derive(Clone)]
struct Handler {
    gathered: mpsc::UnboundedSender<()>,
    state: mpsc::UnboundedSender<RTCPeerConnectionState>,
    track: mpsc::UnboundedSender<Arc<dyn TrackRemote>>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gathered.send(());
        }
    }
    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.state.send(state);
    }
    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let _ = self.track.send(track);
    }
}

fn local_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "0.0.0.0".into())
}

impl LiveVoice {
    /// Connect live voice on a fresh thread of `client`. `events` gets connection/speaking
    /// updates. Returns once the WebRTC connection is up (or errors after ~15 s).
    pub async fn connect(client: &CodexClient, thread_id: String, opts: Options, events: mpsc::UnboundedSender<VoiceEvent>) -> anyhow::Result<Self> {
        Self::connect_with(Signal::Codex { client: client.clone(), thread_id }, opts, events).await
    }

    /// Connect with any signaling (Codex App Server, or a direct Realtime API exchange).
    pub async fn connect_with(signal: Signal, opts: Options, events: mpsc::UnboundedSender<VoiceEvent>) -> anyhow::Result<Self> {
        let t0 = Instant::now();
        let thread_id = match &signal {
            Signal::Codex { thread_id, .. } => thread_id.clone(),
            Signal::Direct(_) => String::new(),
        };
        let mut media = MediaEngine::default();
        media.register_default_codecs()?;
        let registry = register_default_interceptors(Registry::new(), &mut media)?;
        let (gtx, mut grx) = mpsc::unbounded_channel();
        let (stx, mut srx) = mpsc::unbounded_channel();
        let (ttx, mut trx) = mpsc::unbounded_channel();
        let handler = Arc::new(Handler { gathered: gtx, state: stx, track: ttx });
        let runtime = webrtc::runtime::default_runtime().ok_or_else(|| anyhow::anyhow!("no webrtc runtime"))?;
        let pc: Arc<dyn PeerConnection> = Arc::new(
            PeerConnectionBuilder::new()
                .with_configuration(RTCConfigurationBuilder::new().build())
                .with_media_engine(media)
                .with_interceptor_registry(registry)
                .with_handler(handler)
                .with_runtime(runtime)
                .with_udp_addrs(vec![format!("{}:0", local_ip())])
                .build()
                .await?,
        );

        // Audio: always send a track (the live voice only runs turns with inbound audio);
        // it carries the mic in talk mode and silence otherwise.
        let mut mic_track: Option<Arc<TrackLocalStaticSample>> = None;
        let ssrc: u32 = rand_u32();
        if true {
            let codec = rtc::rtp_transceiver::rtp_sender::RTCRtpCodec {
                mime_type: "audio/opus".into(),
                clock_rate: 48_000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
                rtcp_feedback: vec![],
            };
            let track = Arc::new(TrackLocalStaticSample::new(
                Instant::now(),
                MediaStreamTrack::new(
                    "Kite".into(),
                    "mic".into(),
                    "mic".into(),
                    RtpCodecKind::Audio,
                    vec![RTCRtpEncodingParameters {
                        rtp_coding_parameters: RTCRtpCodingParameters { ssrc: Some(ssrc), ..Default::default() },
                        codec,
                        ..Default::default()
                    }],
                ),
            )?);
            pc.add_track(track.clone() as Arc<dyn TrackLocal>).await?;
            mic_track = Some(track);
        } else {
            pc.add_transceiver_from_kind(
                RtpCodecKind::Audio,
                Some(RTCRtpTransceiverInit { direction: RTCRtpTransceiverDirection::Recvonly, streams: vec![], send_encodings: vec![] }),
            )
            .await?;
        }
        let dc = pc.create_data_channel("oai-events", None).await?;
        {
            let dc = dc.clone();
            let on_message = opts.on_message.clone();
            tokio::spawn(async move {
                while let Some(ev) = dc.poll().await {
                    match ev {
                        webrtc::data_channel::DataChannelEvent::OnOpen => tracing::info!("live voice: data channel open"),
                        webrtc::data_channel::DataChannelEvent::OnMessage(m) => {
                            let txt = String::from_utf8_lossy(&m.data);
                            let ty = txt.split("\"type\":\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or("?").to_owned();
                            tracing::debug!("live voice event: {ty}");
                            if let Some(tx) = &on_message {
                                let _ = tx.send(txt.into_owned());
                            }
                        }
                        other => tracing::info!("live voice: data channel {other:?}"),
                    }
                }
            });
        }

        let offer = pc.create_offer(None).await?;
        pc.set_local_description(offer).await?;
        let _ = tokio::time::timeout(Duration::from_secs(3), grx.recv()).await;
        let local = pc.local_description().await.ok_or_else(|| anyhow::anyhow!("no local description"))?;

        let answer = match signal {
            Signal::Codex { client, thread_id } => client
                .realtime_start(
                    &RealtimeStart {
                        thread_id,
                        offer_sdp: local.sdp.clone(),
                        voice: Some(opts.voice.clone()),
                        output_modality: "audio".into(),
                        ack_filler: opts.ack_filler,
                    },
                    Duration::from_secs(20),
                )
                .await
                .map_err(|e| anyhow::anyhow!(codex_rpc::explain_realtime_error(&e.to_string())))?,
            Signal::Direct(exchange) => exchange(local.sdp.clone()).await?,
        };
        pc.set_remote_description(RTCSessionDescription::answer(answer)?).await?;

        // Wait for the connection.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            match tokio::time::timeout_at(deadline, srx.recv()).await {
                Ok(Some(RTCPeerConnectionState::Connected)) => break,
                Ok(Some(RTCPeerConnectionState::Failed)) | Ok(Some(RTCPeerConnectionState::Closed)) => anyhow::bail!("live voice connection failed"),
                Ok(Some(_)) => continue,
                Ok(None) => anyhow::bail!("live voice handler dropped"),
                Err(_) => anyhow::bail!("live voice connection timed out"),
            }
        }
        let connected_in = t0.elapsed();
        let _ = events.send(VoiceEvent::Connected);

        let stop = Arc::new(AtomicBool::new(false));
        let speaking = Arc::new(AtomicBool::new(false));
        let mic_on = Arc::new(AtomicBool::new(opts.mic));
        let output = start_output(stop.clone())?;
        tracing::info!("live voice: audio output ready ({} Hz)", output.device_rate);

        // Connection state watcher.
        {
            let (ev, stop) = (events.clone(), stop.clone());
            tokio::spawn(async move {
                while let Some(s) = srx.recv().await {
                    if matches!(s, RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed | RTCPeerConnectionState::Disconnected) {
                        let _ = ev.send(VoiceEvent::Closed(format!("{s}")));
                        stop.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            });
        }
        // Remote audio → decode → speaker, with speaking detection.
        {
            let (out, ev, stop, speaking) = (output.clone(), events.clone(), stop.clone(), speaking.clone());
            let record = opts.record.clone();
            tokio::spawn(async move {
                let Some(track) = trx.recv().await else { return };
                let mut rec: Vec<i16> = Vec::new();
                tracing::info!("live voice: remote track arrived");
                let mut packets = 0u64;
                let mut decode_errs = 0u64;
                let mut dec = match opus::Decoder::new(48_000, 2) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::warn!("{e}");
                        return;
                    }
                };
                let mut pcm = Vec::new();
                let mut last_loud = Instant::now() - Duration::from_secs(5);
                let ratio = out.device_rate as f64 / 48_000.0;
                while let Some(evt) = track.poll().await {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let TrackRemoteEvent::OnRtpPacket(pkt) = evt else {
                        tracing::debug!("live voice track event (non-RTP)");
                        continue;
                    };
                    packets += 1;
                    if packets == 1 || packets % 250 == 0 {
                        tracing::info!("live voice: {packets} rtp packets ({} bytes last, pt {})", pkt.payload.len(), pkt.header.payload_type);
                    }
                    if pkt.payload.is_empty() {
                        continue;
                    }
                    let n = match dec.decode(&pkt.payload, &mut pcm) {
                        Ok(n) => n,
                        Err(e) => {
                            decode_errs += 1;
                            if decode_errs < 3 {
                                tracing::warn!("live voice decode: {e}");
                            }
                            continue;
                        }
                    };
                    // Stereo → mono, then resample to the device rate.
                    let mono: Vec<f32> = (0..n).map(|i| (pcm[2 * i] + pcm[2 * i + 1]) * 0.5).collect();
                    if let Some(path) = &record {
                        rec.extend(mono.iter().map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16));
                        if packets % 250 == 0 {
                            write_wav(path, &rec, 48_000);
                        }
                    }
                    let peak = mono.iter().fold(0f32, |m, v| m.max(v.abs()));
                    let now = Instant::now();
                    if peak > 0.02 {
                        last_loud = now;
                        if !speaking.swap(true, Ordering::SeqCst) {
                            let _ = ev.send(VoiceEvent::SpeakingStarted);
                        }
                    } else if speaking.load(Ordering::SeqCst) && now.duration_since(last_loud) > Duration::from_millis(450) {
                        speaking.store(false, Ordering::SeqCst);
                        let _ = ev.send(VoiceEvent::SpeakingStopped);
                    }
                    let res = resample_linear(&mono, ratio);
                    let mut b = out.buf.lock().unwrap();
                    b.extend(res);
                    // Never let latency build up beyond ~400 ms.
                    let cap = (out.device_rate as usize * 2) / 5;
                    while b.len() > cap {
                        b.pop_front();
                    }
                }
                if let Some(path) = &record {
                    write_wav(path, &rec, 48_000);
                    tracing::info!("live voice: recorded {:.1} s to {}", rec.len() as f64 / 48_000.0, path.display());
                }
            });
        }
        // Talk mode: mic → Opus → track (muted while the assistant speaks, to avoid echo).
        if let Some(track) = mic_track {
            if let Some(wav) = &opts.mic_wav {
                start_wav(track, ssrc, stop.clone(), wav.clone())?;
            } else if opts.mic {
                start_mic(track, ssrc, stop.clone(), mic_on.clone(), speaking.clone())?;
            } else {
                start_silence(track, ssrc, stop.clone());
            }
        }

        tracing::info!("live voice: ready");
        Ok(Self { pc, thread_id, connected_in, output, stop, mic_on, speaking, dc })
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking.load(Ordering::SeqCst)
    }

    pub fn is_alive(&self) -> bool {
        !self.stop.load(Ordering::SeqCst)
    }

    pub fn set_mic(&self, on: bool) {
        self.mic_on.store(on, Ordering::SeqCst);
    }

    /// Send a JSON event on the "oai-events" data channel (direct Realtime API sessions).
    pub async fn send_event(&self, event: &str) -> anyhow::Result<()> {
        self.dc.send_text(event).await.map_err(|e| anyhow::anyhow!("data channel: {e}"))
    }

    /// Drop queued audio immediately (barge-in).
    pub fn flush(&self) {
        self.output.buf.lock().unwrap().clear();
    }

    pub async fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.pc.close().await;
    }
}

fn rand_u32() -> u32 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (t.as_nanos() as u32) ^ 0x9E37_79B9 ^ std::process::id()
}

/// Linear resampler (good enough for speech).
/// Debug recording helper: 16-bit mono PCM WAV.
fn write_wav(path: &std::path::Path, samples: &[i16], rate: u32) {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for v in samples {
        b.extend_from_slice(&v.to_le_bytes());
    }
    let _ = std::fs::write(path, b);
}

pub fn resample_linear(input: &[f32], ratio: f64) -> Vec<f32> {
    if (ratio - 1.0).abs() < 1e-6 || input.is_empty() {
        return input.to_vec();
    }
    let out_len = ((input.len() as f64) * ratio).round() as usize;
    (0..out_len)
        .map(|i| {
            let src = i as f64 / ratio;
            let i0 = src.floor() as usize;
            let i1 = (i0 + 1).min(input.len() - 1);
            let f = (src - i0 as f64) as f32;
            input[i0.min(input.len() - 1)] * (1.0 - f) + input[i1] * f
        })
        .collect()
}

/// Start the speaker stream on a dedicated thread (cpal streams aren't Send).
fn start_output(stop: Arc<AtomicBool>) -> anyhow::Result<Arc<Output>> {
    let (tx, rx) = std::sync::mpsc::channel::<anyhow::Result<Arc<Output>>>();
    std::thread::Builder::new().name("kite-voice-out".into()).spawn(move || {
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
        let out = Arc::new(Output { buf: Mutex::new(VecDeque::with_capacity(48_000)), device_rate: rate });
        let o2 = out.clone();
        let stream = dev.build_output_stream(
            cfg.config(),
            move |data: &mut [f32], _| {
                let mut b = o2.buf.lock().unwrap();
                for frame in data.chunks_mut(channels) {
                    let s = b.pop_front().unwrap_or(0.0);
                    for x in frame.iter_mut() {
                        *x = s;
                    }
                }
            },
            |e| tracing::warn!("voice output: {e}"),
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
        let _ = tx.send(Ok(out));
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(stream);
    })?;
    rx.recv_timeout(Duration::from_secs(5)).map_err(|_| anyhow::anyhow!("audio output didn't start"))?
}

/// Capture the mic, encode 20 ms Opus frames and send them; silence while the assistant talks.
fn start_mic(track: Arc<TrackLocalStaticSample>, ssrc: u32, stop: Arc<AtomicBool>, mic_on: Arc<AtomicBool>, speaking: Arc<AtomicBool>) -> anyhow::Result<()> {
    let (ftx, mut frx) = mpsc::unbounded_channel::<Vec<u8>>();
    std::thread::Builder::new().name("kite-voice-mic".into()).spawn(move || {
        let host = cpal::default_host();
        let Some(dev) = host.default_input_device() else { return };
        let Ok(cfg) = dev.default_input_config() else { return };
        let channels = cfg.channels() as usize;
        let ratio = 48_000.0 / cfg.sample_rate() as f64;
        let mut enc = match opus::Encoder::new() {
            Ok(e) => e,
            Err(_) => return,
        };
        let pending = Mutex::new(Vec::<f32>::with_capacity(4800));
        let frames_sent = AtomicU64::new(0);
        let stream = dev.build_input_stream(
            cfg.config(),
            move |data: &[f32], _| {
                let mono: Vec<f32> = data.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect();
                let mut p = pending.lock().unwrap();
                p.extend(resample_linear(&mono, ratio));
                while p.len() >= 960 {
                    let mut frame: Vec<f32> = p.drain(..960).collect();
                    if !mic_on.load(Ordering::Relaxed) || speaking.load(Ordering::Relaxed) {
                        frame.iter_mut().for_each(|s| *s = 0.0);
                    }
                    if let Ok(pkt) = enc.encode(&frame) {
                        frames_sent.fetch_add(1, Ordering::Relaxed);
                        let _ = ftx.send(pkt);
                    }
                }
            },
            |e| tracing::warn!("voice mic: {e}"),
            None,
        );
        let Ok(stream) = stream else { return };
        if stream.play().is_err() {
            return;
        }
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(stream);
    })?;
    tokio::spawn(async move {
        let pt = 111;
        while let Some(pkt) = frx.recv().await {
            let sample = rtc::media::Sample { data: bytes::Bytes::from(pkt), timestamp: Instant::now(), duration: Duration::from_millis(20), packet_timestamp: 0, prev_dropped_packets: 0, prev_padding_packets: 0 };
            if track.write_sample(ssrc, pt, &sample, &[]).await.is_err() {
                break;
            }
        }
    });
    Ok(())
}

/// Test hook: play a 16-bit PCM mono WAV into the call as if spoken, then keep sending silence.
fn start_wav(track: Arc<TrackLocalStaticSample>, ssrc: u32, stop: Arc<AtomicBool>, path: std::path::PathBuf) -> anyhow::Result<()> {
    let bytes = std::fs::read(&path)?;
    anyhow::ensure!(bytes.len() > 44 && &bytes[0..4] == b"RIFF", "not a WAV file");
    let fmt = bytes.windows(4).position(|w| w == b"fmt ").ok_or_else(|| anyhow::anyhow!("no fmt chunk"))?;
    let rate = u32::from_le_bytes(bytes[fmt + 12..fmt + 16].try_into()?);
    anyhow::ensure!((8_000..=192_000).contains(&rate), "unsupported WAV sample rate {rate}");
    let data_at = bytes.windows(4).position(|w| w == b"data").ok_or_else(|| anyhow::anyhow!("no data chunk"))? + 8;
    let pcm: Vec<f32> = bytes[data_at..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
    // 3 s of silence first so the session is fully set up before the "user" speaks.
    let mut samples = vec![0.0f32; 48_000 * 3];
    samples.extend(resample_linear(&pcm, 48_000.0 / rate as f64));
    samples.extend(std::iter::repeat_n(0.0, 48_000)); // 1 s of trailing silence for end-of-turn
    tokio::spawn(async move {
        let Ok(mut enc) = opus::Encoder::new() else { return };
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        let mut pos = 0usize;
        while !stop.load(Ordering::SeqCst) {
            tick.tick().await;
            let frame: Vec<f32> = if pos + 960 <= samples.len() { samples[pos..pos + 960].to_vec() } else { vec![0.0; 960] };
            pos += 960;
            let Ok(pkt) = enc.encode(&frame) else { break };
            let sample = rtc::media::Sample { data: bytes::Bytes::from(pkt), timestamp: Instant::now(), duration: Duration::from_millis(20), packet_timestamp: 0, prev_dropped_packets: 0, prev_padding_packets: 0 };
            if track.write_sample(ssrc, 111, &sample, &[]).await.is_err() {
                break;
            }
        }
    });
    Ok(())
}

/// Keep a steady 20 ms stream of Opus silence flowing (speak-only mode).
fn start_silence(track: Arc<TrackLocalStaticSample>, ssrc: u32, stop: Arc<AtomicBool>) {
    tokio::spawn(async move {
        let Ok(mut enc) = opus::Encoder::new() else { return };
        let Ok(pkt) = enc.encode(&[0.0f32; 960]) else { return };
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        while !stop.load(Ordering::SeqCst) {
            tick.tick().await;
            let sample = rtc::media::Sample { data: bytes::Bytes::from(pkt.clone()), timestamp: Instant::now(), duration: Duration::from_millis(20), packet_timestamp: 0, prev_dropped_packets: 0, prev_padding_packets: 0 };
            if track.write_sample(ssrc, 111, &sample, &[]).await.is_err() {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples() {
        let x: Vec<f32> = (0..480).map(|i| i as f32).collect();
        assert_eq!(resample_linear(&x, 44_100.0 / 48_000.0).len(), 441);
        assert_eq!(resample_linear(&x, 1.0).len(), 480);
    }
}
