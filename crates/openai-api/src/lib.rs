//! Route B: talk to the OpenAI API directly with the user's own key.
//!
//! - Brain: Responses API with `stream: true` (SSE). Conversation continuity through
//!   `previous_response_id`, so follow-ups don't resend history.
//! - Speech: `/v1/audio/speech` returning raw PCM or mp3.
//! - Live voice: mint an ephemeral client secret for a browser WebRTC session.

use std::time::Duration;

use base64::Engine as _;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub const DEFAULT_BASE: &str = "https://api.openai.com/v1";

#[derive(Clone)]
pub struct OpenAi {
    http: reqwest::Client,
    key: String,
    base: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Delta(String),
    /// Response finished; carries its id for `previous_response_id`.
    Done { response_id: Option<String> },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct BrainRequest {
    pub model: String,
    pub effort: Option<String>,
    pub instructions: String,
    pub text: String,
    /// JPEG/PNG bytes and mime type.
    pub image: Option<(Vec<u8>, String)>,
    pub previous_response_id: Option<String>,
    pub web_search: bool,
}

impl OpenAi {
    pub fn new(key: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .expect("http client");
        Self { http, key: key.into(), base: DEFAULT_BASE.into() }
    }

    pub fn with_base(mut self, base: impl Into<String>) -> Self {
        self.base = base.into();
        self
    }

    /// Open the TLS + HTTP/2 connection ahead of time (call at key-down).
    pub async fn prewarm(&self) {
        let _ = self.http.get(format!("{}/models?limit=1", self.base)).bearer_auth(&self.key).send().await;
    }

    pub fn body(req: &BrainRequest) -> Value {
        let mut content = vec![json!({"type": "input_text", "text": req.text})];
        if let Some((bytes, mime)) = &req.image {
            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            content.push(json!({"type": "input_image", "image_url": format!("data:{mime};base64,{b64}")}));
        }
        let mut body = json!({
            "model": req.model,
            "instructions": req.instructions,
            "input": [{"role": "user", "content": content}],
            "stream": true,
            "store": true,
        });
        if let Some(e) = &req.effort {
            body["reasoning"] = json!({"effort": e});
        }
        if let Some(p) = &req.previous_response_id {
            body["previous_response_id"] = json!(p);
        }
        if req.web_search {
            body["tools"] = json!([{"type": "web_search"}]);
        }
        body
    }

    /// Stream a brain turn. Events arrive on the returned channel.
    pub async fn stream_brain(&self, req: &BrainRequest) -> anyhow::Result<mpsc::UnboundedReceiver<StreamEvent>> {
        let resp = self
            .http
            .post(format!("{}/responses", self.base))
            .bearer_auth(&self.key)
            .json(&Self::body(req))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("OpenAI {status}: {}", text.chars().take(300).collect::<String>());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let mut bytes = resp.bytes_stream();
        tokio::spawn(async move {
            let mut buf = String::new();
            while let Some(chunk) = bytes.next().await {
                let Ok(chunk) = chunk else {
                    let _ = tx.send(StreamEvent::Error("stream interrupted".into()));
                    return;
                };
                buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(pos) = buf.find("\n\n") {
                    let event: String = buf.drain(..pos + 2).collect();
                    for ev in parse_sse_event(&event) {
                        let stop = matches!(ev, StreamEvent::Done { .. } | StreamEvent::Error(_));
                        let _ = tx.send(ev);
                        if stop {
                            return;
                        }
                    }
                }
            }
            let _ = tx.send(StreamEvent::Done { response_id: None });
        });
        Ok(rx)
    }

    /// Text to speech. `format` is "pcm" (24 kHz s16le mono) or "mp3".
    pub async fn speech(&self, text: &str, voice: &str, model: &str, format: &str, instructions: Option<&str>) -> anyhow::Result<Vec<u8>> {
        let mut body = json!({"model": model, "voice": voice, "input": text, "response_format": format});
        if let Some(i) = instructions {
            body["instructions"] = json!(i);
        }
        let resp = self.http.post(format!("{}/audio/speech", self.base)).bearer_auth(&self.key).json(&body).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("OpenAI speech {}: {}", resp.status(), resp.text().await.unwrap_or_default());
        }
        Ok(resp.bytes().await?.to_vec())
    }

