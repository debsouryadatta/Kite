//! memory: Kite's local Markdown memory (see docs/plan/CONTRACTS.md, WS3).
//!
//! Layout under `root`:
//! ```text
//! profile.md            # About you
//! notes.md              # Things you asked Kite to remember
//! howtos.md             # Learned how-tos
//! dictionary.md         # Words/names for speech recognition
//! notes-archive.md      # (and profile-/howtos-/dictionary-archive.md) overflow, created lazily
//! history/YYYY-MM-DD.md # Conversation log
//! ```
//! Facts are bullet lines, `- text  ·  YYYY-MM-DD`. Files are re-read before
//! every change and written atomically, so hand edits are never lost.
//! All calls are blocking file I/O: call them from a blocking thread.

mod doc;
mod fsx;
mod history;
mod text;

use anyhow::{Result, bail};
use chrono::{DateTime, Local, NaiveDate, TimeDelta};
use doc::{Doc, DocFact, effective_dates, format_fact, order_oldest_first};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};
use text::Query;

/// Longest fact we store (chars).
pub const MAX_FACT_CHARS: usize = 500;
/// Longest dictionary entry (chars).
pub const MAX_WORD_CHARS: usize = 100;
/// Facts kept per file before the oldest roll into the archive file.
pub const MAX_FACTS_PER_FILE: usize = 400;
/// Entries returned by [`Memory::dictionary`].
pub const MAX_DICTIONARY: usize = 100;
/// How-tos included in [`Memory::prompt_block`].
pub const PROMPT_HOWTOS: usize = 5;
/// History files scanned by [`Memory::search_history`] (newest first).
const SEARCH_HISTORY_FILES: usize = 120;
/// Furthest back [`Memory::recent_history`] looks, in days.
const RECENT_HISTORY_DAYS: u64 = 31;

pub const PROMPT_HEADER: &str = "What you know about the user (from memory files; may be outdated):";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Profile,
    Note,
    Howto,
    Dictionary,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Profile, Kind::Note, Kind::Howto, Kind::Dictionary];

    /// The file this kind lives in, relative to the root.
    pub fn file_name(self) -> &'static str {
        match self {
            Kind::Profile => "profile.md",
            Kind::Note => "notes.md",
            Kind::Howto => "howtos.md",
            Kind::Dictionary => "dictionary.md",
        }
    }

    /// Where overflow from this kind's file goes (created when first needed).
    pub fn archive_name(self) -> &'static str {
        match self {
            Kind::Profile => "profile-archive.md",
            Kind::Note => "notes-archive.md",
            Kind::Howto => "howtos-archive.md",
            Kind::Dictionary => "dictionary-archive.md",
        }
    }

    /// Lenient parse for tool calls: "note", "notes", "profile", "about me", "howto", "how-to", "dictionary", "word".
    pub fn parse(s: &str) -> Option<Kind> {
        let k: String = s.trim().to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        match k.as_str() {
            "profile" | "aboutyou" | "aboutme" | "me" | "user" => Some(Kind::Profile),
            "note" | "notes" | "memory" | "fact" => Some(Kind::Note),
            "howto" | "howtos" | "learned" | "learning" => Some(Kind::Howto),
            "dictionary" | "dict" | "word" | "words" | "vocabulary" => Some(Kind::Dictionary),
            _ => None,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Kind::Profile => "About you",
            Kind::Note => "Notes",
            Kind::Howto => "How-tos",
            Kind::Dictionary => "Dictionary",
        }
    }

    fn header(self) -> &'static str {
        match self {
            Kind::Profile => "# About you\n\nWhat Kite knows about you. It's your file: edit, add or delete any line.\n\n",
            Kind::Note => "# Notes\n\nThings you asked Kite to remember. Edit or delete any line; Kite re-reads this file every time.\n\n",
            Kind::Howto => "# How-tos\n\nThings Kite learned about how your setup works. Edit or delete anything that's wrong.\n\n",
            Kind::Dictionary => "# Dictionary\n\nWords and names Kite should recognise when you speak, one per line. Edit freely.\n\n",
        }
    }

    fn archive_header(self) -> String {
        format!(
            "# {} archive\n\nOlder lines that rolled out of {} when it got full. Kite still searches them when asked; edit or delete freely.\n\n",
            self.title(),
            self.file_name()
        )
    }

    fn max_chars(self) -> usize {
        if self == Kind::Dictionary { MAX_WORD_CHARS } else { MAX_FACT_CHARS }
    }
}

