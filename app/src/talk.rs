//! Talk mode: a hands-free conversation with the OpenAI live voice (Codex sign-in).
//!
//! The voice hears you over native WebRTC. Its backing Codex model relays anything about
//! your screen (or that needs a drawing or facts) to our `look_and_answer` tool, which runs
//! the normal screen+drawing turn and returns the words to say. Small talk is answered
//! directly by the voice. The mic is muted while the voice speaks (no echo).

use std::sync::Arc;

use codex_rpc::{ServerRequest, ThreadOptions};
use live_voice::{LiveVoice, Options, Signal};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::core::{Codex, Core};

pub const TOOL_NAMESPACE: &str = "kite";
pub const TOOL_NAME: &str = "look_and_answer";

const RELAY: &str = "You are Kite, a friendly screen buddy in a voice conversation. You CAN see the user's screen: look_and_answer \
takes a fresh screenshot, draws on the screen and tells you what to say. For anything about what's on the screen, anything they want \
explained, drawn, compared or taught, or any question that needs real facts, call look_and_answer exactly once with the user's \
complete request in their own words. Your reply must then be EXACTLY the text the tool returns, word for word: do not add to it, \
do not doubt it, and never say you can't see the screen. For greetings and small talk, answer briefly yourself without the tool. \
Never mention tools.";

const PERSONA: &str = "You are Kite, a warm and concise voice buddy that can see and draw on the user's screen. Keep replies short \
and natural. Never say you are ChatGPT or Codex. Do not reply to this message.";

const PERSONA_B: &str = "You are Kite, a warm and concise voice buddy that can see and draw on the user's screen. Keep replies short and natural.";

#[derive(Default)]
pub struct Talk {
    session: Mutex<Option<(LiveVoice, String)>>,
    /// Kite's own hands-free loop (the default talk engine).
    handsfree: Mutex<Option<crate::handsfree::HandsFree>>,
    /// The live voice's own transcription of what the user last said (not the relay model's
    /// paraphrase): the only talk-mode words that may answer a consent or needs-you card.
    heard: std::sync::Mutex<Option<(String, std::time::Instant)>>,
}

impl Talk {
    /// What the user said last (speech recognition of the live voice) and when, if within
    /// `within`. Taken: the same words never answer two things.
    pub fn take_user_words(&self, within: std::time::Duration) -> Option<(String, std::time::Instant)> {
        self.heard.lock().unwrap().take().filter(|(_, at)| at.elapsed() < within)
    }

    fn set_heard(&self, text: &str) {
        let t = text.trim();
        if !t.is_empty() {
            *self.heard.lock().unwrap() = Some((t.to_owned(), std::time::Instant::now()));
        }
    }

    pub async fn is_on(&self) -> bool {
        self.handsfree.lock().await.is_some() || self.session.lock().await.as_ref().is_some_and(|(v, _)| v.is_alive())
    }

    /// True while Kite's own talk loop runs (⌃⌥ then means "interrupt and listen").
    pub async fn handsfree_on(&self) -> bool {
        self.handsfree.lock().await.is_some()
    }

    /// ⌃⌥ during Kite's talk mode: stop the answer and listen now. False if not in that mode.
    pub async fn barge_in(&self) -> bool {
        match self.handsfree.lock().await.as_ref() {
            Some(h) => {
                h.barge_in();
                true
            }
            None => false,
        }
    }

