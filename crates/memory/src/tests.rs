use super::*;
use chrono::TimeZone;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A unique temp folder, removed on drop. Tests never touch the real data dir.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static N: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let p = std::env::temp_dir().join(format!(
            "kite-memory-test-{}-{nanos}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    fn mem(&self) -> Memory {
        Memory::open(self.0.join("memory")).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn at(y: i32, m: u32, d: u32, h: u32, mi: u32) -> DateTime<Local> {
    Local.with_ymd_and_hms(y, m, d, h, mi, 0).earliest().unwrap()
}

fn read(m: &Memory, name: &str) -> String {
    fs::read_to_string(m.root().join(name)).unwrap()
}

fn no_temp_files(m: &Memory) {
    for dir in [m.root().to_path_buf(), m.root().join("history")] {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            assert!(!n.contains("kite-tmp"), "temp file left behind: {n}");
        }
    }
}

#[test]
fn open_creates_headers_and_keeps_existing() {
    let t = TempDir::new();
    let m = t.mem();
    for k in Kind::ALL {
        let s = read(&m, k.file_name());
        assert!(s.starts_with("# "), "{s}");
        assert!(s.contains("edit") || s.contains("Edit"));
    }
    assert!(read(&m, "profile.md").starts_with("# About you\n"));
    assert!(m.root().join("history").is_dir());
    fs::write(m.root().join("notes.md"), "my own file\n").unwrap();
    let m2 = t.mem();
    assert_eq!(read(&m2, "notes.md"), "my own file\n");
}

#[test]
fn remember_formats_and_dedupes() {
    let t = TempDir::new();
    let m = t.mem();
    let d = day(2026, 11, 26);
    assert!(m.remember_on(Kind::Note, "  I like   green tea!!! ", d).unwrap());
    assert!(read(&m, "notes.md").contains("\n- I like green tea!  ·  2026-11-26\n"));
    // Exact (case/space/punctuation) duplicates.
    assert!(!m.remember_on(Kind::Note, "i like green TEA", d).unwrap());
    assert!(!m.remember_on(Kind::Note, "I like green tea.", d).unwrap());
    // Same words, different order.
    assert!(!m.remember_on(Kind::Note, "green tea, I like", d).unwrap());
    // Duplicate across files (already a note → not added to profile).
    assert!(!m.remember_on(Kind::Profile, "I like green tea", d).unwrap());
    // Different fact.
    assert!(m.remember_on(Kind::Note, "I like black tea", d).unwrap());
    assert_eq!(m.facts(Kind::Note).len(), 2);
    assert!(m.remember_on(Kind::Note, "   \n  ", d).is_err());
    assert!(m.remember_on(Kind::Note, "...", d).is_err());
}

#[test]
fn remember_caps_length() {
    let t = TempDir::new();
    let m = t.mem();
    let long = "ünïcödé ".repeat(200);
    assert!(m.remember(Kind::Note, &long).unwrap());
    let f = &m.facts(Kind::Note)[0];
    assert!(f.text.chars().count() <= MAX_FACT_CHARS);
    assert!(f.text.ends_with('…'));
    assert!(f.date.is_some());
}

#[test]
fn remember_preserves_hand_edits() {
    let t = TempDir::new();
    let m = t.mem();
    let hand = "# About you\n\nI wrote this prose myself.\n\n* Designer at a studio\n- prefers short answers  ·  2026-01-02\n\n## Work\nMore prose\n- uses Figma\n\n\n";
    fs::write(m.root().join("profile.md"), hand).unwrap();
    assert!(m.remember_on(Kind::Profile, "Lives in Pune", day(2026, 11, 26)).unwrap());
    let s = read(&m, "profile.md");
    assert!(s.starts_with("# About you\n\nI wrote this prose myself.\n\n* Designer at a studio\n- prefers short answers  ·  2026-01-02\n\n## Work\nMore prose\n- uses Figma\n"));
    assert!(s.ends_with("- uses Figma\n- Lives in Pune  ·  2026-11-26\n"));
    let texts: Vec<_> = m.facts(Kind::Profile).into_iter().map(|f| f.text).collect();
    assert_eq!(texts, vec!["Designer at a studio", "prefers short answers", "uses Figma", "Lives in Pune"]);
    // Duplicate of a starred hand-written bullet.
    assert!(!m.remember(Kind::Profile, "designer at a studio").unwrap());
}

#[test]
fn remember_into_emptied_file_restores_header() {
    let t = TempDir::new();
    let m = t.mem();
    fs::write(m.root().join("notes.md"), "").unwrap();
    assert!(m.remember(Kind::Note, "x marks the spot").unwrap());
    let s = read(&m, "notes.md");
    assert!(s.starts_with("# Notes\n"));
    assert!(s.contains("- x marks the spot  ·  "));
}

#[test]
fn refuses_to_rewrite_invalid_utf8() {
    let t = TempDir::new();
    let m = t.mem();
    let bytes = b"# Notes\n- caf\xe9\n".to_vec();
    fs::write(m.root().join("notes.md"), &bytes).unwrap();
    assert!(m.remember(Kind::Note, "new").is_err());
    assert_eq!(fs::read(m.root().join("notes.md")).unwrap(), bytes);
    // Lossy reads still work.
    assert_eq!(m.facts(Kind::Note).len(), 1);
}

#[test]
fn cap_rolls_oldest_into_archive() {
    let t = TempDir::new();
    let m = t.mem();
    let mut body = String::from(Kind::Note.header());
    for i in 0..MAX_FACTS_PER_FILE {
        // Oldest first by date; spread over days.
        let d = day(2025, 1, 1) + chrono::Days::new(i as u64);
        body.push_str(&format_fact(&format!("fact number {i}"), Some(d)));
        body.push('\n');
    }
    fs::write(m.root().join("notes.md"), &body).unwrap();
    assert!(m.remember_on(Kind::Note, "the newest fact", day(2027, 1, 1)).unwrap());
    let notes = m.facts(Kind::Note);
    assert_eq!(notes.len(), MAX_FACTS_PER_FILE);
    assert!(notes.iter().all(|f| f.text != "fact number 0"));
    assert_eq!(notes.last().unwrap().text, "the newest fact");
    let arch = read(&m, "notes-archive.md");
    assert!(arch.starts_with("# Notes archive\n"));
    assert!(arch.contains("- fact number 0  ·  2025-01-01\n"));
    // Archived facts are still recalled and forgettable.
    assert_eq!(m.recall("number 0", 1), vec!["fact number 0"]);
    assert_eq!(m.forget("\"fact number 0\"").unwrap(), vec!["fact number 0"]);
    assert!(!read(&m, "notes-archive.md").contains("fact number 0 "));
    assert!(read(&m, "notes-archive.md").starts_with("# Notes archive\n"));
}

#[test]
fn forget_words_and_phrases() {
    let t = TempDir::new();
    let m = t.mem();
    let d = day(2026, 11, 26);
    m.remember_on(Kind::Profile, "Home address is 12 Main Street", d).unwrap();
    m.remember_on(Kind::Note, "Work address is 5 Park Lane", d).unwrap();
    m.remember_on(Kind::Note, "I like green tea", d).unwrap();
    m.remember_on(Kind::Note, "Tea that is green is fine", d).unwrap();
    m.remember_on(Kind::Howto, "Open Figma with cmd+space", d).unwrap();
    m.remember_on(Kind::Dictionary, "Figma", d).unwrap();

    assert!(m.forget("").unwrap().is_empty());
    assert!(m.forget("   ").unwrap().is_empty());
    assert!(m.forget("zebra").unwrap().is_empty());

    let mut gone = m.forget("forget my address").unwrap();
    gone.sort();
    assert_eq!(gone, vec!["Home address is 12 Main Street", "Work address is 5 Park Lane"]);

    // Exact phrase only removes the matching order.
    assert_eq!(m.forget("\"GREEN tea\"").unwrap(), vec!["I like green tea"]);
    assert_eq!(m.facts(Kind::Note).len(), 1);

    // Word query hits all kinds, including the dictionary.
    let mut gone = m.forget("figma").unwrap();
    gone.sort();
    assert_eq!(gone, vec!["Figma", "Open Figma with cmd+space"]);

    // Headers and prose untouched.
    let profile = read(&m, "profile.md");
    assert!(profile.starts_with("# About you\n\nWhat Kite knows about you."), "{profile:?}");
    assert!(!profile.contains("\n- "));
    assert!(read(&m, "notes.md").starts_with("# Notes\n\nThings you asked"));
}

#[test]
fn forget_never_touches_headers_prose_or_history() {
    let t = TempDir::new();
    let m = t.mem();
    let hand = "# Notes about tea\n\nTea prose I wrote.\n```\n- tea in code\n```\n- tea fact\n";
    fs::write(m.root().join("notes.md"), hand).unwrap();
    m.append_history("voice", "do I like tea", "yes, tea").unwrap();
    let hist_before = m.recent_history(10, Duration::from_secs(3600));
    assert_eq!(m.forget("tea").unwrap(), vec!["tea fact"]);
    assert_eq!(read(&m, "notes.md"), "# Notes about tea\n\nTea prose I wrote.\n```\n- tea in code\n```\n");
    assert_eq!(m.recent_history(10, Duration::from_secs(3600)), hist_before);
}

#[test]
fn recall_ranks_overlap_then_recency() {
    let t = TempDir::new();
    let m = t.mem();
    let body = "# Notes\n\n- dentist appointment on Friday  ·  2025-01-01\n- dentist is Dr Rao  ·  2026-11-20\n- likes tea  ·  2026-11-25\n- dentist Friday reminder  ·  2026-11-24\n";
    fs::write(m.root().join("notes.md"), body).unwrap();
    let today = day(2026, 11, 26);
    let r: Vec<_> = m.recall_on("when is my dentist on friday", 10, today).into_iter().map(|f| f.text).collect();
    // Full overlap first (newest of those first), then partial.
    assert_eq!(r, vec!["dentist Friday reminder", "dentist appointment on Friday", "dentist is Dr Rao"]);
    assert_eq!(m.recall_on("dentist", 1, today)[0].text, "dentist Friday reminder");
    assert!(m.recall("", 5).is_empty());
    m.remember_on(Kind::Profile, "Designer", today).unwrap();
    assert_eq!(m.recall("what do you know about me", 2), vec!["Designer", "likes tea"]);
    assert!(m.recall("dentist", 0).is_empty());
    assert!(m.recall("nothing matches", 5).is_empty());
    let f = &m.recall_facts("tea", 1)[0];
    assert_eq!(f.kind, Kind::Note);
    assert_eq!(f.date.as_deref(), Some("2026-11-25"));
}

#[test]
fn prompt_block_order_and_truncation() {
    let t = TempDir::new();
    let m = t.mem();
    assert_eq!(m.prompt_block(10_000), "");
    let d1 = day(2026, 11, 1);
    let d2 = day(2026, 11, 2);
    m.remember_on(Kind::Profile, "Designer", d1).unwrap();
    m.remember_on(Kind::Note, "older note", d1).unwrap();
    m.remember_on(Kind::Note, "newer note", d2).unwrap();
    for i in 0..8 {
        m.remember_on(Kind::Howto, &format!("howto {i}"), d1).unwrap();
    }
    let full = m.prompt_block(10_000);
    assert!(full.starts_with(PROMPT_HEADER));
    let pi = full.find("Designer").unwrap();
    let ni = full.find("newer note").unwrap();
    let oi = full.find("older note").unwrap();
    let hi = full.find("howto 7").unwrap();
    assert!(pi < ni && ni < oi && oi < hi, "{full}");
    assert_eq!(full.matches("- howto").count(), PROMPT_HOWTOS);
    assert!(!full.contains("howto 0"));

    for max in [0, 10, PROMPT_HEADER.len(), PROMPT_HEADER.len() + 20, 90, 120, 200] {
        let b = m.prompt_block(max);
        assert!(b.chars().count() <= max, "max {max}: {b:?}");
        if !b.is_empty() {
            assert!(b.ends_with(|c: char| c != '\n'));
            // Every line is whole: either the header, a section title, or a bullet.
            for l in b.lines().skip(1) {
                assert!(l.starts_with("- ") || l.ends_with(':'), "{l:?}");
            }
        }
    }
    assert_eq!(m.prompt_block(PROMPT_HEADER.len()), "");
    let small = m.prompt_block(PROMPT_HEADER.len() + 30);
    assert!(small.contains("- Designer"), "{small:?}");
}

#[test]
fn prompt_block_unicode_counts_chars() {
    let t = TempDir::new();
    let m = t.mem();
    m.remember(Kind::Note, "好きな飲み物は緑茶です").unwrap();
    m.remember(Kind::Note, "Emoji ok 🪁").unwrap();
    let full = m.prompt_block(10_000);
    let n = full.chars().count();
    assert_eq!(m.prompt_block(n), full);
    assert!(m.prompt_block(n - 1).chars().count() < n);
}

#[test]
fn dictionary_dedupes_and_caps() {
    let t = TempDir::new();
    let m = t.mem();
    assert!(m.remember(Kind::Dictionary, "Kite, Halo; Neel\nkite").unwrap());
    assert!(!m.remember(Kind::Dictionary, "KITE.").unwrap());
    let s = read(&m, "dictionary.md");
    assert!(s.contains("\n- Kite\n- Halo\n- Neel\n"), "{s}");
    assert!(!s.contains("·"));
    assert_eq!(m.dictionary(), vec!["Kite", "Halo", "Neel"]);

    let mut body = String::from(Kind::Dictionary.header());
    for i in 0..150 {
        body.push_str(&format!("- word{i}\n* Word{i}\n"));
    }
    body.push_str("- Alpha, Beta\n");
    fs::write(m.root().join("dictionary.md"), body).unwrap();
    let d = m.dictionary();
    assert_eq!(d.len(), MAX_DICTIONARY);
    assert_eq!(d.last().map(String::as_str), Some("Beta"));
    assert!(!d.contains(&"word0".to_string()));
}

#[test]
fn history_round_trip_and_window() {
    let t = TempDir::new();
    let m = t.mem();
    let now = at(2026, 11, 26, 12, 0);
    let yesterday = at(2026, 11, 25, 23, 30);
    let old = at(2026, 11, 20, 12, 0);
    m.append_history_at(old, "voice", "old q", "old a").unwrap();
    m.append_history_at(yesterday, "push-to-talk", "late q\nline two", "late a").unwrap();
    m.append_history_at(at(2026, 11, 26, 11, 0), "type", "q1", "a1").unwrap();
    m.append_history_at(at(2026, 11, 26, 11, 30), "type", "q2", "a2 <!-- not a comment").unwrap();
    m.append_history_at(now, "type", "  ", "").unwrap(); // ignored

    let s = read(&m, "history/2026-11-26.md");
    assert!(s.starts_with("# Conversations · 26 November 2026\n"));
    assert!(s.contains("### 11:00 · type\n<!-- at 2026-11-26T11:00:00"));
    assert!(s.contains("**You:** q1\n**Kite:** a1\n"));
    assert!(read(&m, "history/2026-11-25.md").contains("**You:** late q line two\n"));

    let r = m.recent_history_at(now, 8, Duration::from_secs(24 * 3600));
    assert_eq!(
        r,
        vec![
            ("late q line two".to_string(), "late a".to_string()),
            ("q1".into(), "a1".into()),
            ("q2".into(), "a2 <!-- not a comment".into()),
        ]
    );
    let r = m.recent_history_at(now, 2, Duration::from_secs(24 * 3600));
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].0, "q1");
    let r = m.recent_history_at(now, 8, Duration::from_secs(45 * 60));
    assert_eq!(r, vec![("q2".to_string(), "a2 <!-- not a comment".to_string())]);
    assert!(m.recent_history_at(now, 0, Duration::from_secs(3600)).is_empty());
    // A huge window still works (bounded scan).
    let r = m.recent_history_at(now, 10, Duration::from_secs(u64::MAX));
    assert_eq!(r.len(), 4);

    // A hand edit in between is kept when we append again.
    let p = m.root().join("history/2026-11-26.md");
    let mut edited = fs::read_to_string(&p).unwrap();
    edited.push_str("my own note at the end without newline");
    fs::write(&p, &edited).unwrap();
    m.append_history_at(now, "type", "q3", "a3").unwrap();
    let s = fs::read_to_string(&p).unwrap();
    assert!(s.starts_with(&edited));
    assert!(s.ends_with("**You:** q3\n**Kite:** a3\n\n"));
    assert_eq!(m.recent_history_at(now, 1, Duration::from_secs(3600))[0].0, "q3");
    no_temp_files(&m);
}