/// A fact as read from a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fact {
    pub kind: Kind,
    pub text: String,
    /// "YYYY-MM-DD" when the line has a date.
    pub date: Option<String>,
    /// True when it came from an archive file.
    pub archived: bool,
}

/// A memory file, for the Settings Memory page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileInfo {
    /// Relative to the root, '/'-separated ("notes.md", "history/2026-11-26.md").
    pub name: String,
    /// Human title ("About you", "Conversations · 26 November 2026").
    pub title: String,
    /// "profile" | "note" | "howto" | "dictionary" | "archive" | "history" | "other".
    pub kind: String,
    pub size: u64,
    /// Modified time, ms since the Unix epoch (0 if unknown).
    pub modified_ms: u64,
}

/// One history match.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryHit {
    /// "YYYY-MM-DD"
    pub date: String,
    /// "HH:MM"
    pub time: String,
    pub mode: String,
    pub question: String,
    pub answer: String,
    /// Relative file name, for opening it in the Memory page.
    pub file: String,
    /// Full local timestamp (RFC 3339).
    pub at: String,
}

/// How [`Memory::forget_with`] works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForgetOpts {
    /// Also remove matches from the archive files (Settings → Memory does; the voice doesn't).
    pub archives: bool,
    /// Only report what would be removed.
    pub dry_run: bool,
}

impl Default for ForgetOpts {
    fn default() -> Self {
        Self { archives: true, dry_run: false }
    }
}

/// The memory store. Cheap to share behind an `Arc`; all methods take `&self`.
pub struct Memory {
    root: PathBuf,
    lock: Mutex<()>,
}

/// Held during every read-modify-write: thread lock, then process lock.
struct WriteGuard<'a> {
    _proc: fsx::ProcessLock,
    _thread: MutexGuard<'a, ()>,
}

impl Memory {
    /// Open (and create if needed) the memory folder. Missing core files are
    /// created with their friendly headers; existing files are never touched.
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(root.join("history"))?;
        let root = fs::canonicalize(&root)?;
        let mem = Memory { root, lock: Mutex::new(()) };
        {
            let _g = mem.write_guard();
            for kind in Kind::ALL {
                let p = mem.root.join(kind.file_name());
                if fs::symlink_metadata(&p).is_err() {
                    fsx::atomic_write(&p, kind.header())?;
                }
            }
        }
        Ok(mem)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn write_guard(&self) -> WriteGuard<'_> {
        let thread = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        WriteGuard { _proc: fsx::ProcessLock::acquire(&self.root), _thread: thread }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn load_lossy(&self, name: &str) -> Doc {
        Doc::parse(&fsx::read_lossy(&self.path(name)).unwrap_or_default())
    }

    /// Remember a fact. Returns `Ok(false)` if it (or a near-duplicate with the
    /// same words) is already stored. For `Dictionary`, comma- or line-separated
    /// input adds several words (true if any was new).
    pub fn remember(&self, kind: Kind, text: &str) -> Result<bool> {
        self.remember_on(kind, text, Local::now().date_naive())
    }

