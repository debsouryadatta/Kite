//! Live smoke test against the user's Codex sign-in.
//! cargo run -p codex-rpc --example smoke -- /path/to/screenshot.png
use std::time::{Duration, Instant};

use base64::Engine;
use codex_rpc::*;
use serde_json::json;

const SYS: &str = "You are a screen buddy. Reply ONLY with a ```js block of say(\"…\") lines (2 max) and ring(x,y,w,h) calls.";

async fn timed_turn(c: &CodexClient, tid: &str, input: Vec<serde_json::Value>, model: &str) -> anyhow::Result<()> {
    let t0 = Instant::now();
    let mut s = c.start_turn(tid, input, &TurnOptions { model: Some(model.into()), effort: Some("low".into()), service_tier: None }).await?;
    let (mut first, mut first_say, mut text) = (None, None, String::new());
    while let Some(ev) = s.next().await {
        match ev {
            TurnEvent::Delta { text: d, .. } => {
                first.get_or_insert(t0.elapsed());
                text.push_str(&d);
                if first_say.is_none() && text.contains("say(") && text.split("say(").nth(1).is_some_and(|r| r.contains("\")")) {
                    first_say = Some(t0.elapsed());
                }
            }
            TurnEvent::Completed { status, error } => {
                println!("   status={status} err={error:?}");
                break;
            }
            TurnEvent::Error { message, .. } => println!("   error: {message}"),
            _ => {}
        }
    }
    println!("   first_token={:?} first_say={:?} total={:?} text={:?}", first, first_say, t0.elapsed(), text.chars().take(120).collect::<String>());
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let img = std::env::args().nth(1).expect("screenshot path");
    let bin = find_codex()?;
    println!("codex: {} ({})", bin.path.display(), bin.version_string());
    let t0 = Instant::now();
    let c = CodexClient::spawn(&bin, SpawnOptions::default()).await?;
    println!("spawn+initialize: {:?}", t0.elapsed());
    println!("account: {:?}", c.account().await?);
    let mut opts = ThreadOptions::toolless(std::env::temp_dir());
    opts.base_instructions = Some(SYS.into());
    opts.model = Some("gpt-6-luna".into());
    opts.disable_mcp = c.user_mcp_server_names().await;
    let pool = WarmPool::new(c.clone(), opts);
    let t1 = Instant::now();
    pool.fill().await?;
    println!("warm spare ready: {:?}", t1.elapsed());

    println!("A) warm thread, screenshot inline at key-up:");
    let w = pool.take().await?;
    timed_turn(&c, &w.id, vec![text_input("What is on this screen? Circle the title."), local_image(std::path::Path::new(&img))], "gpt-6-luna").await?;

    println!("B) warm thread, screenshot injected at key-down (2 s before), text-only turn at key-up:");
    tokio::time::sleep(Duration::from_secs(8)).await; // let the pool refill
    let w = pool.take().await?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&img)?);
    let ti = Instant::now();
    let r = c
        .inject_items(&w.id, vec![json!({"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": "[screen at key-down]"},
            {"type": "input_image", "image_url": format!("data:image/png;base64,{b64}")}
        ]})])
        .await;
    println!("   inject_items: {:?} in {:?}", r.as_ref().map(|_| "ok"), ti.elapsed());
    tokio::time::sleep(Duration::from_secs(2)).await;
    timed_turn(&c, &w.id, vec![text_input("What is on this screen? Circle the title.")], "gpt-6-luna").await?;

    println!("C) same thread, follow-up text only:");
    timed_turn(&c, &w.id, vec![text_input("And what is the second section about?")], "gpt-6-luna").await?;
    c.shutdown().await;
    Ok(())
}
