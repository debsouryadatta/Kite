//! Text helpers: normalising facts, tokenising, and word-based matching.

use std::collections::BTreeSet;

/// Words ignored when matching a query against facts ("forget my address"
/// should match "Home address is …").
const STOPWORDS: &[&str] = &[
    "a", "about", "all", "am", "an", "and", "any", "anything", "are", "as", "at", "be", "been",
    "by", "can", "could", "did", "do", "does", "for", "forget", "from", "had", "has", "have",
    "he", "her", "him", "his", "i", "im", "in", "is", "it", "its", "kite", "know", "me", "mine",
    "my", "myself", "of", "on", "or", "our", "please", "remember", "she", "so", "that", "the",
    "their", "them", "then", "there", "these", "they", "this", "those", "to", "us", "was", "we",
    "were", "what", "when", "where", "which", "who", "will", "with", "would", "you", "your",
];

/// Collapse every run of whitespace (including newlines) to one space and trim.
pub(crate) fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncate to at most `max` chars, preferring a word boundary, ending in "…".
pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let keep: String = s.chars().take(max - 1).collect();
    // Back off to the last space if it is reasonably close to the end.
    let cut = match keep.rfind(' ') {
        Some(i) if keep[i..].chars().count() <= 40 && i > 0 => &keep[..i],
        _ => keep.as_str(),
    };
    let mut out = cut.trim_end().to_string();
    out.push('…');
    out
}

fn is_trailing_punct(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | ',' | ';' | ':' | '。' | '！' | '？' | '，' | '；' | '：')
}

/// Collapse a trailing run of punctuation: "tea!!!" → "tea!", "tea.." → "tea.",
/// "tea?!" → "tea?", "tea,;" → "tea". When `drop_all`, remove it entirely.
pub(crate) fn tidy_trailing_punct(s: &str, drop_all: bool) -> String {
    let body = s.trim_end_matches(is_trailing_punct);
    let tail = &s[body.len()..];
    if tail.is_empty() {
        return s.to_string();
    }
    let mut out = body.trim_end().to_string();
    if drop_all || out.is_empty() {
        return if out.is_empty() { String::new() } else { out };
    }
    let keep = if tail.contains(['?', '？']) {
        Some('?')
    } else if tail.contains(['!', '！']) {
        Some('!')
    } else if tail.contains(['.', '。']) {
        Some('.')
    } else {
        None
    };
    if let Some(c) = keep {
        out.push(c);
    }
    out
}

/// Strip a leading Markdown bullet ("- ", "* ", "+ ", "• ") if present.
pub(crate) fn strip_bullet(s: &str) -> &str {
    let t = s.trim_start();
    for b in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = t.strip_prefix(b) {
            return rest.trim_start();
        }
    }
    t
}

/// Strip one pair of wrapping quotes: `"tea"`, `“tea”`, `'tea'`.
fn strip_wrapping_quotes(s: &str) -> &str {
    for (open, close) in [('"', '"'), ('“', '”'), ('‘', '’'), ('\'', '\''), ('`', '`')] {
        if let Some(inner) = s.strip_prefix(open).and_then(|r| r.strip_suffix(close))
            && !inner.contains(open) && !inner.contains(close) {
                return inner.trim();
            }
    }
    s
}

/// Normalise text handed to `remember`: one line, no bullet, no wrapping quotes,
/// no date suffix, tidy trailing punctuation, capped at `max_chars`.
pub(crate) fn normalise_fact(input: &str, max_chars: usize, word_like: bool) -> String {
    let one = collapse_ws(input);
    let one = strip_bullet(&one);
    let (body, _) = crate::doc::split_date_suffix(one);
    let body = strip_wrapping_quotes(body.trim());
    let body = tidy_trailing_punct(body.trim(), word_like);
    truncate_chars(body.trim(), max_chars)
}

