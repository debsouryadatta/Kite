//! cargo run -p local-tts --release --example say -- "Hello there" [voice] [steps]
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info,local_tts=debug").init();
    let args: Vec<String> = std::env::args().collect();
    let text = args.get(1).cloned().unwrap_or_else(|| "That button saves your work. Click it once and you're done.".into());
    let voice = args.get(2).cloned().unwrap_or_else(|| "F1".into());
    let steps: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(6);
    let dir = dirs_home().join("Library/Application Support/Kite/models/supertonic-3");
    let engine = local_tts::Supertonic::load(&dir)?;
    let style = engine.style(&voice)?;
    let _ = engine.synth("Hi.", "en", &style, 2, 1.0);
    for line in text.split('|') {
        let t = Instant::now();
        let wav = engine.synth(line, "en", &style, steps, 1.05)?;
        let secs = wav.len() as f32 / engine.sample_rate() as f32;
        println!("synth {:>5} ms for {:.2} s of audio (RTF {:.3}): {line}", t.elapsed().as_millis(), secs, t.elapsed().as_secs_f32() / secs);
    }
    // Play through the queue.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let v = local_tts::LocalVoice::start(&dir, tx)?;
    let t0 = Instant::now();
    for (i, line) in text.split('|').enumerate() {
        v.speak(1, i, line, &local_tts::SpeakOpts { voice: voice.clone(), steps, ..Default::default() });
    }
    local_tts::wait_idle(&v, std::time::Duration::from_secs(30));
    while let Ok(ev) = rx.try_recv() {
        println!("{:?}", ev);
    }
    println!("played in {:?}", t0.elapsed());
    Ok(())
}

fn dirs_home() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").unwrap())
}