    fn remember_on(&self, kind: Kind, text: &str, today: NaiveDate) -> Result<bool> {
        let items: Vec<String> = if kind == Kind::Dictionary {
            text.split(['\n', ',', ';'])
                .map(|w| text::normalise_fact(w, kind.max_chars(), true))
                .filter(|w| !w.is_empty())
                .collect()
        } else {
            let one = text::normalise_fact(text, kind.max_chars(), false);
            if one.is_empty() { Vec::new() } else { vec![one] }
        };
        if items.is_empty() {
            bail!("nothing to remember");
        }
        let _g = self.write_guard();
        // Duplicates are checked across the prompt-visible fact files.
        let peers: &[Kind] = if kind == Kind::Dictionary {
            &[Kind::Dictionary]
        } else {
            &[Kind::Profile, Kind::Note, Kind::Howto]
        };
        // Strict read of the file we modify (so we never rewrite bytes we
        // didn't understand); lossy reads of the others, which are only compared.
        let mut doc = Doc::parse(&fsx::read_strict(&self.path(kind.file_name()))?.unwrap_or_default());
        let mut existing: Vec<String> = doc.facts().into_iter().map(|f| f.text).collect();
        for &k in peers.iter().filter(|&&k| k != kind) {
            existing.extend(self.load_lossy(k.file_name()).facts().into_iter().map(|f| f.text));
        }
        if doc.is_blank() {
            doc.seed(kind.header());
        }
        let date = if kind == Kind::Dictionary { None } else { Some(today) };
        let mut added = 0usize;
        for item in items {
            if existing.iter().any(|e| text::is_duplicate(e, &item)) {
                continue;
            }
            doc.append_line(&format_fact(&item, date));
            existing.push(item);
            added += 1;
        }
        if added == 0 {
            return Ok(false);
        }
        self.roll_overflow(kind, &mut doc)?;
        fsx::atomic_write(&self.path(kind.file_name()), &doc.render())?;
        tracing::debug!(kind = ?kind, added, "memory: remembered");
        Ok(true)
    }

    /// Move the oldest facts beyond the cap into the archive (archive written
    /// first, so a crash can duplicate a line but never lose one).
    fn roll_overflow(&self, kind: Kind, doc: &mut Doc) -> Result<()> {
        let facts = doc.facts();
        if facts.len() <= MAX_FACTS_PER_FILE {
            return Ok(());
        }
        let n = facts.len() - MAX_FACTS_PER_FILE;
        let order = order_oldest_first(&facts);
        let mut roll: Vec<usize> = order.into_iter().take(n).collect();
        roll.sort_unstable();
        let apath = self.path(kind.archive_name());
        let mut archive = Doc::parse(&fsx::read_strict(&apath)?.unwrap_or_default());
        if archive.is_blank() {
            archive.seed(&kind.archive_header());
        }
        let mut lines = BTreeSet::new();
        for i in roll {
            let f = &facts[i];
            let raw = doc.line(f.line).unwrap_or_default().trim().to_string();
            archive.append_line(&raw);
            lines.insert(f.line);
        }
        fsx::atomic_write(&apath, &archive.render())?;
        doc.remove_lines(&lines);
        tracing::debug!(kind = ?kind, rolled = n, "memory: archived oldest facts");
        Ok(())
    }

    /// Remove every fact line matching `query` from profile, notes, how-tos,
    /// dictionary and their archives (never history, headings or prose).
    /// Matching is case-insensitive and word-based (all meaningful words must
    /// appear); `"quoted phrases"` must appear exactly. Returns the removed
    /// facts' text. An empty query removes nothing.
    pub fn forget(&self, query: &str) -> Result<Vec<String>> {
        self.forget_with(query, ForgetOpts::default())
    }

    /// Does `query` name anything a forget could match? Queries made only of stopwords
    /// ("forget about me", "delete everything I said") never delete anything.
    pub fn forget_query_ok(query: &str) -> bool {
        let q = Query::parse(query);
        !q.is_empty() && q.has_content()
    }

    /// The facts `forget_with(query, opts)` would remove, without removing them.
    pub fn forget_preview(&self, query: &str, archives: bool) -> Vec<String> {
        self.forget_with(query, ForgetOpts { archives, dry_run: true }).unwrap_or_default()
    }