    pub async fn start(core: &Arc<Core>, mic_wav: Option<std::path::PathBuf>) -> anyhow::Result<()> {
        if core.talk.is_on().await {
            return Ok(());
        }
        tracing::info!("talk: starting");
        // Default engine: Kite's own loop (same brain, screen and voice as push-to-talk).
        // A WAV "mic" (tests) only works with the live-voice engine.
        if mic_wav.is_none() && core.settings().talk_engine == crate::settings::TalkEngine::Kite {
            if crate::mac::stt::authorization() != "granted" {
                anyhow::bail!("Talk mode needs Speech Recognition: grant it on Kite's Permissions page.");
            }
            if core.settings().voice_mode == crate::settings::VoiceMode::Neural {
                crate::neural::Neural::preload(core);
            }
            *core.talk.handsfree.lock().await = Some(crate::handsfree::HandsFree::start(core));
            core.emit(json!({"type": "talk", "on": true}));
            tracing::info!("talk mode on (kite engine)");
            return Ok(());
        }
        if core.settings().route == crate::settings::Route::ApiKey {
            return Talk::start_api(core, mic_wav).await;
        }
        let codex = core.ensure_codex().await?;
        tracing::info!("talk: codex ready");
        let s = core.settings();
        let mut o = ThreadOptions::toolless(crate::settings::dir().join("codex-cwd"));
        // The relay must pass Kite's answer through faithfully; the fastest lane model tended to
        // ignore it and say it "can't see the screen", so use the drawing lane's model.
        o.model = Some(s.routing.draw.model.clone());
        o.base_instructions = Some(RELAY.into());
        o.disable_mcp = codex.mcp_off.clone();
        o.dynamic_tools = vec![json!({
            "type": "namespace", "name": TOOL_NAMESPACE, "description": "Kite, the screen buddy that can see and draw on the user's screen.",
            "tools": [{
                "type": "function", "name": TOOL_NAME,
                "description": "Look at the user's screen and answer their request visually (drawings appear on screen). Returns the words to say aloud.",
                "inputSchema": {"type": "object", "properties": {"request": {"type": "string", "description": "The user's request, verbatim."}},
                                "required": ["request"], "additionalProperties": false}
            }]
        })];
        let thread = codex.client.start_thread(&o).await?;
        tracing::info!("talk: relay thread {thread}");
        // Log what the voice heard and said, and what the relay did (debug aid; cheap).
        {
            let mut notes = codex.client.subscribe();
            let t = thread.clone();
            let heard_core = core.clone();
            tokio::spawn(async move {
                while let Ok(n) = notes.recv().await {
                    if n.thread_id() != Some(t.as_str()) {
                        continue;
                    }
                    match codex_rpc::RealtimeEvent::from_notification(&n) {
                        Some(codex_rpc::RealtimeEvent::TranscriptDone { role, text }) => {
                            tracing::info!("talk transcript [{role}]: {text}");
                            if role == "user" {
                                heard_core.talk.set_heard(&text);
                            }
                        }
                        Some(codex_rpc::RealtimeEvent::Error { message }) => tracing::warn!("talk realtime error: {message}"),
                        Some(codex_rpc::RealtimeEvent::Closed { .. }) => break,
                        Some(_) => {}
                        None => {
                            if n.method.starts_with("item/") || n.method.starts_with("turn/") {
                                let mut j = n.params.to_string();
                                j.truncate(400);
                                tracing::info!("talk relay {}: {j}", n.method);
                            }
                        }
                    }
                }
            });
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let voice = LiveVoice::connect(
            &codex.client,
            thread.clone(),
            Options { voice: s.live_voice.clone(), mic: mic_wav.is_none(), mic_wav, ack_filler: true, on_message: None, record: debug_record_path(core) },
            tx,
        )
        .await?;
        tracing::info!("talk: voice connected");
        match tokio::time::timeout(std::time::Duration::from_secs(10), codex.client.realtime_append_text(&thread, PERSONA, None)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("talk persona: {e}"),
            Err(_) => tracing::warn!("talk persona: timed out"),
        }
        tracing::info!("talk mode on (connected in {:?})", voice.connected_in);
        *core.talk.session.lock().await = Some((voice, thread));
        core.emit(json!({"type": "talk", "on": true}));
        let c = core.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    live_voice::VoiceEvent::SpeakingStarted => c.emit(json!({"type": "talk_speaking", "on": true})),
                    live_voice::VoiceEvent::SpeakingStopped => c.emit(json!({"type": "talk_speaking", "on": false})),
                    live_voice::VoiceEvent::Closed(_) => {
                        Talk::stop(&c).await;
                        break;
                    }
                    _ => {}
                }
            }
        });
        Ok(())
    }

    /// Route B: the Realtime API with the user's key. Same idea as route A: the voice model
    /// hears you and calls our `look_and_answer` function for anything about the screen.
    async fn start_api(core: &Arc<Core>, mic_wav: Option<std::path::PathBuf>) -> anyhow::Result<()> {
        let s = core.settings();
        if s.openai_api_key.is_empty() {
            anyhow::bail!("add your OpenAI API key in Settings first");
        }
        let api = openai_api::OpenAi::new(s.openai_api_key.clone());
        let session = json!({
            "type": "realtime",
            "model": s.api_realtime_model,
            "instructions": format!("{PERSONA_B}\n\n{RELAY}"),
            "audio": {
                "output": {"voice": s.api_tts_voice},
                "input": {"turn_detection": {"type": "semantic_vad", "eagerness": "high"}}
            },
            "tools": [{
                "type": "function", "name": TOOL_NAME,
                "description": "Look at the user's screen and answer their request visually (drawings appear on screen). Returns the words to say aloud.",
                "parameters": {"type": "object", "properties": {"request": {"type": "string", "description": "The user's request, verbatim."}}, "required": ["request"]}
            }],
            "tool_choice": "auto"
        });
        let secret = api.realtime_secret_for(session).await?;
        let (mtx, mut mrx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let api2 = api.clone();
        let signal = Signal::Direct(Box::new(move |offer: String| Box::pin(async move { api2.realtime_sdp(&secret, &offer).await })));
        let voice = LiveVoice::connect_with(
            signal,
            Options { voice: s.api_tts_voice.clone(), mic: mic_wav.is_none(), mic_wav, ack_filler: false, on_message: Some(mtx), record: debug_record_path(core) },
            tx,
        )
        .await?;
        tracing::info!("talk mode on (Realtime API, connected in {:?})", voice.connected_in);
        *core.talk.session.lock().await = Some((voice, String::new()));
        core.emit(json!({"type": "talk", "on": true}));
        // Function calls arrive on the data channel.
        let c = core.clone();
        tokio::spawn(async move {
            while let Some(m) = mrx.recv().await {
                let Ok(v) = serde_json::from_str::<Value>(&m) else { continue };
                match v.get("type").and_then(Value::as_str).unwrap_or("") {
                    "response.function_call_arguments.done" if v.get("name").and_then(Value::as_str) == Some(TOOL_NAME) => {
                        let call_id = v.get("call_id").and_then(Value::as_str).unwrap_or("").to_owned();
                        let args: Value = v.get("arguments").and_then(Value::as_str).and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
                        let request = args.get("request").and_then(Value::as_str).unwrap_or("").to_owned();
                        let c = c.clone();
                        tokio::spawn(async move {
                            tracing::info!("talk (api): look_and_answer({request:?})");
                            let spoken = c.answer_for_talk(request).await;
                            let text = if spoken.trim().is_empty() { "Sorry, I couldn't work that out.".to_string() } else { spoken };
                            let guard = c.talk.session.lock().await;
                            if let Some((voice, _)) = guard.as_ref() {
                                let item = json!({"type": "conversation.item.create", "item": {"type": "function_call_output", "call_id": call_id, "output": text}});
                                let _ = voice.send_event(&item.to_string()).await;
                                let _ = voice.send_event(&json!({"type": "response.create"}).to_string()).await;
                            }
                        });
                    }
                    // The user's own words (when input transcription is on), for answering cards.
                    "conversation.item.input_audio_transcription.completed" => {
                        if let Some(t) = v.get("transcript").and_then(Value::as_str) {
                            c.talk.set_heard(t);
                        }
                    }
                    "error" => tracing::warn!("realtime error: {}", v.get("error").unwrap_or(&v)),
                    _ => {}
                }
            }
        });
        let c = core.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    live_voice::VoiceEvent::SpeakingStarted => c.emit(json!({"type": "talk_speaking", "on": true})),
                    live_voice::VoiceEvent::SpeakingStopped => c.emit(json!({"type": "talk_speaking", "on": false})),
                    live_voice::VoiceEvent::Closed(_) => {
                        Talk::stop(&c).await;
                        break;
                    }
                    _ => {}
                }
            }
        });
        Ok(())
    }

    pub async fn stop(core: &Arc<Core>) {
        if let Some(h) = core.talk.handsfree.lock().await.take() {
            h.stop();
            core.cancel("talk off");
            core.emit(json!({"type": "talk", "on": false}));
            tracing::info!("talk mode off (kite engine)");
            return;
        }
        let s = core.talk.session.lock().await.take();
        if let Some((voice, thread)) = s {
            voice.close().await;
            if !thread.is_empty() {
                if let Some(codex) = core.codex.lock().await.clone() {
                    let _ = codex.client.realtime_stop(&thread).await;
                }
            }
            core.emit(json!({"type": "talk", "on": false}));
            tracing::info!("talk mode off");
        }
    }
}

