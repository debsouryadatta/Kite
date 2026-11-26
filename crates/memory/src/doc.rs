//! A tolerant line model of a memory Markdown file.
//!
//! Every line is kept byte-for-byte; only fact (bullet) lines are ever removed,
//! and new facts are appended. Headings, prose, code blocks and HTML comments
//! are never rewritten.

use chrono::NaiveDate;
use std::collections::BTreeSet;

/// One fact line found in a document.
#[derive(Debug, Clone)]
pub(crate) struct DocFact {
    pub text: String,
    pub date: Option<NaiveDate>,
    /// Index into `Doc::lines`.
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Doc {
    lines: Vec<String>,
    trailing_newline: bool,
    crlf: bool,
}

impl Doc {
    pub(crate) fn parse(s: &str) -> Doc {
        if s.is_empty() {
            return Doc::default();
        }
        let mut lines: Vec<String> = s.split('\n').map(str::to_string).collect();
        let trailing_newline = s.ends_with('\n');
        if trailing_newline {
            lines.pop();
        }
        let crlf = lines.iter().any(|l| l.ends_with('\r'));
        Doc { lines, trailing_newline, crlf }
    }

    pub(crate) fn render(&self) -> String {
        let mut out = self.lines.join("\n");
        if self.trailing_newline && !self.lines.is_empty() {
            out.push('\n');
        }
        out
    }

    /// True when the document has no non-blank lines.
    pub(crate) fn is_blank(&self) -> bool {
        self.lines.iter().all(|l| l.trim().is_empty())
    }

    pub(crate) fn line(&self, i: usize) -> Option<&str> {
        self.lines.get(i).map(|s| s.as_str())
    }

    /// All fact lines, skipping fenced code blocks and HTML comments.
    pub(crate) fn facts(&self) -> Vec<DocFact> {
        let mut out = Vec::new();
        let mut fence: Option<&str> = None;
        let mut in_comment = false;
        for (i, raw) in self.lines.iter().enumerate() {
            let t = raw.trim();
            if let Some(f) = fence {
                if t.starts_with(f) {
                    fence = None;
                }
                continue;
            }
            if in_comment {
                if t.contains("-->") {
                    in_comment = false;
                }
                continue;
            }
            if t.starts_with("```") {
                fence = Some("```");
                continue;
            }
            if t.starts_with("~~~") {
                fence = Some("~~~");
                continue;
            }
            if let Some(after) = t.strip_prefix("<!--") {
                if !after.contains("-->") {
                    in_comment = true;
                }
                continue;
            }
            if let Some((text, date)) = parse_fact_line(raw) {
                out.push(DocFact { text, date, line: i });
            }
        }
        out
    }

    /// Remove the given line indices (only call with fact lines).
    pub(crate) fn remove_lines(&mut self, idx: &BTreeSet<usize>) {
        if idx.is_empty() {
            return;
        }
        let mut i = 0usize;
        self.lines.retain(|_| {
            let keep = !idx.contains(&i);
            i += 1;
            keep
        });
    }

    /// Append a line after the last non-blank line. Trailing blank lines are
    /// dropped so the file doesn't grow gaps, except one blank line is kept
    /// between a heading/prose paragraph and the first bullet below it.
    pub(crate) fn append_line(&mut self, line: &str) {
        let mut popped = false;
        while self.lines.last().is_some_and(|l| l.trim().is_empty()) {
            self.lines.pop();
            popped = true;
        }
        if popped && self.lines.last().is_some_and(|l| parse_fact_line(l).is_none()) {
            self.lines.push(if self.crlf { "\r".to_string() } else { String::new() });
        }
        let mut l = line.to_string();
        if self.crlf {
            l.push('\r');
        }
        self.lines.push(l);
        self.trailing_newline = true;
    }

    /// Replace the whole document with `text` (used to seed a header).
    pub(crate) fn seed(&mut self, text: &str) {
        *self = Doc::parse(text);
    }
}

/// Split a trailing "· YYYY-MM-DD" (also "| date", "• date", "(date)") off a fact.
pub(crate) fn split_date_suffix(s: &str) -> (&str, Option<NaiveDate>) {
    let t = s.trim_end();
    // "(2026-11-26)"
    if let Some(inner) = t.strip_suffix(')')
        && let Some(open) = inner.rfind('(')
            && let Some(d) = parse_date(&inner[open + 1..]) {
                return (inner[..open].trim_end(), Some(d));
            }
    for sep in ['·', '|', '•'] {
        if let Some(pos) = t.rfind(sep)
            && let Some(d) = parse_date(&t[pos + sep.len_utf8()..]) {
                return (t[..pos].trim_end(), Some(d));
            }
    }
    (t, None)
}

/// Parse exactly "YYYY-MM-DD" (surrounding whitespace allowed).
pub(crate) fn parse_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

fn is_rule(t: &str) -> bool {
    let chars: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
    chars.len() >= 3
        && (chars.iter().all(|&c| c == '-')
            || chars.iter().all(|&c| c == '*')
            || chars.iter().all(|&c| c == '_'))
}

/// If `raw` is a bullet (or numbered) line, return its text and optional date.
pub(crate) fn parse_fact_line(raw: &str) -> Option<(String, Option<NaiveDate>)> {
    let t = raw.trim();
    if t.is_empty() || is_rule(t) {
        return None;
    }
    let mut rest = None;
    for b in ["- ", "* ", "+ ", "• "] {
        if let Some(r) = t.strip_prefix(b) {
            rest = Some(r);
            break;
        }
    }
    if rest.is_none() {
        // "1. text" / "1) text"
        let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if (1..=4).contains(&digits) {
            let after = &t[digits..];
            if let Some(r) = after.strip_prefix(". ").or_else(|| after.strip_prefix(") ")) {
                rest = Some(r);
            }
        }
    }
    let rest = rest?.trim();
    let (text, date) = split_date_suffix(rest);
    let text = crate::text::collapse_ws(text);
    if text.is_empty() {
        return None;
    }
    Some((text, date))
}

/// The canonical fact line: `- text  ·  YYYY-MM-DD` (or `- text` without a date).
pub(crate) fn format_fact(text: &str, date: Option<NaiveDate>) -> String {
    match date {
        Some(d) => format!("- {text}  ·  {}", d.format("%Y-%m-%d")),
        None => format!("- {text}"),
    }
}

/// Each fact's own date, or the date of the nearest dated fact above it
/// (`NaiveDate::MIN` if none), so file position still counts for undated lines.
pub(crate) fn effective_dates(facts: &[DocFact]) -> Vec<NaiveDate> {
    let mut last = NaiveDate::MIN;
    facts
        .iter()
        .map(|f| {
            if let Some(d) = f.date {
                last = d;
            }
            f.date.unwrap_or(last)
        })
        .collect()
}

/// Fact indices (into `facts`) ordered oldest → newest by effective date, then
/// by position in the file.
pub(crate) fn order_oldest_first(facts: &[DocFact]) -> Vec<usize> {
    let eff = effective_dates(facts);
    let mut idx: Vec<usize> = (0..facts.len()).collect();
    idx.sort_by_key(|&i| (eff[i], facts[i].line));
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        parse_date(s).unwrap()
    }