    /// Mint a short-lived client secret so the overlay's WebRTC peer can talk to the
    /// Realtime API directly (the key itself never reaches the web view).
    pub async fn realtime_client_secret(&self, model: &str, voice: &str, instructions: &str) -> anyhow::Result<String> {
        let body = json!({"session": {"type": "realtime", "model": model, "instructions": instructions, "audio": {"output": {"voice": voice}}}});
        let resp = self.http.post(format!("{}/realtime/client_secrets", self.base)).bearer_auth(&self.key).json(&body).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("OpenAI realtime {}: {}", resp.status(), resp.text().await.unwrap_or_default());
        }
        let v: Value = resp.json().await?;
        v.get("value")
            .or_else(|| v.get("client_secret").and_then(|c| c.get("value")))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("no client secret in response"))
    }

    /// Mint a client secret for a full session config (tools, turn detection, voice…).
    pub async fn realtime_secret_for(&self, session: Value) -> anyhow::Result<String> {
        let resp = self.http.post(format!("{}/realtime/client_secrets", self.base)).bearer_auth(&self.key).json(&json!({"session": session})).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("OpenAI realtime {}: {}", resp.status(), resp.text().await.unwrap_or_default());
        }
        let v: Value = resp.json().await?;
        v.get("value")
            .or_else(|| v.get("client_secret").and_then(|c| c.get("value")))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("no client secret in response"))
    }

    /// Exchange an SDP offer for an answer using an ephemeral secret.
    pub async fn realtime_sdp(&self, secret: &str, offer: &str) -> anyhow::Result<String> {
        let resp = self
            .http
            .post(format!("{}/realtime/calls", self.base))
            .bearer_auth(secret)
            .header("Content-Type", "application/sdp")
            .body(offer.to_owned())
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("OpenAI realtime SDP {}: {}", resp.status(), resp.text().await.unwrap_or_default());
        }
        Ok(resp.text().await?)
    }
}

/// Parse one SSE event block into stream events.
pub fn parse_sse_event(block: &str) -> Vec<StreamEvent> {
    let mut out = Vec::new();
    let data: String = block
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(|l| l.trim_start())
        .collect::<Vec<_>>()
        .join("\n");
    if data.is_empty() || data == "[DONE]" {
        return out;
    }
    let Ok(v) = serde_json::from_str::<Value>(&data) else { return out };
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "response.output_text.delta" => {
            if let Some(d) = v.get("delta").and_then(Value::as_str) {
                out.push(StreamEvent::Delta(d.to_owned()));
            }
        }
        "response.completed" => {
            let id = v.get("response").and_then(|r| r.get("id")).and_then(Value::as_str).map(str::to_owned);
            out.push(StreamEvent::Done { response_id: id });
        }
        "response.failed" | "error" => {
            let msg = v
                .pointer("/response/error/message")
                .or_else(|| v.pointer("/error/message"))
                .and_then(Value::as_str)
                .unwrap_or("request failed");
            out.push(StreamEvent::Error(msg.to_owned()));
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sse() {
        assert_eq!(parse_sse_event("event: x\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n"), vec![StreamEvent::Delta("hi".into())]);
        assert_eq!(
            parse_sse_event("data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\"}}"),
            vec![StreamEvent::Done { response_id: Some("resp_1".into()) }]
        );
        assert!(parse_sse_event("data: [DONE]").is_empty());
    }

    #[test]
    fn body_has_image_and_previous_id() {
        let b = OpenAi::body(&BrainRequest {
            model: "gpt-6-luna".into(),
            effort: Some("low".into()),
            instructions: "x".into(),
            text: "hi".into(),
            image: Some((vec![1, 2, 3], "image/jpeg".into())),
            previous_response_id: Some("resp_9".into()),
            web_search: false,
        });
        assert_eq!(b["previous_response_id"], "resp_9");
        assert!(b["input"][0]["content"][1]["image_url"].as_str().unwrap().starts_with("data:image/jpeg;base64,"));
        assert_eq!(b["reasoning"]["effort"], "low");
    }
}