/// Answer server→client requests from Codex (our dynamic tools). Boxed: the turn it runs can
/// start Codex, which spawns this handler again (a recursive future).
pub fn handle_server_request(core: Arc<Core>, codex: Arc<Codex>, req: ServerRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(handle_inner(core, codex, req))
}

async fn handle_inner(core: Arc<Core>, codex: Arc<Codex>, req: ServerRequest) {
    if req.method != "item/tool/call" {
        codex.client.respond_error(&req.id, -32601, "Kite doesn't handle this request");
        return;
    }
    let tool = req.params.get("tool").and_then(Value::as_str).unwrap_or("");
    if tool != TOOL_NAME {
        codex.client.respond_error(&req.id, -32601, "unknown tool");
        return;
    }
    let raw = req.params.get("arguments").and_then(|a| a.get("request")).and_then(Value::as_str).unwrap_or("").to_owned();
    let request = strip_delegation(&raw);
    tracing::info!("talk: look_and_answer({request:?})");
    let spoken = core.answer_for_talk(request).await;
    let text = if spoken.trim().is_empty() { "Sorry, I couldn't work that out.".to_string() } else { spoken };
    // Frame it so the relay passes it through verbatim instead of second-guessing it.
    let framed = format!("Kite looked at the user's screen just now and drew on it. Say exactly this to the user, word for word, and nothing else:\n{text}");
    codex.client.respond(&req.id, json!({"contentItems": [{"type": "inputText", "text": framed}], "success": true}));
}

/// When developer tools are on, record what the talk-mode voice plays (for checking by ear).
fn debug_record_path(core: &Arc<Core>) -> Option<std::path::PathBuf> {
    if !core.settings().dev_tools {
        return None;
    }
    let dir = crate::settings::dir().join("debug");
    std::fs::create_dir_all(&dir).ok()?;
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(dir.join(format!("talk-{ts}.wav")))
}

/// v3 wraps relayed speech as `<realtime_delegation><input>…</input>`; keep just the words.
fn strip_delegation(s: &str) -> String {
    if let (Some(a), Some(b)) = (s.find("<input>"), s.find("</input>")) {
        if a < b {
            return s[a + 7..b].trim().to_owned();
        }
    }
    s.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_wrapper() {
        assert_eq!(strip_delegation("<realtime_delegation><source>x</source><input>what is this</input></realtime_delegation>"), "what is this");
        assert_eq!(strip_delegation(" plain "), "plain");
    }
}
