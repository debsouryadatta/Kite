//! Small text helpers: char-safe truncation, whitespace cleanup, a tolerant XML tokenizer
//! (enough for xlsx parts) and an HTML-to-text stripper. No dependencies.

use std::borrow::Cow;

/// First `max` chars of `s`, and whether anything was cut.
pub(crate) fn take_chars(s: &str, max: usize) -> (&str, bool) {
    match s.char_indices().nth(max) {
        Some((i, _)) => (&s[..i], true),
        None => (s, false),
    }
}

/// At most `max` chars, ending in "…" when cut (the ellipsis counts toward `max`).
pub(crate) fn clip(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let (head, cut) = take_chars(s, max);
    if !cut {
        return head.to_string();
    }
    let (head, _) = take_chars(s, max - 1);
    format!("{}…", head.trim_end())
}

/// Last `max` chars, starting with "…" when cut.
pub(crate) fn clip_start(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let skip = n - (max - 1);
    let idx = s.char_indices().nth(skip).map(|(i, _)| i).unwrap_or(s.len());
    format!("…{}", s[idx..].trim_start())
}

/// Collapse runs of spaces/tabs, trim each line, drop U+FFFC/NUL, and allow at most one blank line.
pub(crate) fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(1 << 20));
    let mut blank_run = 0usize;
    for line in s.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
        let mut l = String::with_capacity(line.len());
        let mut space = false;
        for ch in line.chars() {
            if ch == '\u{FFFC}' || ch == '\0' || ch == '\u{200B}' {
                continue;
            }
            if ch.is_whitespace() {
                space = true;
            } else {
                if space && !l.is_empty() {
                    l.push(' ');
                }
                space = false;
                l.push(ch);
            }
        }
        if l.is_empty() {
            blank_run += 1;
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if blank_run > 0 {
                out.push('\n');
            }
        }
        blank_run = 0;
        out.push_str(&l);
    }
    out
}

