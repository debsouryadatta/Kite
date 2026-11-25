//! Text cleanup for Supertonic (it reads raw characters, no phonemizer).

use unicode_normalization::UnicodeNormalization;

pub const LANGS: &[&str] = &[
    "en", "ko", "ja", "ar", "bg", "cs", "da", "de", "el", "es", "et", "fi", "fr", "hi", "hr", "hu", "id", "it", "lt", "lv", "nl", "pl", "pt", "ro",
    "ru", "sk", "sl", "sv", "tr", "uk", "vi", "na",
];

/// Guess a language code from the script (falls back to `fallback`, then "en").
pub fn detect_lang(s: &str, fallback: &str) -> String {
    let mut counts = [0usize; 6]; // hangul, kana, arabic, cyrillic, greek, devanagari
    for c in s.chars() {
        match c as u32 {
            0xAC00..=0xD7AF | 0x1100..=0x11FF => counts[0] += 1,
            0x3040..=0x30FF => counts[1] += 1,
            0x0600..=0x06FF => counts[2] += 1,
            0x0400..=0x04FF => counts[3] += 1,
            0x0370..=0x03FF => counts[4] += 1,
            0x0900..=0x097F => counts[5] += 1,
            _ => {}
        }
    }
    let (i, n) = counts.iter().enumerate().max_by_key(|(_, n)| **n).unwrap();
    if *n >= 2 {
        let by_script = ["ko", "ja", "ar", "ru", "el", "hi"][i];
        // Cyrillic: keep a Cyrillic fallback (uk/bg) if that's what the user picked.
        if i == 3 && matches!(fallback, "uk" | "bg") {
            return fallback.into();
        }
        return by_script.into();
    }
    if LANGS.contains(&fallback) && !matches!(fallback, "ko" | "ja" | "ar" | "ru" | "el" | "hi" | "uk" | "bg") {
        fallback.into()
    } else {
        "en".into()
    }
}

/// Normalize a line and wrap it in language tags, e.g. `<en>Hello there.</en>`.
pub fn prepare(s: &str, lang: &str) -> String {
    let mut t: String = s.nfkd().collect();
    t = t
        .chars()
        .filter(|c| !is_emoji(*c))
        .map(|c| match c {
            '–' | '‑' | '—' => '-',
            '“' | '”' => '"',
            '‘' | '’' | '´' | '`' => '\'',
            '_' | '[' | ']' | '|' | '/' | '#' | '→' | '←' | '*' | '~' | '^' => ' ',
            c => c,
        })
        .filter(|c| !matches!(c, '♥' | '☆' | '♡' | '©' | '\\'))
        .collect();
    t = t.replace('@', " at ").replace("e.g.,", "for example,").replace("i.e.,", "that is,").replace('&', " and ").replace('%', " percent");
    for p in [",", ".", "!", "?", ";", ":", "'"] {
        t = t.replace(&format!(" {p}"), p);
    }
    while t.contains("\"\"") {
        t = t.replace("\"\"", "\"");
    }
    t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return t;
    }
    if !t.ends_with(['.', '!', '?', ';', ':', ',', '\'', '"', ')', '…', '。']) {
        t.push('.');
    }
    let lang = if LANGS.contains(&lang) { lang } else { "en" };
    format!("<{lang}>{t}</{lang}>")
}

fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0x1F1E6..=0x1F1FF | 0xFE0F)
}

/// Split long text at sentence ends, then commas, then spaces, each piece ≤ `max` chars.
pub fn chunks(s: &str, max: usize) -> Vec<String> {
    let s = s.trim();
    if s.chars().count() <= max {
        return vec![s.to_owned()];
    }
    let mut sentences = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?' | '。') {
            sentences.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        sentences.push(cur);
    }
    let mut out: Vec<String> = Vec::new();
    let mut acc = String::new();
    for sent in sentences {
        let sent = sent.trim();
        for piece in split_long(sent, max) {
            if !acc.is_empty() && acc.chars().count() + piece.chars().count() + 1 > max {
                out.push(std::mem::take(&mut acc));
            }
            if !acc.is_empty() {
                acc.push(' ');
            }
            acc.push_str(&piece);
        }
    }
    if !acc.is_empty() {
        out.push(acc);
    }
    out
}

fn split_long(s: &str, max: usize) -> Vec<String> {
    if s.chars().count() <= max {
        return vec![s.to_owned()];
    }
    let mut out = Vec::new();
    let mut acc = String::new();
    for w in s.split_whitespace() {
        if !acc.is_empty() && acc.chars().count() + w.chars().count() + 1 > max {
            out.push(std::mem::take(&mut acc));
        }
        if !acc.is_empty() {
            acc.push(' ');
        }
        acc.push_str(w);
    }
    if !acc.is_empty() {
        out.push(acc);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares() {
        assert_eq!(prepare("Hello — world", "en"), "<en>Hello - world.</en>");
        assert_eq!(prepare("Is it 50% off ?", "en"), "<en>Is it 50 percent off?</en>");
        assert_eq!(prepare("  ", "en"), "");
    }

    #[test]
    fn detects() {
        assert_eq!(detect_lang("안녕하세요 반가워요", "en"), "ko");
        assert_eq!(detect_lang("Привет, как дела", "en"), "ru");
        assert_eq!(detect_lang("Hola amigo", "es"), "es");
        assert_eq!(detect_lang("Hello", "zz"), "en");
    }

    #[test]
    fn chunks_long() {
        let long = "One two three. ".repeat(40);
        let c = chunks(&long, 100);
        assert!(c.len() > 4 && c.iter().all(|x| x.chars().count() <= 100));
    }
}