#[test]
fn history_without_timestamp_comment_uses_heading() {
    let t = TempDir::new();
    let m = t.mem();
    fs::write(
        m.root().join("history/2026-11-26.md"),
        "# Day\n\n### 10:15 · voice\n**You:** hand written\n**Kite:** ok\n",
    )
    .unwrap();
    let r = m.recent_history_at(at(2026, 11, 26, 11, 0), 5, Duration::from_secs(3600));
    assert_eq!(r, vec![("hand written".to_string(), "ok".to_string())]);
}

#[test]
fn search_and_prune_history() {
    let t = TempDir::new();
    let m = t.mem();
    m.append_history_at(at(2026, 11, 1, 12, 0), "voice", "what's the weather", "sunny").unwrap();
    m.append_history_at(at(2026, 11, 20, 12, 0), "voice", "weather tomorrow in Pune", "rain").unwrap();
    m.append_history_at(at(2026, 11, 26, 9, 0), "type", "open figma", "done").unwrap();
    fs::write(m.root().join("history/not-a-date.md"), "keep me").unwrap();

    let hits = m.search_history("Pune weather", 5);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].question, "weather tomorrow in Pune");
    assert_eq!(hits[0].file, "history/2026-11-20.md");
    assert_eq!(hits[0].date, "2026-11-20");
    assert_eq!(hits[0].time, "12:00");
    assert_eq!(hits[1].answer, "sunny");
    assert!(m.search_history("", 5).is_empty());
    assert_eq!(m.search_history("weather", 1).len(), 1);
    assert_eq!(m.search_history("weather", 1)[0].date, "2026-11-20");

    assert_eq!(m.prune_history_on(day(2026, 11, 26), 30).unwrap(), 0);
    assert_eq!(m.prune_history_on(day(2026, 11, 26), 7).unwrap(), 1);
    assert!(!m.root().join("history/2026-11-01.md").exists());
    assert_eq!(m.prune_history_on(day(2026, 11, 26), 0).unwrap(), 1);
    assert!(m.root().join("history/2026-11-26.md").exists());
    assert!(m.root().join("history/not-a-date.md").exists());
}