/// Collapse all whitespace (including newlines) into single spaces.
pub(crate) fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Decode XML/HTML character references and the common named entities. Unknown entities stay.
pub(crate) fn decode_entities(s: &str) -> Cow<'_, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(';').filter(|e| *e <= 10);
        let decoded = end.and_then(|e| {
            let name = &after[..e];
            let ch = if let Some(num) = name.strip_prefix('#') {
                let v = match num.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => num.parse::<u32>().ok(),
                };
                v.and_then(char::from_u32)
            } else {
                match name {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    "ndash" => Some('–'),
                    "mdash" => Some('—'),
                    "hellip" => Some('…'),
                    "copy" => Some('©'),
                    "reg" => Some('®'),
                    "trade" => Some('™'),
                    "lsquo" => Some('‘'),
                    "rsquo" => Some('’'),
                    "ldquo" => Some('“'),
                    "rdquo" => Some('”'),
                    "bull" => Some('•'),
                    "middot" => Some('·'),
                    "euro" => Some('€'),
                    "pound" => Some('£'),
                    _ => None,
                }
            };
            ch.map(|c| (c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &after[e + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

// ---- XML tokenizer --------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub(crate) enum Xml<'a> {
    /// Local name (namespace prefix dropped), raw attribute text, self-closing.
    Start { name: &'a str, attrs: &'a str, empty: bool },
    End { name: &'a str },
    /// Raw (still-escaped) text, or CDATA content.
    Text(&'a str),
    Cdata(&'a str),
}

pub(crate) struct XmlIter<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> XmlIter<'a> {
    pub fn new(s: &'a str) -> Self {
        XmlIter { s, pos: 0 }
    }
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl<'a> Iterator for XmlIter<'a> {
    type Item = Xml<'a>;
    fn next(&mut self) -> Option<Xml<'a>> {
        loop {
            let rest = self.s.get(self.pos..)?;
            if rest.is_empty() {
                return None;
            }
            if !rest.starts_with('<') {
                let end = rest.find('<').unwrap_or(rest.len());
                self.pos += end;
                return Some(Xml::Text(&rest[..end]));
            }
            if let Some(body) = rest.strip_prefix("<![CDATA[") {
                let end = body.find("]]>").unwrap_or(body.len());
                self.pos += 9 + end + 3.min(body.len() - end);
                return Some(Xml::Cdata(&body[..end]));
            }
            if rest.starts_with("<!--") {
                let end = rest.find("-->").map(|e| e + 3).unwrap_or(rest.len());
                self.pos += end;
                continue;
            }
            if rest.starts_with("<?") || rest.starts_with("<!") {
                let end = rest.find('>').map(|e| e + 1).unwrap_or(rest.len());
                self.pos += end;
                continue;
            }
            // A tag: find the closing '>' outside quotes.
            let bytes = rest.as_bytes();
            let mut i = 1;
            let mut quote = 0u8;
            while i < bytes.len() {
                let b = bytes[i];
                if quote != 0 {
                    if b == quote {
                        quote = 0;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = b;
                } else if b == b'>' {
                    break;
                }
                i += 1;
            }
            let inner = &rest[1..i.min(rest.len())];
            self.pos += (i + 1).min(rest.len());
            if let Some(name) = inner.strip_prefix('/') {
                return Some(Xml::End { name: local(name.trim()) });
            }
            let (inner, empty) = match inner.strip_suffix('/') {
                Some(x) => (x, true),
                None => (inner, false),
            };
            let split = inner.find(|c: char| c.is_whitespace()).unwrap_or(inner.len());
            return Some(Xml::Start { name: local(&inner[..split]), attrs: &inner[split..], empty });
        }
    }
}

/// Value of attribute `key` (exact name, e.g. "r" or "r:id") from raw attribute text, decoded.
pub(crate) fn xml_attr<'a>(attrs: &'a str, key: &str) -> Option<Cow<'a, str>> {
    let mut rest = attrs;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return None;
        }
        let eq = rest.find('=')?;
        let name = rest[..eq].trim();
        let after = rest[eq + 1..].trim_start();
        let q = after.chars().next()?;
        if q != '"' && q != '\'' {
            return None;
        }
        let body = &after[1..];
        let end = body.find(q)?;
        if name == key {
            return Some(decode_entities(&body[..end]));
        }
        rest = &body[end + 1..];
    }
}

// ---- HTML → text ----------------------------------------------------------------------------

const BLOCK_TAGS: &[&str] = &[
    "p", "div", "br", "li", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6", "tr", "table", "section", "article",
    "header", "footer", "nav", "aside", "main", "pre", "blockquote", "hr", "dt", "dd", "dl", "figure", "figcaption",
    "form", "title",
];

/// Visible text of an HTML document: drops script/style/head metadata, keeps block breaks.
pub(crate) fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let lower = html.to_ascii_lowercase(); // same byte offsets (ASCII-only lowering)
    let b = html.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            let end = html[i..].find('<').map(|e| i + e).unwrap_or(b.len());
            // Source newlines in HTML are just spaces.
            out.extend(decode_entities(&html[i..end]).chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }));
            i = end;
            continue;
        }
        if lower[i..].starts_with("<!--") {
            i = lower[i..].find("-->").map(|e| i + e + 3).unwrap_or(b.len());
            continue;
        }
        let next = b.get(i + 1).copied().unwrap_or(b' ');
        if !(next.is_ascii_alphabetic() || next == b'/' || next == b'!' || next == b'?') {
            out.push('<');
            i += 1;
            continue;
        }
        let (tag_end, end) = match html[i..].find('>') {
            Some(e) => (i + e, i + e + 1),
            None => (b.len(), b.len()),
        };
        let tag = &lower[i + 1..tag_end];
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        i = end;
        if !closing && matches!(name.as_str(), "script" | "style" | "noscript" | "template" | "svg") {
            let close = format!("</{name}");
            i = lower[i..].find(&close).map(|e| i + e).unwrap_or(b.len());
            continue;
        }
        if BLOCK_TAGS.contains(&name.as_str()) {
            if !out.ends_with('\n') {
                out.push('\n');
            }
        } else if matches!(name.as_str(), "td" | "th") && !closing {
            out.push('\t');
        }
    }
    tidy(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_counts_chars_not_bytes() {
        assert_eq!(clip("héllo wörld", 5), "héll…");
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip("abcd", 0), "");
        assert_eq!(clip_start("abcdef", 4), "…def");
        assert_eq!(take_chars("日本語テキスト", 3), ("日本語", true));
    }

    #[test]
    fn tidy_collapses() {
        assert_eq!(tidy("  a   b \n\n\n\n c\u{FFFC} \r\n"), "a b\n\nc");
    }

    #[test]
    fn entities() {
        assert_eq!(decode_entities("a &amp; b &lt;c&gt; &#65;&#x42; &bogus; &"), "a & b <c> AB &bogus; &");
    }

    #[test]
    fn xml_tokens() {
        let x = r#"<?xml version="1.0"?><a:si x="1" y='t&amp;'><t>hi &amp; bye</t><b/><![CDATA[<raw>]]></a:si>"#;
        let ev: Vec<_> = XmlIter::new(x).collect();
        assert_eq!(ev[0], Xml::Start { name: "si", attrs: r#" x="1" y='t&amp;'"#, empty: false });
        assert_eq!(xml_attr(r#" x="1" y='t&amp;'"#, "y").as_deref(), Some("t&"));
        assert_eq!(ev[2], Xml::Text("hi &amp; bye"));
        assert_eq!(ev[4], Xml::Start { name: "b", attrs: "", empty: true });
        assert_eq!(ev[5], Xml::Cdata("<raw>"));
        assert_eq!(ev[6], Xml::End { name: "si" });
    }

    #[test]
    fn html_strip() {
        let h = "<html><head><title>T</title><style>p{}</style><script>var a='<p>';</script></head>\
                 <body><h1>Hello&nbsp;there</h1><p>One <b>two</b></p><!-- c --><table><tr><td>a</td><td>b</td></tr></table> 3 < 4</body></html>";
        assert_eq!(html_to_text(h), "T\nHello there\nOne two\na b\n3 < 4");
    }
}
