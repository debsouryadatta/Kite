//! Reading the agent's final message: `ANSWER:` / `ARTIFACTS:` / `NEXT_ACTIONS:` blocks.

use std::path::{Path, PathBuf};

use crate::types::JobResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    Body,
    Answer,
    Artifacts,
    Next,
}

/// The raw blocks, before paths are checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blocks {
    pub answer: Option<String>,
    pub artifacts: Vec<String>,
    pub next_actions: Vec<String>,
    /// Text outside the blocks.
    pub body: String,
}

/// A block header (`ANSWER: …`, `**ARTIFACTS:**`, `## NEXT_ACTIONS`, …). Upper-case only, so
/// ordinary prose ("Answer: …") is not mistaken for a block.
fn header(line: &str) -> Option<(Block, String)> {
    let t = line.trim().trim_start_matches(['#', '*', '>', '_', ' ', '`']);
    let (block, rest) = if let Some(r) = t.strip_prefix("ANSWER") {
        (Block::Answer, r)
    } else if let Some(r) = t.strip_prefix("ARTIFACTS") {
        (Block::Artifacts, r)
    } else {
        let r = t.strip_prefix("NEXT_ACTIONS").or_else(|| t.strip_prefix("NEXT ACTIONS")).or_else(|| t.strip_prefix("NEXT-ACTIONS"))?;
        (Block::Next, r)
    };
    // The header word must end here: "ANSWERS are…" is not a header.
    let rest = rest.trim_start_matches(['*', '_', '`']);
    if !(rest.is_empty() || rest.starts_with(':') || rest.starts_with(' ')) {
        return None;
    }
    let rest = rest.trim_start_matches([':', ' ', '*', '_', '`']).trim_end_matches(['*', '_', '`']).trim();
    Some((block, rest.to_owned()))
}

/// Strip a list bullet (`- `, `* `, `• `, `1. `, `1) `).
fn unbullet(line: &str) -> &str {
    let t = line.trim();
    for b in ["- ", "* ", "• ", "– "] {
        if let Some(r) = t.strip_prefix(b) {
            return r.trim();
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let r = &t[digits..];
        if let Some(r) = r.strip_prefix(". ").or_else(|| r.strip_prefix(") ")) {
            return r.trim();
        }
    }
    t
}

fn is_none_item(s: &str) -> bool {
    let l = s.trim().trim_matches(['(', ')', '.', '_', '*']).to_ascii_lowercase();
    l.is_empty()
        || ["none", "n/a", "-", "nothing", "none needed", "none required", "nothing needed", "nothing else", "no next actions", "no further action", "no further actions", "none at this time"]
            .contains(&l.as_str())
}

pub fn parse_blocks(text: &str) -> Blocks {
    let mut b = Blocks::default();
    let mut cur = Block::Body;
    let mut answer = String::new();
    let mut body = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            if cur == Block::Body {
                body.push(line);
            }
            continue;
        }
        if !in_fence
            && let Some((blk, rest)) = header(line)
        {
            cur = blk;
            match blk {
                Block::Answer => {
                    if b.answer.is_none() {
                        b.answer = Some(String::new());
                    }
                    if !rest.is_empty() {
                        push_words(&mut answer, &rest);
                    }
                }
                Block::Artifacts => {
                    if !rest.is_empty() && !is_none_item(&rest) {
                        b.artifacts.push(unbullet(&rest).to_owned());
                    }
                }
                Block::Next => {
                    if !rest.is_empty() && !is_none_item(&rest) {
                        b.next_actions.push(unbullet(&rest).to_owned());
                    }
                }
                Block::Body => {}
            }
            continue;
        }
        match cur {
            Block::Body => body.push(line),
            Block::Answer => {
                if !line.trim().is_empty() {
                    push_words(&mut answer, line.trim());
                }
            }
            Block::Artifacts => {
                let item = unbullet(line);
                if !line.trim().is_empty() && !is_none_item(item) {
                    b.artifacts.push(item.to_owned());
                }
            }
            Block::Next => {
                let item = unbullet(line);
                if !line.trim().is_empty() && !is_none_item(item) {
                    b.next_actions.push(item.to_owned());
                }
            }
        }
    }
    if b.answer.is_some() {
        b.answer = Some(answer);
    }
    b.body = body.join("\n").trim().to_owned();
    b
}

fn push_words(dst: &mut String, s: &str) {
    if !dst.is_empty() {
        dst.push(' ');
    }
    dst.push_str(s);
}