#[test]
fn files_listing() {
    let t = TempDir::new();
    let m = t.mem();
    m.append_history_at(at(2026, 11, 25, 12, 0), "v", "q", "a").unwrap();
    m.append_history_at(at(2026, 11, 26, 12, 0), "v", "q", "a").unwrap();
    fs::write(m.root().join("projects.md"), "# My projects\n- a\n").unwrap();
    fs::write(m.root().join("scratch.md"), "no heading").unwrap();
    fs::write(m.root().join("readme.txt"), "ignored").unwrap();
    fs::write(m.root().join(".hidden.md"), "ignored").unwrap();
    fs::create_dir(m.root().join("people")).unwrap();
    fs::write(m.root().join("people/team.md"), "# Team\n").unwrap();
    let f = m.files();
    let names: Vec<_> = f.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "profile.md",
            "notes.md",
            "howtos.md",
            "dictionary.md",
            "people/team.md",
            "projects.md",
            "scratch.md",
            "history/2026-11-26.md",
            "history/2026-11-25.md"
        ]
    );
    assert_eq!(f[0].title, "About you");
    assert_eq!(f[0].kind, "profile");
    assert_eq!(f[1].kind, "note");
    assert_eq!(f[4].title, "Team");
    assert_eq!(f[5].title, "My projects");
    assert_eq!(f[6].title, "scratch");
    assert_eq!(f[7].title, "Conversations · 26 November 2026");
    assert_eq!(f[7].kind, "history");
    assert!(f[0].size > 0 && f[0].modified_ms > 0);
    // JSON shape for the Memory page.
    let v = serde_json::to_value(&f[0]).unwrap();
    assert!(v.get("modified_ms").is_some() && v.get("title").is_some());
}

