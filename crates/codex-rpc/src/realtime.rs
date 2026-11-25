//! Codex realtime ("live voice") signaling. Audio flows over WebRTC directly between the
//! client's peer connection and OpenAI; Codex only creates the call and keeps a sideband.
//!
//! Learned the hard way:
//! - ChatGPT sign-in only works with the WebRTC transport (websocket needs an API key).
//! - Use `version: "v3"` and a real v3 voice. Codex 0.172 lists `marin` for v3 but the
//!   backend can't use it: the call is created, ICE never answers, then the sideband 404s.

use std::time::Duration;

use serde_json::{Value, json};

use crate::client::{CodexClient, Notification, RpcError};

/// v3 voices known to work with a ChatGPT sign-in (verified `neer`; others from Codex 0.164's
/// v3 list, which predates the bad entries).
pub const SAFE_V3_VOICES: &[&str] = &[
    "neer", "cove", "juniper", "maple", "spruce", "ember", "vale", "breeze", "arbor", "sol", "aube", "bubbie",
    "haetsal", "hanul", "himari", "leher", "miko", "porto", "rindo", "rio", "rivage", "selva", "sonna", "tinta", "viola",
];

/// Voices that the schema allows but that break v3 calls on ChatGPT accounts.
pub const BROKEN_V3_VOICES: &[&str] = &["marin", "cedar", "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse"];

pub fn sanitize_voice(v: Option<&str>) -> Option<String> {
    let v = v?.trim().to_lowercase();
    if SAFE_V3_VOICES.contains(&v.as_str()) { Some(v) } else { None }
}

#[derive(Debug, Clone)]
pub struct RealtimeStart {
    pub thread_id: String,
    pub offer_sdp: String,
    pub voice: Option<String>,
    /// "audio" (normal) or "text".
    pub output_modality: String,
    /// Allow the voice's own short acknowledgement while the backing model works.
    pub ack_filler: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RealtimeEvent {
    Started { session_id: Option<String> },
    Answer { sdp: String },
    /// Live transcript delta. `role` is "user" or "assistant".
    TranscriptDelta { role: String, delta: String },
    TranscriptDone { role: String, text: String },
    ItemAdded { item: Value },
    ItemStarted { item: Value },
    ItemCompleted { item: Value },
    Error { message: String },
    Closed { reason: Option<String> },
}

impl RealtimeEvent {
    pub fn from_notification(n: &Notification) -> Option<RealtimeEvent> {
        let p = &n.params;
        let s = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(match n.method.as_str() {
            "thread/realtime/started" => RealtimeEvent::Started { session_id: s("realtimeSessionId") },
            "thread/realtime/sdp" => RealtimeEvent::Answer { sdp: s("sdp")? },
            "thread/realtime/transcript/delta" => {
                RealtimeEvent::TranscriptDelta { role: s("role").unwrap_or_default(), delta: s("delta").unwrap_or_default() }
            }
            "thread/realtime/transcript/done" => {
                RealtimeEvent::TranscriptDone { role: s("role").unwrap_or_default(), text: s("text").unwrap_or_default() }
            }
            "thread/realtime/itemAdded" => RealtimeEvent::ItemAdded { item: p.get("item").cloned().unwrap_or_default() },
            "thread/realtime/item/started" => RealtimeEvent::ItemStarted { item: p.get("item").cloned().unwrap_or_default() },
            "thread/realtime/item/completed" => RealtimeEvent::ItemCompleted { item: p.get("item").cloned().unwrap_or_default() },
            "thread/realtime/error" => RealtimeEvent::Error { message: s("message").unwrap_or_default() },
            "thread/realtime/closed" => RealtimeEvent::Closed { reason: s("reason") },
            _ => return None,
        })
    }
}

/// Turn a realtime error into advice for the user.
pub fn explain_realtime_error(message: &str) -> String {
    let m = message.to_lowercase();
    if m.contains("requires api key") {
        "Live voice over websocket needs an API key; Kite uses WebRTC for ChatGPT sign-in.".into()
    } else if m.contains("404") {
        "OpenAI couldn't start live voice (call never connected). Try another voice, or check your network allows UDP 3478.".into()
    } else if m.contains("403") || m.contains("401") {
        "OpenAI refused live voice for this account. Your ChatGPT plan may not include voice.".into()
    } else if m.contains("not supported for v") {
        "That voice isn't available for live voice v3; pick another.".into()
    } else {
        format!("Live voice error: {message}")
    }
}

impl CodexClient {
    /// Start live voice on `thread_id` and wait for the SDP answer.
    pub async fn realtime_start(&self, start: &RealtimeStart, answer_timeout: Duration) -> Result<String, RpcError> {
        let mut rx = self.subscribe();
        let mut p = json!({
            "threadId": start.thread_id,
            "transport": {"type": "webrtc", "sdp": start.offer_sdp},
            "outputModality": start.output_modality,
            "version": "v3",
            "includeStartupContext": false,
            "delegationAckFiller": start.ack_filler,
        });
        if let Some(v) = sanitize_voice(start.voice.as_deref()) {
            p["voice"] = json!(v);
        }
        self.request("thread/realtime/start", p).await?;
        let deadline = tokio::time::Instant::now() + answer_timeout;
        loop {
            let n = match tokio::time::timeout_at(deadline, rx.recv()).await {
                Err(_) => return Err(RpcError::Timeout("thread/realtime/sdp".into())),
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(_)) => return Err(RpcError::Closed),
                Ok(Ok(n)) => n,
            };
            if n.thread_id() != Some(start.thread_id.as_str()) {
                continue;
            }
            match RealtimeEvent::from_notification(&n) {
                Some(RealtimeEvent::Answer { sdp }) => return Ok(sdp),
                Some(RealtimeEvent::Error { message }) => {
                    return Err(RpcError::Server { code: -1, message, data: None });
                }
                Some(RealtimeEvent::Closed { reason }) => {
                    return Err(RpcError::Server { code: -1, message: reason.unwrap_or_else(|| "closed".into()), data: None });
                }
                _ => {}
            }
        }
    }