/// Clean an artifact entry: backticks, quotes, markdown links, `file://`. Returns the
/// candidates to try, most literal first (with and without a trailing description such as
/// "report.pdf — the report").
pub fn artifact_candidates(raw: &str) -> Vec<String> {
    let mut s = raw.trim().to_owned();
    // [label](target) → target
    if let (Some(a), Some(b)) = (s.find("]("), s.rfind(')'))
        && a < b
    {
        s = s[a + 2..b].to_owned();
    }
    let mut out = vec![tidy(&s)];
    for sep in [" — ", " – ", " - ", " (", ": "] {
        for i in [s.rfind(sep), s.find(sep)].into_iter().flatten() {
            let head = tidy(&s[..i]);
            if !head.is_empty() && !out.contains(&head) {
                out.push(head);
            }
        }
    }
    out.retain(|c| !c.is_empty());
    out
}

fn tidy(s: &str) -> String {
    let s = s.trim().trim_matches(['`', '"', '\'', '<', '>', '*']).trim();
    let s = s.trim_end_matches([',', ';']);
    match s.strip_prefix("file://") {
        Some(r) => percent_decode(r),
        None => s.to_owned(),
    }
}

fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        (b as char).to_digit(16).map(|d| d as u8)
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Resolve one artifact against the job folder. Returns an absolute path that exists, or a
/// web link, or `None`.
pub fn resolve_artifact(raw: &str, job_dir: &Path, home: Option<&Path>) -> Option<String> {
    for s in artifact_candidates(raw) {
        if s.starts_with("https://") || s.starts_with("http://") {
            if !s.contains(char::is_whitespace) {
                return Some(s);
            }
            continue;
        }
        let p = if let Some(r) = s.strip_prefix("~/") {
            match home {
                Some(h) => h.join(r),
                None => continue,
            }
        } else {
            let p = PathBuf::from(&s);
            if p.is_absolute() { p } else { job_dir.join(p) }
        };
        let p = normalize(&p);
        if p.exists() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

/// Lexical `.`/`..` clean-up (no symlink resolution).
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

const MAX_FALLBACK_ANSWER: usize = 500;

/// Build the job result from the final message. Falls back to the message text when the
/// agent forgot the ANSWER block, and to the job folder's visible files when it forgot
/// ARTIFACTS.
pub fn build_result(text: &str, job_dir: &Path) -> JobResult {
    let b = parse_blocks(text);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut artifacts: Vec<String> = Vec::new();
    for a in &b.artifacts {
        if let Some(p) = resolve_artifact(a, job_dir, home.as_deref())
            && !artifacts.contains(&p)
        {
            artifacts.push(p);
        }
    }
    let listed_any = !b.artifacts.is_empty();
    if artifacts.is_empty() && !listed_any {
        artifacts = visible_files(job_dir, 10);
    }
    let answer = match b.answer.filter(|a| !a.trim().is_empty()) {
        // "ANSWER: Done." says little; the text before the blocks says more.
        Some(a) if a.split_whitespace().count() <= 2 && b.body.split_whitespace().count() > a.split_whitespace().count() + 2 => truncate_chars(&b.body, MAX_FALLBACK_ANSWER),
        Some(a) => a,
        None => truncate_chars(&b.body, MAX_FALLBACK_ANSWER),
    };
    // Shown on a card and spoken about: no Markdown emphasis marks.
    let answer = plain(&answer);
    JobResult { answer, artifacts, next_actions: b.next_actions.into_iter().take(5).map(|a| plain(&a)).collect() }
}

/// `[label](target)` → `label`.
fn unlink(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        match after.find("](") {
            Some(close) if !after[..close].contains('[') => match after[close + 2..].find(')') {
                Some(end) => {
                    out.push_str(&rest[..open]);
                    out.push_str(&after[..close]);
                    rest = &after[close + 2 + end + 1..];
                }
                None => break,
            },
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Drop Markdown emphasis (`**bold**`, `*it*`, `` `code` ``) but keep the words.
fn plain(s: &str) -> String {
    let t = unlink(&s.replace("**", "").replace("__", "").replace('`', ""));
    let mut out = String::with_capacity(t.len());
    let chars: Vec<char> = t.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        // A lone `*` hugging a word is emphasis; "2 * 3" keeps its star.
        if c == '*' {
            let prev = i.checked_sub(1).map(|j| chars[j]);
            let next = chars.get(i + 1).copied();
            let hugs = prev.is_some_and(|p| !p.is_whitespace()) || next.is_some_and(|n| !n.is_whitespace());
            let spaced = prev.is_some_and(char::is_whitespace) && next.is_some_and(char::is_whitespace);
            if hugs && !spaced {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Non-hidden files at the top of the job folder, newest first.
fn visible_files(dir: &Path, max: usize) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = rd
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), e.path()))
        .collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    v.into_iter().take(max).map(|(_, p)| p.to_string_lossy().into_owned()).collect()
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kite-agents-result-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parses_plain_blocks() {
        let t = "I made the file.\n\nANSWER: Made hello.md with the word kite.\nARTIFACTS:\n- hello.md\n- sub/notes.txt\nNEXT_ACTIONS:\n- Turn it into a PDF\n- Share it\n";
        let b = parse_blocks(t);
        assert_eq!(b.answer.as_deref(), Some("Made hello.md with the word kite."));
        assert_eq!(b.artifacts, vec!["hello.md", "sub/notes.txt"]);
        assert_eq!(b.next_actions, vec!["Turn it into a PDF", "Share it"]);
        assert_eq!(b.body, "I made the file.");
    }

    #[test]
    fn parses_markdown_decorated_blocks() {
        let t = "**ANSWER:** Two lines\nof answer.\n\n## ARTIFACTS\n* `report.pdf`\n1. [Data](data.csv)\n\n**NEXT_ACTIONS:**\n- none\n";
        let b = parse_blocks(t);
        assert_eq!(b.answer.as_deref(), Some("Two lines of answer."));
        assert_eq!(b.artifacts, vec!["`report.pdf`", "[Data](data.csv)"]);
        assert!(b.next_actions.is_empty());
        let b = parse_blocks("ANSWER: Done here.\nNEXT_ACTIONS:\n- None required.\n- No further action\n");
        assert!(b.next_actions.is_empty(), "{:?}", b.next_actions);
    }

    #[test]
    fn prose_is_not_a_header() {
        let b = parse_blocks("Answer: this is prose.\nANSWERS are hard.\n");
        assert_eq!(b.answer, None);
        let r = build_result("Answer: this is prose.", Path::new("/nonexistent-kite"));
        assert_eq!(r.answer, "Answer: this is prose.");
    }

    #[test]
    fn ignores_headers_inside_code_fences() {
        let t = "```\nANSWER: fake\n```\nANSWER: real";
        assert_eq!(parse_blocks(t).answer.as_deref(), Some("real"));
    }

    #[test]
    fn artifacts_resolve_and_must_exist() {
        let d = tmpdir("resolve");
        std::fs::write(d.join("hello.md"), "kite").unwrap();
        std::fs::write(d.join("My Report.pdf"), "x").unwrap();
        let t = format!(
            "ANSWER: ok\nARTIFACTS:\n- hello.md\n- `My Report.pdf` — the report\n- missing.txt\n- {}\n- file://{}\n- https://example.vercel.app\n- ./hello.md\nNEXT_ACTIONS:\n- more",
            d.join("hello.md").display(),
            d.join("My%20Report.pdf").display()
        );
        let r = build_result(&t, &d);
        let hello = d.join("hello.md").to_string_lossy().into_owned();
        let report = d.join("My Report.pdf").to_string_lossy().into_owned();
        assert_eq!(r.artifacts, vec![hello, report, "https://example.vercel.app".to_owned()]);
        assert_eq!(r.next_actions, vec!["more"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn falls_back_to_folder_files() {
        let d = tmpdir("fallback");
        std::fs::write(d.join("a.txt"), "x").unwrap();
        std::fs::create_dir_all(d.join(".kite")).unwrap();
        std::fs::write(d.join(".kite/memory.md"), "x").unwrap();
        let r = build_result("Done, see the folder.", &d);
        assert_eq!(r.answer, "Done, see the folder.");
        assert_eq!(r.artifacts, vec![d.join("a.txt").to_string_lossy().into_owned()]);
        // Listed-but-missing artifacts don't fall back to a folder scan.
        let r = build_result("ANSWER: x\nARTIFACTS:\n- nope.txt", &d);
        assert!(r.artifacts.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn answers_lose_markdown() {
        assert_eq!(plain("I made *What is a kite?* and **bold** `x.pdf`"), "I made What is a kite? and bold x.pdf");
        assert_eq!(plain("2 * 3 = 6"), "2 * 3 = 6");
        assert_eq!(plain("saved [kite-test.txt](</a b/kite-test.txt>) here, [x] stays"), "saved kite-test.txt here, [x] stays");
    }

    #[test]
    fn terse_answer_uses_body() {
        let r = build_result("Created hello.md with kite.\n\nANSWER: Done.\nARTIFACTS:\n- none", Path::new("/nonexistent-kite"));
        assert_eq!(r.answer, "Created hello.md with kite.");
        let r = build_result("ANSWER: Done.", Path::new("/nonexistent-kite"));
        assert_eq!(r.answer, "Done.");
    }

    #[test]
    fn one_line_artifact_header() {
        let b = parse_blocks("ANSWER: a\nARTIFACTS: report.md\nNEXT_ACTIONS: - Print it");
        assert_eq!(b.artifacts, vec!["report.md"]);
        assert_eq!(b.next_actions, vec!["Print it"]);
    }

    #[test]
    fn decodes_percent() {
        assert_eq!(percent_decode("/a%20b/c%2"), "/a b/c%2");
        assert_eq!(artifact_candidates("file:///tmp/x%20y.md"), vec!["/tmp/x y.md"]);
        assert!(artifact_candidates("`a - b.md` - notes").contains(&"a - b.md".to_owned()));
    }
}
