//! Conversation history: `history/YYYY-MM-DD.md`, one entry per exchange.
//!
//! ```text
//! ### 14:03 · push-to-talk
//! <!-- at 2026-11-26T14:03:27+05:30 -->
//! **You:** what's on my screen?
//! **Kite:** A spreadsheet with …
//! ```
//! The HTML comment carries the full local time; if a hand edit drops it, the
//! file's date plus the `HH:MM` heading is used instead.

use crate::text::{collapse_ws, truncate_chars};
use chrono::{DateTime, Local, NaiveDate, NaiveTime, SecondsFormat, TimeZone};

pub(crate) const MAX_TURN_CHARS: usize = 8000;
pub(crate) const MAX_MODE_CHARS: usize = 40;

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub at: DateTime<Local>,
    pub time: String,
    pub mode: String,
    pub question: String,
    pub answer: String,
}

pub(crate) fn file_name(date: NaiveDate) -> String {
    format!("{}.md", date.format("%Y-%m-%d"))
}

/// "2026-11-26.md" → date. Strict, so prune never touches other files.
pub(crate) fn date_of_file(name: &str) -> Option<NaiveDate> {
    crate::doc::parse_date(name.strip_suffix(".md")?)
}

pub(crate) fn header(date: NaiveDate) -> String {
    format!(
        "# Conversations · {}\n\nWhat you and Kite said on this day. Edit or delete anything; Kite only reads it back for context.\n\n",
        date.format("%-d %B %Y")
    )
}

fn one_line(s: &str, max: usize) -> String {
    truncate_chars(&collapse_ws(s), max)
}

pub(crate) fn format_entry(at: DateTime<Local>, mode: &str, q: &str, a: &str) -> String {
    let mode = one_line(&mode.replace('·', "-"), MAX_MODE_CHARS);
    let mode = if mode.is_empty() { "chat".to_string() } else { mode };
    format!(
        "### {} · {}\n<!-- at {} -->\n**You:** {}\n**Kite:** {}\n\n",
        at.format("%H:%M"),
        mode,
        at.to_rfc3339_opts(SecondsFormat::Secs, false),
        escape(&one_line(q, MAX_TURN_CHARS)),
        escape(&one_line(a, MAX_TURN_CHARS)),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    None,
    Q,
    A,
}

#[derive(Default)]
struct Partial {
    at: Option<DateTime<Local>>,
    time: String,
    mode: String,
    q: String,
    a: String,
}

fn flush(date: NaiveDate, cur: &mut Option<Partial>, out: &mut Vec<Entry>) {
    let Some(p) = cur.take() else { return };
    let Some(at) = p.at.or_else(|| local_from(date, &p.time)) else { return };
    if p.q.is_empty() && p.a.is_empty() {
        return;
    }
    out.push(Entry { at, time: p.time, mode: p.mode, question: unescape(&p.q), answer: unescape(&p.a) });
}

/// Neutralise "<!--" so a Markdown viewer doesn't hide the rest of the day.
fn escape(s: &str) -> String {
    s.replace("<!--", "&lt;!--")
}

fn unescape(s: &str) -> String {
    s.replace("&lt;!--", "<!--")
}

/// Parse every entry in one day's file. Tolerates missing comments, missing
/// fields, extra prose and answers that a hand edit split over several lines.
pub(crate) fn parse(date: NaiveDate, text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut cur: Option<Partial> = None;
    let mut field = Field::None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(h) = line.strip_prefix("### ") {
            flush(date, &mut cur, &mut out);
            let (time, mode) = match h.split_once('·') {
                Some((t, m)) => (t.trim().to_string(), m.trim().to_string()),
                None => (h.trim().to_string(), String::new()),
            };
            cur = Some(Partial { time, mode, ..Partial::default() });
            field = Field::None;
            continue;
        }
        if line.starts_with('#') {
            // Any other heading ends the current entry.
            flush(date, &mut cur, &mut out);
            field = Field::None;
            continue;
        }
        let Some(c) = cur.as_mut() else { continue };
        if let Some(rest) = line.strip_prefix("<!-- at ").and_then(|r| r.strip_suffix("-->")) {
            if let Ok(t) = DateTime::parse_from_rfc3339(rest.trim()) {
                c.at = Some(t.with_timezone(&Local));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("**You:**") {
            c.q = collapse_ws(rest);
            field = Field::Q;
            continue;
        }
        if let Some(rest) = line.strip_prefix("**Kite:**") {
            c.a = collapse_ws(rest);
            field = Field::A;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let target = match field {
            Field::Q => &mut c.q,
            Field::A => &mut c.a,
            Field::None => continue,
        };
        if !target.is_empty() {
            target.push(' ');
        }
        target.push_str(&collapse_ws(line));
    }
    flush(date, &mut cur, &mut out);
    out
}

/// The file's date plus a "HH:MM" heading, as local time.
fn local_from(date: NaiveDate, hhmm: &str) -> Option<DateTime<Local>> {
    let t = NaiveTime::parse_from_str(hhmm.trim(), "%H:%M").ok()?;
    Local.from_local_datetime(&date.and_time(t)).earliest()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, mi: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, mi, 0).earliest().unwrap()
    }

    #[test]
    fn format_and_parse() {
        let t = at(2026, 11, 26, 14, 3);
        let mut s = header(t.date_naive());
        s.push_str(&format_entry(t, "push-to-talk", "what's\non screen?", "see <!-- this"));
        let e = parse(t.date_naive(), &s);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].at, t);
        assert_eq!(e[0].time, "14:03");
        assert_eq!(e[0].mode, "push-to-talk");
        assert_eq!(e[0].question, "what's on screen?");
        assert_eq!(e[0].answer, "see <!-- this");
        assert!(s.contains("see &lt;!-- this"));
    }

    #[test]
    fn hand_edited() {
        let date = NaiveDate::from_ymd_opt(2026, 11, 26).unwrap();
        let s = "# Day\nsome prose\n### 09:15 · voice\n**You:** hi\n**Kite:** hello\nsecond line\n\n### garbage\n**You:** lost\n### 10:00\n**Kite:** only answer\n";
        let e = parse(date, s);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].answer, "hello second line");
        assert_eq!(e[0].at, at(2026, 11, 26, 9, 15));
        assert_eq!(e[1].question, "");
        assert_eq!(e[1].mode, "");
    }

    #[test]
    fn file_names() {
        let d = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        assert_eq!(file_name(d), "2026-01-05.md");
        assert_eq!(date_of_file("2026-01-05.md"), Some(d));
        assert_eq!(date_of_file("2026-1-5.md"), None);
        assert_eq!(date_of_file("notes.md"), None);
        assert_eq!(date_of_file("2026-01-05.md.bak"), None);
    }
}