    /// `forget` with options: skip the archive files (the voice brain only touches live facts),
    /// or a dry run. Stopword-only queries match nothing.
    pub fn forget_with(&self, query: &str, opts: ForgetOpts) -> Result<Vec<String>> {
        let q = Query::parse(query);
        if q.is_empty() || !q.has_content() {
            return Ok(Vec::new());
        }
        let _g = self.write_guard();
        let mut removed = Vec::new();
        let mut first_err = None;
        let names: Vec<&'static str> = if opts.archives { Self::fact_file_names() } else { Kind::ALL.iter().map(|k| k.file_name()).collect() };
        for name in names {
            let path = self.path(name);
            let raw = match fsx::read_strict(&path) {
                Ok(Some(r)) => r,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(file = name, "memory: forget skipped a file it can't read");
                    first_err.get_or_insert(e);
                    continue;
                }
            };
            let mut doc = Doc::parse(&raw);
            let mut lines = BTreeSet::new();
            let mut texts = Vec::new();
            for f in doc.facts() {
                if q.matches_all(&f.text) {
                    lines.insert(f.line);
                    texts.push(f.text);
                }
            }
            if lines.is_empty() {
                continue;
            }
            if opts.dry_run {
                removed.extend(texts);
                continue;
            }
            doc.remove_lines(&lines);
            if let Err(e) = fsx::atomic_write(&path, &doc.render()) {
                first_err.get_or_insert(e);
                continue;
            }
            removed.extend(texts);
        }
        tracing::debug!(removed = removed.len(), "memory: forget");
        match first_err {
            Some(e) if removed.is_empty() => Err(e),
            _ => Ok(removed),
        }
    }

    fn fact_file_names() -> Vec<&'static str> {
        Kind::ALL.iter().flat_map(|k| [k.file_name(), k.archive_name()]).collect()
    }

    /// All facts of one kind, in file order (archives excluded).
    pub fn facts(&self, kind: Kind) -> Vec<Fact> {
        self.load_lossy(kind.file_name())
            .facts()
            .into_iter()
            .map(|f| to_fact(kind, f, false))
            .collect()
    }

    /// Keyword recall over profile, notes, how-tos and archives, ranked by word
    /// overlap plus recency. Returns fact text.
    pub fn recall(&self, query: &str, max: usize) -> Vec<String> {
        self.recall_facts(query, max).into_iter().map(|f| f.text).collect()
    }

    /// Like [`Memory::recall`] but with kind and date.
    pub fn recall_facts(&self, query: &str, max: usize) -> Vec<Fact> {
        self.recall_on(query, max, Local::now().date_naive())
    }

    fn recall_on(&self, query: &str, max: usize, today: NaiveDate) -> Vec<Fact> {
        let q = Query::parse(query);
        if q.is_empty() || max == 0 {
            return Vec::new();
        }
        if q.is_generic() {
            // "what do you know about me": the newest profile facts, then notes.
            let mut out = Vec::new();
            for kind in [Kind::Profile, Kind::Note] {
                let facts = self.load_lossy(kind.file_name()).facts();
                for i in order_oldest_first(&facts).into_iter().rev() {
                    if out.len() >= max {
                        return out;
                    }
                    out.push(to_fact(kind, facts[i].clone(), false));
                }
            }
            return out;
        }
        let mut scored: Vec<(f64, NaiveDate, usize, Fact)> = Vec::new();
        let mut seq = 0usize;
        for kind in [Kind::Profile, Kind::Note, Kind::Howto] {
            for archived in [false, true] {
                let name = if archived { kind.archive_name() } else { kind.file_name() };
                let facts = self.load_lossy(name).facts();
                let eff = effective_dates(&facts);
                for (f, d) in facts.into_iter().zip(eff) {
                    seq += 1;
                    let overlap = q.overlap(&f.text);
                    if overlap <= 0.0 {
                        continue;
                    }
                    let age = today.signed_duration_since(d).num_days().max(0) as f64;
                    let recency = if d == NaiveDate::MIN { 0.0 } else { 1.0 / (1.0 + age / 30.0) };
                    let mut score = overlap + 0.25 * recency;
                    if archived {
                        score *= 0.6;
                    }
                    if kind == Kind::Profile {
                        score += 0.02;
                    }
                    scored.push((score, d, seq, to_fact(kind, f, archived)));
                }
            }
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2)));
        let mut out: Vec<Fact> = Vec::new();
        for (_, _, _, f) in scored {
            if out.iter().any(|o| text::dedupe_key(&o.text) == text::dedupe_key(&f.text)) {
                continue;
            }
            out.push(f);
            if out.len() >= max {
                break;
            }
        }
        out
    }

    /// A compact prompt section: header, profile, notes (newest first), then
    /// up to 5 how-tos. Never longer than `max_chars` chars, never cuts a line;
    /// empty when nothing is stored or nothing fits.
    pub fn prompt_block(&self, max_chars: usize) -> String {
        let sections = [
            ("About the user:", newest_first(&self.load_lossy(Kind::Profile.file_name()).facts(), usize::MAX)),
            ("Notes (newest first):", newest_first(&self.load_lossy(Kind::Note.file_name()).facts(), usize::MAX)),
            ("How-tos learned earlier:", newest_first(&self.load_lossy(Kind::Howto.file_name()).facts(), PROMPT_HOWTOS)),
        ];
        build_prompt(&sections, max_chars)
    }

    /// Dictionary words and phrases (deduped case-insensitively), at most 100,
    /// newest kept, in file order.
    pub fn dictionary(&self) -> Vec<String> {
        let facts = self.load_lossy(Kind::Dictionary.file_name()).facts();
        let mut seen = BTreeSet::new();
        let mut words: Vec<String> = Vec::new();
        for f in facts {
            for w in f.text.split([',', ';']) {
                let w = text::normalise_fact(w, MAX_WORD_CHARS, true);
                if !w.is_empty() && seen.insert(w.to_lowercase()) {
                    words.push(w);
                }
            }
        }
        if words.len() > MAX_DICTIONARY {
            words.drain(..words.len() - MAX_DICTIONARY);
        }
        words
    }

    /// Append one exchange to today's history file (never rewrites it).
    pub fn append_history(&self, mode: &str, q: &str, a: &str) -> Result<()> {
        self.append_history_at(Local::now(), mode, q, a)
    }

    fn append_history_at(&self, at: DateTime<Local>, mode: &str, q: &str, a: &str) -> Result<()> {
        if q.trim().is_empty() && a.trim().is_empty() {
            return Ok(());
        }
        let entry = history::format_entry(at, mode, q, a);
        let _g = self.write_guard();
        let dir = self.path("history");
        fs::create_dir_all(&dir)?;
        let path = dir.join(history::file_name(at.date_naive()));
        let empty = fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(true);
        if empty {
            let mut s = history::header(at.date_naive());
            s.push_str(&entry);
            fsx::atomic_write(&path, &s)
        } else {
            fsx::append(&path, &entry)
        }
    }

    /// The newest `max_pairs` (question, answer) pairs no older than `within`,
    /// oldest first (ready to replay into a conversation).
    pub fn recent_history(&self, max_pairs: usize, within: Duration) -> Vec<(String, String)> {
        self.recent_history_at(Local::now(), max_pairs, within)
    }

    /// Like [`Memory::recent_history`], with each entry's time, keeping only entries strictly
    /// after `after` (e.g. when the user last started a new conversation).
    pub fn recent_history_after(&self, max_pairs: usize, within: Duration, after: Option<DateTime<Local>>) -> Vec<(DateTime<Local>, String, String)> {
        let mut entries = self.recent_entries_at(Local::now(), usize::MAX, within);
        if let Some(a) = after {
            entries.retain(|e| e.at > a);
        }
        let skip = entries.len().saturating_sub(max_pairs);
        entries.into_iter().skip(skip).map(|e| (e.at, e.question, e.answer)).collect()
    }

    fn recent_history_at(&self, now: DateTime<Local>, max_pairs: usize, within: Duration) -> Vec<(String, String)> {
        self.recent_entries_at(now, max_pairs, within).into_iter().map(|e| (e.question, e.answer)).collect()
    }

    fn recent_entries_at(&self, now: DateTime<Local>, max_pairs: usize, within: Duration) -> Vec<history::Entry> {
        if max_pairs == 0 {
            return Vec::new();
        }
        let cutoff = TimeDelta::from_std(within).ok().and_then(|d| now.checked_sub_signed(d));
        let today = now.date_naive();
        let mut entries = Vec::new();
        let mut date = today;
        for _ in 0..=RECENT_HISTORY_DAYS {
            if let Some(c) = cutoff
                && date < c.date_naive() {
                    break;
                }
            let path = self.path("history").join(history::file_name(date));
            if let Some(text) = fsx::read_lossy(&path) {
                entries.extend(history::parse(date, &text));
            }
            match date.pred_opt() {
                Some(d) => date = d,
                None => break,
            }
        }
        entries.retain(|e| cutoff.is_none_or(|c| e.at >= c));
        entries.sort_by_key(|e| e.at);
        let skip = entries.len().saturating_sub(max_pairs);
        entries.into_iter().skip(skip).collect()
    }

    /// Search history (newest files first), ranked by word overlap then time.
    pub fn search_history(&self, query: &str, max: usize) -> Vec<HistoryHit> {
        let q = Query::parse(query);
        if q.is_empty() || max == 0 {
            return Vec::new();
        }
        let mut hits: Vec<(f64, history::Entry, String)> = Vec::new();
        for (date, name) in self.history_files().into_iter().take(SEARCH_HISTORY_FILES) {
            let Some(text) = fsx::read_lossy(&self.path("history").join(&name)) else { continue };
            for e in history::parse(date, &text) {
                let s = q.overlap(&format!("{} {}", e.question, e.answer));
                if s > 0.0 {
                    hits.push((s, e, format!("history/{name}")));
                }
            }
        }
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.at.cmp(&a.1.at)));
        hits.into_iter()
            .take(max)
            .map(|(_, e, file)| HistoryHit {
                date: e.at.format("%Y-%m-%d").to_string(),
                time: e.time,
                mode: e.mode,
                question: e.question,
                answer: e.answer,
                file,
                at: e.at.to_rfc3339(),
            })
            .collect()
    }

    /// History files (strict `YYYY-MM-DD.md`), newest first.
    fn history_files(&self) -> Vec<(NaiveDate, String)> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(self.path("history")) else { return out };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(d) = history::date_of_file(&name)
                && e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    out.push((d, name));
                }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.0));
        out
    }

    /// Delete history files older than the last `keep_days` days (today
    /// counts as one; `0` is treated as `1`). Returns how many were deleted.
    pub fn prune_history(&self, keep_days: u32) -> Result<usize> {
        self.prune_history_on(Local::now().date_naive(), keep_days)
    }

    fn prune_history_on(&self, today: NaiveDate, keep_days: u32) -> Result<usize> {
        let keep = u64::from(keep_days.max(1));
        let Some(oldest_kept) = today.checked_sub_days(chrono::Days::new(keep - 1)) else {
            return Ok(0);
        };
        let _g = self.write_guard();
        let mut n = 0;
        for (d, name) in self.history_files() {
            if d < oldest_kept {
                fs::remove_file(self.path("history").join(&name))?;
                n += 1;
            }
        }
        if n > 0 {
            tracing::debug!(removed = n, "memory: pruned history");
        }
        Ok(n)
    }

    /// Every `.md` memory file in the root and one level of sub-folders: core
    /// files first, then archives, other files, and history newest first.
    /// Hidden files and links leaving the root are skipped.
    pub fn files(&self) -> Vec<FileInfo> {
        let mut out = Vec::new();
        let mut list = |dir: &Path, prefix: &str| {
            let Ok(rd) = fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !name.to_lowercase().ends_with(".md") {
                    continue;
                }
                let rel = format!("{prefix}{name}");
                let Ok(real) = fsx::resolve_inside(&self.root, &rel, false) else { continue };
                let Ok(meta) = fs::metadata(&real) else { continue };
                let modified_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let (title, kind) = self.describe(&rel, &real);
                out.push(FileInfo { name: rel, title, kind, size: meta.len(), modified_ms });
            }
        };
        list(&self.root, "");
        // One level of sub-folders (history/, plus any the user made via write_file).
        // Linked folders are skipped; resolve_inside re-checks every file anyway.
        let mut dirs: Vec<String> = fs::read_dir(&self.root)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.starts_with('.'))
                    .collect()
            })
            .unwrap_or_default();
        dirs.sort();
        for d in dirs {
            list(&self.root.join(&d), &format!("{d}/"));
        }
        let rank = |f: &FileInfo| -> (u8, String) {
            if let Some(i) = Kind::ALL.iter().position(|k| k.file_name() == f.name) {
                return (i as u8, String::new());
            }
            match f.kind.as_str() {
                "archive" => (10, f.name.clone()),
                "history" => (30, String::new()),
                _ => (20, f.name.clone()),
            }
        };
        out.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| b.name.cmp(&a.name)));
        out
    }

    fn describe(&self, rel: &str, real: &Path) -> (String, String) {
        for k in Kind::ALL {
            if rel == k.file_name() {
                return (k.title().to_string(), format!("{k:?}").to_lowercase());
            }
            if rel == k.archive_name() {
                return (format!("{} archive", k.title()), "archive".into());
            }
        }
        if let Some(name) = rel.strip_prefix("history/")
            && let Some(d) = history::date_of_file(name) {
                return (format!("Conversations · {}", d.format("%-d %B %Y")), "history".into());
            }
        // Other files: first "# " heading, else the file stem.
        let heading = fsx::read_lossy(real).and_then(|t| {
            t.lines()
                .take(20)
                .find_map(|l| l.trim().strip_prefix("# ").map(|h| text::truncate_chars(h.trim(), 80)))
        });
        let stem = Path::new(rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        (heading.filter(|h| !h.is_empty()).unwrap_or(stem), "other".into())
    }

    /// Read a memory file by relative name (e.g. "notes.md",
    /// "history/2026-11-26.md"). Rejects absolute paths, "..", hidden names,
    /// non-.md files and symlinks leaving the root.
    pub fn read_file(&self, name: &str) -> Result<String> {
        let path = fsx::resolve_inside(&self.root, name, false)?;
        let meta = fs::metadata(&path)?;
        if meta.len() > fsx::MAX_FILE_BYTES {
            bail!("that memory file is too large to open");
        }
        Ok(String::from_utf8_lossy(&fs::read(&path)?).into_owned())
    }

    /// Replace a memory file's text (atomic). Same name rules as `read_file`;
    /// may create a new `.md` file (or one sub-folder level) inside the root.
    pub fn write_file(&self, name: &str, text: &str) -> Result<()> {
        if text.len() as u64 > fsx::MAX_FILE_BYTES {
            bail!("that text is too large for a memory file");
        }
        let _g = self.write_guard();
        let path = fsx::resolve_inside(&self.root, name, true)?;
        fsx::atomic_write(&path, text)?;
        tracing::debug!(bytes = text.len(), "memory: file written from settings");
        Ok(())
    }
}