#[test]
fn read_write_file_and_traversal() {
    let t = TempDir::new();
    let m = t.mem();
    let outside = t.0.join("secret.md");
    fs::write(&outside, "secret").unwrap();

    assert!(m.read_file("profile.md").unwrap().starts_with("# About you"));
    m.write_file("notes.md", "# Notes\n- edited by hand\n").unwrap();
    assert_eq!(m.facts(Kind::Note)[0].text, "edited by hand");
    m.write_file("history/2026-11-26.md", "# edited\n").unwrap();
    m.write_file("projects.md", "# Projects\n").unwrap();
    assert_eq!(m.read_file("projects.md").unwrap(), "# Projects\n");
    m.write_file("people/team.md", "# Team\n").unwrap();
    assert_eq!(m.read_file("people/team.md").unwrap(), "# Team\n");

    for bad in [
        "../secret.md",
        "history/../../secret.md",
        "/etc/hosts",
        outside.to_str().unwrap(),
        "~/secret.md",
        ".lock",
        "notes.txt",
        "a/b/c.md",
        "",
        "missing.md",
    ] {
        assert!(m.read_file(bad).is_err(), "read {bad:?}");
        if bad != "missing.md" {
            assert!(m.write_file(bad, "x").is_err(), "write {bad:?}");
        }
    }
    assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // A link escaping the root is refused for reads and writes.
        symlink(&outside, m.root().join("escape.md")).unwrap();
        assert!(m.read_file("escape.md").is_err());
        assert!(m.write_file("escape.md", "pwned").is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");
        // A linked folder escaping the root too.
        let outdir = t.0.join("outdir");
        fs::create_dir(&outdir).unwrap();
        symlink(&outdir, m.root().join("linkdir")).unwrap();
        assert!(m.write_file("linkdir/x.md", "pwned").is_err());
        assert!(!outdir.join("x.md").exists());
        // A link inside the root is fine and the link survives the write.
        symlink(m.root().join("projects.md"), m.root().join("alias.md")).unwrap();
        m.write_file("alias.md", "# via alias\n").unwrap();
        assert_eq!(m.read_file("projects.md").unwrap(), "# via alias\n");
        assert!(fs::symlink_metadata(m.root().join("alias.md")).unwrap().file_type().is_symlink());
        // Escaping links aren't listed.
        assert!(m.files().iter().all(|f| f.name != "escape.md"));
    }
    no_temp_files(&m);
}

