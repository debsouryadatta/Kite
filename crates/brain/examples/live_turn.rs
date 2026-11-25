//! Route A end-to-end (no UI): warm thread + injected screenshot + streamed program.
//! cargo run -p brain --example live_turn -- <screenshot.png> "<question>" [model]
use std::time::Instant;

use base64::Engine as _;
use brain::*;
use codex_rpc::*;
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let img = args.next().expect("screenshot");
    let question = args.next().unwrap_or_else(|| "Explain what this page is about.".into());
    let model_override = args.next();
    let routing = RoutingConfig::default();
    let lane = route(&question);
    let mut lc = routing.for_lane(lane);
    if let Some(m) = model_override {
        lc.model = m;
    }
    println!("lane={lane:?} model={} effort={}", lc.model, lc.effort);

    let bin = find_codex()?;
    let c = CodexClient::spawn(&bin, SpawnOptions::default()).await?;
    let mut opts = ThreadOptions::toolless(std::env::temp_dir());
    opts.base_instructions = Some(SYSTEM_PROMPT.into());
    opts.model = Some(lc.model.clone());
    opts.disable_mcp = c.user_mcp_server_names().await;
    let pool = WarmPool::new(c.clone(), opts);
    let t = Instant::now();
    pool.fill().await?;
    println!("warm thread ready in {:?}", t.elapsed());
    let w = pool.take().await?;

    // "key-down": inject the screenshot while the user is still talking.
    let bytes = std::fs::read(&img)?;
    let (iw, ih) = png_size(&bytes).unwrap_or((0, 0));
    let mime = if img.ends_with(".png") { "image/png" } else { "image/jpeg" };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    c.inject_items(&w.id, vec![json!({"type": "message", "role": "user", "content": [
        {"type": "input_text", "text": format!("[screen at key-down: {iw}x{ih} px]")},
        {"type": "input_image", "image_url": format!("data:{mime};base64,{b64}")}
    ]})])
    .await?;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;

    // "key-up".
    let ctx = TurnContext { app: Some("Preview".into()), image_w: iw, image_h: ih, has_screenshot: true, ..Default::default() };
    let t0 = Instant::now();
    let mut stream = c
        .start_turn(&w.id, vec![text_input(&ctx.render(&question))], &TurnOptions { model: Some(lc.model.clone()), effort: Some(lc.effort.clone()), service_tier: None })
        .await?;
    let mut pipe = AnswerPipeline::new()?;
    let (mut first_tok, mut first_line, mut first_op) = (None, None, None);
    let handle = |ev: EngineEvent, t: std::time::Duration, fl: &mut Option<std::time::Duration>, fo: &mut Option<std::time::Duration>| match ev {
        EngineEvent::Say { line, text } => {
            fl.get_or_insert(t);
            println!("{:>6.2}s  SAY[{line}] {text}", t.as_secs_f32());
        }
        EngineEvent::Op { line, op } => {
            fo.get_or_insert(t);
            println!("{:>6.2}s   op[{line}] {}", t.as_secs_f32(), op.to_string().chars().take(110).collect::<String>());
        }
        EngineEvent::Warning(w) => println!("{:>6.2}s   WARN {w}", t.as_secs_f32()),
    };
    while let Some(ev) = stream.next().await {
        match ev {
            TurnEvent::Delta { text, .. } => {
                first_tok.get_or_insert(t0.elapsed());
                for e in pipe.push(&text) {
                    handle(e, t0.elapsed(), &mut first_line, &mut first_op);
                }
            }
            TurnEvent::Completed { status, error } => {
                for e in pipe.finish() {
                    handle(e, t0.elapsed(), &mut first_line, &mut first_op);
                }
                println!("turn {status} {error:?}");
                break;
            }
            _ => {}
        }
    }
    println!("first_token={first_tok:?} first_line={first_line:?} first_op={first_op:?} total={:?} statements={}", t0.elapsed(), pipe.statements);
    c.shutdown().await;
    Ok(())
}

fn png_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() > 24 && &b[1..4] == b"PNG" {
        return Some((u32::from_be_bytes(b[16..20].try_into().ok()?), u32::from_be_bytes(b[20..24].try_into().ok()?)));
    }
    None
}