/// `<job>/.kite/memory.md`: a background job's own memory file.
pub fn job_memory_path(job_dir: &Path) -> PathBuf {
    job_dir.join(".kite").join("memory.md")
}

fn to_fact(kind: Kind, f: DocFact, archived: bool) -> Fact {
    Fact { kind, text: f.text, date: f.date.map(|d| d.format("%Y-%m-%d").to_string()), archived }
}

fn newest_first(facts: &[DocFact], max: usize) -> Vec<String> {
    order_oldest_first(facts).into_iter().rev().take(max).map(|i| facts[i].text.clone()).collect()
}

fn build_prompt(sections: &[(&str, Vec<String>)], max_chars: usize) -> String {
    if sections.iter().all(|(_, items)| items.is_empty()) {
        return String::new();
    }
    let mut out = String::from(PROMPT_HEADER);
    let mut used = PROMPT_HEADER.chars().count();
    let mut any = false;
    if used > max_chars {
        return String::new();
    }
    for (title, items) in sections {
        let mut titled = false;
        for item in items {
            let line = format!("\n- {item}");
            let line_len = line.chars().count();
            let title_len = if titled { 0 } else { 1 + title.chars().count() };
            if used + title_len + line_len > max_chars {
                continue; // skip a line that doesn't fit; a shorter one may
            }
            if !titled {
                out.push('\n');
                out.push_str(title);
                used += title_len;
                titled = true;
            }
            out.push_str(&line);
            used += line_len;
            any = true;
        }
    }
    if any { out } else { String::new() }
}

#[cfg(test)]
mod tests;