#[test]
fn concurrent_threads_lose_nothing() {
    let t = TempDir::new();
    let m = Arc::new(t.mem());
    let m2 = Arc::new(t.mem()); // a second handle simulates another process
    let mut handles = Vec::new();
    for th in 0..8 {
        let m = if th % 2 == 0 { m.clone() } else { m2.clone() };
        handles.push(std::thread::spawn(move || {
            for i in 0..15 {
                assert!(m.remember(Kind::Note, &format!("thread {th} fact {i}")).unwrap());
                if i % 5 == 0 {
                    m.append_history("voice", &format!("t{th} q{i}"), "a").unwrap();
                }
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(m.facts(Kind::Note).len(), 8 * 15);
    assert_eq!(m.recent_history(100, Duration::from_secs(3600)).len(), 8 * 3);
    no_temp_files(&m);
}

#[test]
fn unicode_facts() {
    let t = TempDir::new();
    let m = t.mem();
    assert!(m.remember(Kind::Note, "Mon café préféré est Ça Va").unwrap());
    assert!(!m.remember(Kind::Note, "MON CAFÉ PRÉFÉRÉ EST ÇA VA").unwrap());
    assert!(m.remember(Kind::Note, "東京に住んでいます").unwrap());
    assert_eq!(m.recall("café", 5), vec!["Mon café préféré est Ça Va"]);
    assert_eq!(m.forget("\"東京\"").unwrap(), vec!["東京に住んでいます"]);
}

#[test]
fn memory_is_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<Memory>();
}

#[test]
fn kind_parse_and_job_path() {
    assert_eq!(Kind::parse("Notes"), Some(Kind::Note));
    assert_eq!(Kind::parse("how-to"), Some(Kind::Howto));
    assert_eq!(Kind::parse("about me"), Some(Kind::Profile));
    assert_eq!(Kind::parse("dictionary"), Some(Kind::Dictionary));
    assert_eq!(Kind::parse("bogus"), None);
    assert_eq!(serde_json::to_string(&Kind::Howto).unwrap(), "\"howto\"");
    assert_eq!(
        job_memory_path(Path::new("/Users/x/Kite/Jobs/abc")),
        PathBuf::from("/Users/x/Kite/Jobs/abc/.kite/memory.md")
    );
}

#[test]
fn forget_refuses_stopword_queries_and_can_skip_archives() {
    let t = TempDir::new();
    let m = t.mem();
    let d = day(2026, 11, 26);
    m.remember_on(Kind::Note, "I park on level 3", d).unwrap();
    m.remember_on(Kind::Note, "Tell me jokes in the morning", d).unwrap();
    m.remember_on(Kind::Profile, "I am vegetarian", d).unwrap();
    // Only stopwords: nothing is removed (the old fallback matched every fact with "me"/"i").
    for q in ["me", "i", "about me", "forget about me", "everything", "it", "\"about me\"", "   "] {
        assert!(!Memory::forget_query_ok(q), "{q}");
        assert!(m.forget(q).unwrap().is_empty(), "{q}");
    }
    assert_eq!(m.facts(Kind::Note).len(), 2);
    assert!(Memory::forget_query_ok("park level"));
    // A dry run reports without removing.
    assert_eq!(m.forget_preview("park", false), vec!["I park on level 3"]);
    assert_eq!(m.facts(Kind::Note).len(), 2);
    // Archives can be left alone.
    fs::write(t.0.join("memory/notes-archive.md"), "# Notes archive\n\n- I park on level 9  ·  2025-01-01\n").unwrap();
    let gone = m.forget_with("park", ForgetOpts { archives: false, dry_run: false }).unwrap();
    assert_eq!(gone, vec!["I park on level 3"]);
    assert!(read(&m, "notes-archive.md").contains("level 9"));
}

#[test]
fn recent_history_after_a_reset_marker() {
    let t = TempDir::new();
    let m = t.mem();
    m.append_history("typed", "first question", "first answer").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let mark = chrono::Local::now();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    m.append_history("typed", "second question", "second answer").unwrap();
    let all = m.recent_history_after(8, std::time::Duration::from_secs(600), None);
    assert_eq!(all.len(), 2);
    let after = m.recent_history_after(8, std::time::Duration::from_secs(600), Some(mark));
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].1, "second question");
    assert!(after[0].0 > mark);
}