    /// Add text to the realtime conversation (instructions or context). Role "user" or "developer".
    pub async fn realtime_append_text(&self, thread_id: &str, text: &str, role: Option<&str>) -> Result<(), RpcError> {
        let mut p = json!({"threadId": thread_id, "text": text});
        if let Some(r) = role {
            p["role"] = json!(r);
        }
        self.request("thread/realtime/appendText", p).await.map(|_| ())
    }

    /// Ask the live voice to speak `text`.
    pub async fn realtime_append_speech(&self, thread_id: &str, text: &str) -> Result<(), RpcError> {
        self.request("thread/realtime/appendSpeech", json!({"threadId": thread_id, "text": text})).await.map(|_| ())
    }

    pub async fn realtime_stop(&self, thread_id: &str) -> Result<(), RpcError> {
        self.request("thread/realtime/stop", json!({"threadId": thread_id})).await.map(|_| ())
    }

    pub async fn realtime_voices(&self, thread_id: &str) -> Result<Value, RpcError> {
        self.request("thread/realtime/listVoices", json!({"threadId": thread_id})).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_sanitizing() {
        assert_eq!(sanitize_voice(Some("Neer")), Some("neer".into()));
        assert_eq!(sanitize_voice(Some("marin")), None);
        assert_eq!(sanitize_voice(None), None);
    }

    #[test]
    fn parses_realtime_notifications() {
        let n = Notification {
            method: "thread/realtime/transcript/delta".into(),
            params: json!({"threadId": "t", "role": "user", "delta": "hi"}),
        };
        assert_eq!(
            RealtimeEvent::from_notification(&n),
            Some(RealtimeEvent::TranscriptDelta { role: "user".into(), delta: "hi".into() })
        );
    }
}
