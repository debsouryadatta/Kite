# memory

Kite's local Markdown memory (WS3, see `docs/plan/CONTRACTS.md`). Plain files the user can read and edit:
`profile.md`, `notes.md`, `howtos.md`, `dictionary.md`, `history/YYYY-MM-DD.md`, plus `*-archive.md`
(overflow beyond 400 facts per file, created lazily). Facts are bullets: `- text  ·  YYYY-MM-DD`.

```rust
let mem = Memory::open(settings_dir.join("memory"))?;        // creates files with friendly headers
mem.remember(Kind::Note, "I like green tea")?;              // Ok(false) if (near-)duplicate
mem.forget("my address")?;                                  // word match; "quoted phrase" = exact
mem.recall("dentist", 5);  mem.recall_facts(..);  mem.facts(Kind::Profile);
mem.prompt_block(1500);                                     // "" when empty; never cuts a line
mem.dictionary();                                           // <= 100 words for speech hints
mem.append_history("push-to-talk", q, a)?;  mem.recent_history(8, idle);  mem.search_history(q, 10);
mem.prune_history(90)?;  mem.files();  mem.read_file("notes.md")?;  mem.write_file("notes.md", text)?;
job_memory_path(job_dir);                                   // <job>/.kite/memory.md
```

Guarantees: every change re-reads the file and only appends or deletes whole bullet lines (headings, prose,
code blocks and HTML comments are never rewritten); writes are atomic (temp + fsync + rename) and serialised
by a mutex plus a best-effort `flock` on `<root>/.lock`; a file that isn't valid UTF-8 is never rewritten;
`read_file`/`write_file` only accept relative `.md` names inside the root (no `..`, hidden or absolute
names, no symlinks leaving the root). All calls are blocking file I/O: use `spawn_blocking`.

Test: `cargo test -p memory` · `cargo clippy -p memory --all-targets` ·
`cargo run -p memory --example probe` (temp dir only; `KEEP=1` keeps it).
