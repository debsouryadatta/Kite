//! cargo run -p live-voice --example speak -- [voice]
use std::time::{Duration, Instant};

use codex_rpc::*;
use live_voice::{LiveVoice, Options, VoiceEvent};

const RULE: &str = "You are the voice of a screen assistant. When you receive a speech message, say its text aloud word for word, naturally, adding nothing and never commenting. Never reply to anything else and never speak on your own. Do not reply to this message.";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info,webrtc=warn,rtc=warn").init();
    let voice = std::env::args().nth(1).unwrap_or_else(|| "neer".into());
    let c = CodexClient::spawn(&find_codex()?, SpawnOptions::default()).await?;
    let mut o = ThreadOptions::toolless(std::env::temp_dir());
    o.model = Some("gpt-6-luna".into());
    o.disable_mcp = c.user_mcp_server_names().await;
    let tid = c.start_thread(&o).await?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let t0 = Instant::now();
    let lv = LiveVoice::connect(&c, tid.clone(), Options { voice, ..Default::default() }, tx).await?;
    println!("connected in {:?}", lv.connected_in);
    c.realtime_append_text(&tid, RULE, None).await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let lines = ["A KV cache keeps the keys and values the model already computed.", "So each new token only does a little extra work."];
    let ts = Instant::now();
    for l in lines {
        c.realtime_append_speech(&tid, l).await?;
    }
    let mut notes = c.subscribe();
    let tid2 = tid.clone();
    tokio::spawn(async move {
        while let Ok(n) = notes.recv().await {
            if n.thread_id() == Some(tid2.as_str()) && n.method.starts_with("thread/realtime/") && !n.method.contains("delta") {
                println!("   codex: {} {}", n.method, n.params.to_string().chars().take(160).collect::<String>());
            }
        }
    });
    let mut starts = Vec::new();
    let end = Instant::now() + Duration::from_secs(14);
    while Instant::now() < end {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            println!("{:>6.2}s {:?}", ts.elapsed().as_secs_f32(), ev);
            if ev == VoiceEvent::SpeakingStarted { starts.push(ts.elapsed()); }
        }
    }
    println!("first audio after appendSpeech: {:?}; speaking bursts: {}; total {:?}", starts.first(), starts.len(), t0.elapsed());
    lv.close().await;
    c.shutdown().await;
    Ok(())
}