/// Lowercased word tokens (Unicode letters/digits); apostrophes inside words are
/// dropped so "don't" and "dont" match.
pub(crate) fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            cur.extend(c.to_lowercase());
        } else if (c == '\'' || c == '’') && !cur.is_empty() {
            // join "don't" → "dont"
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Light plural folding used for near-duplicate detection.
fn fold(w: &str) -> &str {
    if w.chars().count() > 3 && w.ends_with('s') && !w.ends_with("ss") {
        &w[..w.len() - 1]
    } else {
        w
    }
}

/// Two words match if equal or one is the other plus "s"/"es".
pub(crate) fn word_match(q: &str, w: &str) -> bool {
    if q == w {
        return true;
    }
    let (short, long) = if q.len() < w.len() { (q, w) } else { (w, q) };
    match long.strip_prefix(short) {
        Some(rest) => short.chars().count() >= 3 && (rest == "s" || rest == "es"),
        None => false,
    }
}

/// Query words that carry meaning (stopwords removed, deduped). If every word is
/// a stopword, all words are used so the query still means something.
pub(crate) fn content_words(query: &str) -> Vec<String> {
    let all = tokens(query);
    let mut seen = BTreeSet::new();
    let mut picked: Vec<String> = all
        .iter()
        .filter(|w| !STOPWORDS.contains(&w.as_str()))
        .filter(|w| seen.insert((*w).clone()))
        .cloned()
        .collect();
    if picked.is_empty() {
        let mut seen = BTreeSet::new();
        picked = all.into_iter().filter(|w| seen.insert(w.clone())).collect();
    }
    picked
}

/// Key used for exact (case-insensitive) duplicate detection.
pub(crate) fn dedupe_key(s: &str) -> String {
    let lower = collapse_ws(s).to_lowercase();
    tidy_trailing_punct(&lower, true)
}

/// The folded word set, for "same words" near-duplicate detection.
pub(crate) fn word_set(s: &str) -> BTreeSet<String> {
    tokens(s).iter().map(|w| fold(w).to_string()).collect()
}

/// Tokens containing a digit, in order ("room 3 at 5pm" → ["3", "5pm"]).
fn numbers(s: &str) -> Vec<String> {
    tokens(s).into_iter().filter(|w| w.chars().any(|c| c.is_ascii_digit())).collect()
}

/// True when `a` and `b` are duplicates: same text ignoring case/spacing/trailing
/// punctuation, or exactly the same set of words in any order (numbers must
/// still appear in the same order, so "room 3 at 5" ≠ "room 5 at 3").
pub(crate) fn is_duplicate(a: &str, b: &str) -> bool {
    if dedupe_key(a) == dedupe_key(b) {
        return true;
    }
    let sa = word_set(a);
    !sa.is_empty() && sa == word_set(b) && numbers(a) == numbers(b)
}

/// A parsed query: quoted exact phrases plus loose words.
#[derive(Debug, Default)]
pub(crate) struct Query {
    pub phrases: Vec<String>,
    pub words: Vec<String>,
}

pub(crate) fn is_stopword(w: &str) -> bool {
    STOPWORDS.contains(&w)
}

impl Query {
    pub(crate) fn parse(q: &str) -> Query {
        let mut phrases = Vec::new();
        let mut rest = String::new();
        let mut chars = q.chars().peekable();
        while let Some(c) = chars.next() {
            let close = match c {
                '"' => Some('"'),
                '“' => Some('”'),
                '‘' => Some('’'),
                _ => None,
            };
            if let Some(close) = close {
                let mut phrase = String::new();
                let mut closed = false;
                for d in chars.by_ref() {
                    if d == close || (close == '”' && d == '"') {
                        closed = true;
                        break;
                    }
                    phrase.push(d);
                }
                let p = collapse_ws(&phrase).to_lowercase();
                if closed && !p.is_empty() {
                    phrases.push(p);
                } else {
                    rest.push(' ');
                    rest.push_str(&phrase);
                }
                rest.push(' ');
            } else {
                rest.push(c);
            }
        }
        // A query wrapped entirely in single quotes is a phrase too.
        let trimmed = rest.trim();
        if phrases.is_empty()
            && let Some(inner) = trimmed.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
                let p = collapse_ws(inner).to_lowercase();
                if !p.is_empty() {
                    return Query { phrases: vec![p], words: Vec::new() };
                }
            }
        let words = if phrases.is_empty() {
            content_words(trimmed)
        } else {
            // With a phrase, extra words must be meaningful; no stopword fallback.
            tokens(trimmed)
                .into_iter()
                .filter(|w| !STOPWORDS.contains(&w.as_str()))
                .collect()
        };
        Query { phrases, words }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.phrases.is_empty() && self.words.is_empty()
    }

    /// Does the query name anything (a word or a phrase word that isn't a stopword)? "forget
    /// about me" / "forget it" don't, so they never delete anything.
    pub(crate) fn has_content(&self) -> bool {
        // Words that say *how much* to forget, never *what*.
        const VAGUE: &[&str] = &[
            "everything", "anything", "something", "nothing", "all", "thing", "things", "stuff", "it", "delete", "remove", "erase",
            "said", "say", "told", "tell", "know", "knows", "memory", "memories", "notes", "note", "facts", "fact", "saved", "stored",
            "user", "users", "ever", "every", "each", "just", "now", "again",
        ];
        let named = |w: &String| !is_stopword(w) && !VAGUE.contains(&w.as_str());
        self.words.iter().any(named) || self.phrases.iter().any(|p| tokens(p).iter().any(named))
    }

    /// True for queries like "what do you know about me": words only, all stopwords.
    pub(crate) fn is_generic(&self) -> bool {
        self.phrases.is_empty() && self.words.iter().all(|w| is_stopword(w))
    }

    /// Strict match (used by `forget`): every phrase and every word present.
    pub(crate) fn matches_all(&self, text: &str) -> bool {
        if self.is_empty() {
            return false;
        }
        let hay = collapse_ws(text).to_lowercase();
        if !self.phrases.iter().all(|p| hay.contains(p.as_str())) {
            return false;
        }
        let toks = tokens(text);
        self.words.iter().all(|q| toks.iter().any(|w| word_match(q, w)))
    }

    /// Loose overlap score in 0..=1 (used by `recall` and history search).
    /// A phrase counts as two words.
    pub(crate) fn overlap(&self, text: &str) -> f64 {
        let total = self.phrases.len() * 2 + self.words.len();
        if total == 0 {
            return 0.0;
        }
        let hay = collapse_ws(text).to_lowercase();
        let toks = tokens(text);
        let hits = self.phrases.iter().filter(|p| hay.contains(p.as_str())).count() * 2
            + self
                .words
                .iter()
                .filter(|q| toks.iter().any(|w| word_match(q, w)))
                .count();
        hits as f64 / total as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation() {
        assert_eq!(tidy_trailing_punct("tea!!!", false), "tea!");
        assert_eq!(tidy_trailing_punct("tea..", false), "tea.");
        assert_eq!(tidy_trailing_punct("tea?!", false), "tea?");
        assert_eq!(tidy_trailing_punct("tea,;", false), "tea");
        assert_eq!(tidy_trailing_punct("tea", false), "tea");
        assert_eq!(tidy_trailing_punct("...", false), "");
        assert_eq!(tidy_trailing_punct("Kite.", true), "Kite");
    }

    #[test]
    fn normalise() {
        assert_eq!(normalise_fact("  I  like\n tea!!  ", 500, false), "I like tea!");
        assert_eq!(normalise_fact("- \"I like tea\"", 500, false), "I like tea");
        assert_eq!(normalise_fact("I like tea  ·  2026-11-26", 500, false), "I like tea");
        let long = "word ".repeat(300);
        let n = normalise_fact(&long, 500, false);
        assert!(n.chars().count() <= 500);
        assert!(n.ends_with('…'));
    }

    #[test]
    fn truncate_unicode() {
        let s = "日本語のテキスト".repeat(100);
        let t = truncate_chars(&s, 10);
        assert_eq!(t.chars().count(), 10);
        assert_eq!(truncate_chars("abc", 0), "");
    }

    #[test]
    fn tokenise() {
        assert_eq!(tokens("Don't stop, Café-au-lait!"), vec!["dont", "stop", "café", "au", "lait"]);
        assert_eq!(tokens("ÉCOLE"), vec!["école"]);
    }

    #[test]
    fn duplicates() {
        assert!(is_duplicate("I like tea", "i LIKE   tea."));
        assert!(is_duplicate("tea I like", "I like tea"));
        assert!(is_duplicate("I like cats", "I like cat"));
        assert!(!is_duplicate("I like tea", "I like green tea"));
        assert!(!is_duplicate("", "x"));
        assert!(!is_duplicate("room 3 at 5", "room 5 at 3"));
        assert!(is_duplicate("daily tea at 5", "tea at 5 daily"));
    }

    #[test]
    fn query_parse() {
        let q = Query::parse("forget my address");
        assert_eq!(q.words, vec!["address"]);
        assert!(q.matches_all("Home address is 1 Main St"));
        assert!(q.matches_all("Two addresses"));
        assert!(!q.matches_all("I like tea"));

        let q = Query::parse("forget \"green tea\"");
        assert_eq!(q.phrases, vec!["green tea"]);
        assert!(q.words.is_empty());
        assert!(q.matches_all("I like Green  Tea"));
        assert!(!q.matches_all("tea that is green"));

        let q = Query::parse("'the end'");
        assert_eq!(q.phrases, vec!["the end"]);

        let q = Query::parse("my the");
        assert_eq!(q.words, vec!["my", "the"]);

        assert!(Query::parse("what do you know about me").is_generic());
        assert!(!Query::parse("my dentist").is_generic());
        assert!(!Query::parse("\"the\"").is_generic());
        assert!(Query::parse("   ").is_empty());
        assert!(!Query::parse("").matches_all("anything"));
        // Unclosed quote: treated as words.
        let q = Query::parse("\"green tea");
        assert!(q.phrases.is_empty());
        assert_eq!(q.words, vec!["green", "tea"]);
    }

    #[test]
    fn word_matching() {
        assert!(word_match("cat", "cats"));
        assert!(word_match("box", "boxes"));
        assert!(!word_match("tea", "team"));
        assert!(!word_match("a", "as"));
    }
}
