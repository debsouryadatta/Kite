//! Safe manual check: builds a memory folder in a fresh temp dir (never the
//! real ~/Library/Application Support/Kite), exercises the API and prints
//! every file. Set KEEP=1 to keep the folder afterwards.
//!
//!     cargo run -p memory --example probe

use memory::{Kind, Memory, job_memory_path};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn main() -> anyhow::Result<()> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let root = std::env::temp_dir().join(format!("kite-memory-probe-{}-{stamp}", std::process::id()));
    let mem = Memory::open(root.join("memory"))?;
    println!("root: {}\n", mem.root().display());

    println!("remember profile  -> {}", mem.remember(Kind::Profile, "Prefers short answers!!")?);
    println!("remember note     -> {}", mem.remember(Kind::Note, "Dentist appointment on Friday at 10")?);
    println!("remember dup      -> {}", mem.remember(Kind::Note, "dentist appointment on friday at 10.")?);
    println!("remember note     -> {}", mem.remember(Kind::Note, "Home address is 12 Main Street")?);
    println!("remember howto    -> {}", mem.remember(Kind::Howto, "Figma exports live in ~/Design/exports")?);
    println!("remember words    -> {}", mem.remember(Kind::Dictionary, "Kite, Halo, Figma")?);
    println!("forget 'address'  -> {:?}", mem.forget("forget my address")?);
    println!("recall 'dentist'  -> {:?}", mem.recall("when is the dentist", 3));
    println!("dictionary        -> {:?}", mem.dictionary());

    mem.append_history("push-to-talk", "what's on my screen?", "A Figma file with two frames.")?;
    mem.append_history("type", "remind me about the dentist", "Friday at 10.")?;
    println!("recent history    -> {:?}", mem.recent_history(8, Duration::from_secs(30 * 60)));
    println!("search history    -> {:?}", mem.search_history("dentist", 3).iter().map(|h| &h.question).collect::<Vec<_>>());
    println!("job memory path   -> {}", job_memory_path(&root.join("Jobs/demo")).display());
    println!("traversal refused -> {}", mem.read_file("../secret.md").is_err());

    println!("\n--- prompt_block(400) ---\n{}\n", mem.prompt_block(400));
    for f in mem.files() {
        println!("===== {} ({}, {} bytes, kind {}) =====", f.name, f.title, f.size, f.kind);
        println!("{}", mem.read_file(&f.name)?);
    }

    if std::env::var_os("KEEP").is_none() {
        std::fs::remove_dir_all(&root)?;
        println!("(removed {}; set KEEP=1 to keep it)", root.display());
    }
    Ok(())
}