    #[test]
    fn fact_lines() {
        assert_eq!(
            parse_fact_line("- I like tea  ·  2026-11-26"),
            Some(("I like tea".into(), Some(d("2026-11-26"))))
        );
        assert_eq!(parse_fact_line("* starred"), Some(("starred".into(), None)));
        assert_eq!(parse_fact_line("   + nested  "), Some(("nested".into(), None)));
        assert_eq!(parse_fact_line("3. third (2026-01-02)"), Some(("third".into(), Some(d("2026-01-02")))));
        assert_eq!(parse_fact_line("- meeting on 2026-12-01"), Some(("meeting on 2026-12-01".into(), None)));
        assert_eq!(parse_fact_line("- x | 2026-02-03"), Some(("x".into(), Some(d("2026-02-03")))));
        assert_eq!(parse_fact_line("- bad date · 2026-13-40"), Some(("bad date · 2026-13-40".into(), None)));
        assert_eq!(parse_fact_line("-"), None);
        assert_eq!(parse_fact_line("- "), None);
        assert_eq!(parse_fact_line("---"), None);
        assert_eq!(parse_fact_line("- - -"), None);
        assert_eq!(parse_fact_line("# Heading"), None);
        assert_eq!(parse_fact_line("Just prose."), None);
        assert_eq!(parse_fact_line("-5 degrees"), None);
        assert_eq!(parse_fact_line("2026 was a year"), None);
        assert_eq!(parse_fact_line("- · 2026-11-26"), None);
    }

    #[test]
    fn round_trip_keeps_everything() {
        let src = "# About you\r\nprose\r\n\r\n- a  ·  2026-11-26\r\n* b\r\n";
        let doc = Doc::parse(src);
        assert_eq!(doc.render(), src);
        let src2 = "no newline at end\n- x";
        assert_eq!(Doc::parse(src2).render(), src2);
        assert_eq!(Doc::parse("").render(), "");
    }

    #[test]
    fn skips_code_and_comments() {
        let src = "- real\n```\n- in code\n```\n<!--\n- hidden\n-->\n<!-- one line -->\n- also real\n";
        let facts = Doc::parse(src).facts();
        let texts: Vec<_> = facts.iter().map(|f| f.text.as_str()).collect();
        assert_eq!(texts, vec!["real", "also real"]);
    }

    #[test]
    fn append_and_remove() {
        let mut doc = Doc::parse("# H\n\nprose\n- a\n- b\n\n\n");
        doc.append_line("- c");
        assert_eq!(doc.render(), "# H\n\nprose\n- a\n- b\n- c\n");
        let facts = doc.facts();
        let rm: BTreeSet<usize> = facts.iter().filter(|f| f.text == "b").map(|f| f.line).collect();
        doc.remove_lines(&rm);
        assert_eq!(doc.render(), "# H\n\nprose\n- a\n- c\n");

        // A blank line stays between prose and the first bullet.
        let mut doc = Doc::parse("# H\n\nprose\n\n");
        doc.append_line("- a");
        doc.append_line("- b");
        assert_eq!(doc.render(), "# H\n\nprose\n\n- a\n- b\n");
        let mut doc = Doc::parse("prose\n");
        doc.append_line("- a");
        assert_eq!(doc.render(), "prose\n- a\n");

        let mut crlf = Doc::parse("# H\r\n- a\r\n");
        crlf.append_line("- b");
        assert_eq!(crlf.render(), "# H\r\n- a\r\n- b\r\n");
    }

    #[test]
    fn ordering_inherits_dates() {
        let doc = Doc::parse("- undated top\n- new · 2026-11-20\n- after new\n- old · 2026-01-01\n");
        let facts = doc.facts();
        let order: Vec<_> = order_oldest_first(&facts).into_iter().map(|i| facts[i].text.clone()).collect();
        assert_eq!(order, vec!["undated top", "old", "new", "after new"]);
    }
}
