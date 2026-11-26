//! `render_for_prompt`: compact, labelled lines for the model's turn context.

use std::path::Path;

use crate::MachineContext;
use crate::text::{clip, clip_start, one_line};

const MAX_SELECTION_SHOWN: usize = 1500;
const MAX_AROUND_SHOWN: usize = 300;
const MAX_APPS_SHOWN: usize = 30;

/// Thousands separators: 12340 → "12,340".
pub(crate) fn fmt_n(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn home_short(path: &Path) -> String {
    let p = path.to_string_lossy().into_owned();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && p.starts_with(&h) && p[h.len()..].starts_with('/') => format!("~{}", &p[h.len()..]),
        _ => p,
    }
}

/// Body text can't close our triple quotes.
fn body(s: &str) -> String {
    s.replace("\"\"\"", "\"\u{200B}\"\"")
}

fn q(s: &str) -> String {
    one_line(s).replace('"', "'")
}

/// Like `q` but keeps one leading/trailing space (text around the cursor).
fn q_keep_edges(s: &str) -> String {
    let lead = if s.starts_with(char::is_whitespace) { " " } else { "" };
    let trail = if s.ends_with(char::is_whitespace) && !s.trim().is_empty() { " " } else { "" };
    format!("{lead}{}{trail}", q(s))
}

/// A line with an optional long body that may be shrunk to fit.
struct Item {
    head: String,
    body: Option<String>,
    /// Header builder for the shown-char count, when the body is shortened.
    shown: Option<Box<dyn Fn(usize) -> String>>,
}

impl Item {
    fn line(head: String) -> Item {
        Item { head, body: None, shown: None }
    }

    fn render(&self, body_chars: usize) -> String {
        match &self.body {
            None => self.head.clone(),
            Some(b) => {
                let n = b.chars().count();
                let shown = body_chars.min(n);
                let (text, real) = if shown < n {
                    let t = clip(b, shown);
                    let real = t.chars().count().saturating_sub(1); // minus the "…"
                    (t, real)
                } else {
                    (b.clone(), n)
                };
                let head = match &self.shown {
                    Some(f) => f(real),
                    None => self.head.clone(),
                };
                format!("{head} \"\"\"{}\"\"\"", body(&text))
            }
        }
    }
}

/// Lines for the model, total characters ≤ `max_chars`. Text from a secure field is never
/// included. Order: front app, secure note, selection, document, page, apps.
pub fn render_for_prompt(c: &MachineContext, max_chars: usize) -> Vec<String> {
    let mut items: Vec<Item> = Vec::new();

    if let Some(app) = &c.front_app {
        let mut s = format!("front app: {}", q(app));
        if let Some(b) = &c.front_bundle {
            s.push_str(&format!(" ({b})"));
        }
        if let Some(t) = c.window_title.as_deref().filter(|t| !t.trim().is_empty()) {
            s.push_str(&format!(" — window \"{}\"", clip(&q(t), 200)));
        }
        items.push(Item::line(s));
    }

    let secure = c.secure_field_focused || c.selection.as_ref().is_some_and(|s| s.secure);
    if secure {
        items.push(Item::line("focus is in a password/secure field (its contents are never read)".into()));
    } else if let Some(sel) = &c.selection {
        if !sel.text.trim().is_empty() {
            items.push(Item::line(format!("selected text: \"{}\"", clip(&q(&sel.text), MAX_SELECTION_SHOWN))));
        }
        let before = q_keep_edges(&sel.before);
        let after = q_keep_edges(&sel.after);
        if !before.trim().is_empty() || !after.trim().is_empty() {
            let mark = if sel.text.is_empty() { "‸" } else { "[selection]" };
            items.push(Item::line(format!(
                "text around the cursor: \"{}{mark}{}\"",
                clip_start(&before, MAX_AROUND_SHOWN),
                clip(&after, MAX_AROUND_SHOWN)
            )));
        }
    }

    if let Some(d) = &c.document {
        let name = d.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| home_short(&d.path));
        let path = home_short(&d.path);
        let total = d.chars_total;
        let est = if d.estimated { "~" } else { "" };
        let pages = d.pages.map(|p| format!("{} page{}, ", fmt_n(p), if p == 1 { "" } else { "s" })).unwrap_or_default();
        let kind = d.kind.label();
        if d.text.trim().is_empty() {
            let why = if d.kind == crate::DocKind::Pdf { "no text layer (scanned?)" } else { "empty" };
            items.push(Item::line(format!("open document: {name} ({kind}, {pages}{why}) — {path}")));
        } else {
            let head_for = move |shown: usize| {
                let part = if shown < total { format!("; first {} shown", fmt_n(shown)) } else { String::new() };
                format!("open document: {name} ({kind}, {pages}{est}{} chars{part}) — {path}", fmt_n(total))
            };
            let full = d.text.chars().count();
            items.push(Item { head: head_for(full), body: Some(d.text.clone()), shown: Some(Box::new(head_for)) });
        }
    } else if let Some(p) = &c.document_path {
        let name = Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
        let why = c.document_error.as_deref().unwrap_or("couldn't read it");
        items.push(Item::line(format!("open document: {name} — {why} — {}", home_short(Path::new(p)))));
    }

    if let Some(pg) = &c.page {
        let title = pg.title.as_deref().map(q).filter(|t| !t.is_empty()).unwrap_or_else(|| "(untitled)".into());
        let url = pg.url.as_deref().map(|u| clip(&q(u), 500)).unwrap_or_else(|| "(url unknown)".into());
        items.push(Item::line(format!("browser page: {} — {url} (in {})", clip(&title, 200), q(&pg.browser))));
        if !pg.text.trim().is_empty() {
            let full = pg.text.chars().count();
            let more = pg.truncated;
            let head_for = move |shown: usize| {
                if shown < full || more {
                    format!("page text (first {} chars shown):", fmt_n(shown))
                } else {
                    format!("page text ({} chars):", fmt_n(shown))
                }
            };
            items.push(Item { head: head_for(full), body: Some(pg.text.clone()), shown: Some(Box::new(head_for)) });
        }
    }

    if !c.apps_open.is_empty() {
        let mut names: Vec<String> = c.apps_open.iter().take(MAX_APPS_SHOWN).map(|a| q(a)).collect();
        if c.apps_open.len() > MAX_APPS_SHOWN {
            names.push(format!("+{} more", c.apps_open.len() - MAX_APPS_SHOWN));
        }
        items.push(Item::line(format!("apps open (newest first): {}", names.join(", "))));
    }

    fit(items, max_chars)
}

/// Share the space: fixed lines first (in priority order), then bodies split evenly with
/// leftovers redistributed; finally enforce the cap by clipping from the lowest priority.
fn fit(items: Vec<Item>, max: usize) -> Vec<String> {
    // +8: room for the digits of "first N shown" once N is known.
    let overhead = |it: &Item| it.render(0).chars().count() + if it.body.is_some() { 8 } else { 0 };
    let fixed: usize = items.iter().map(overhead).sum();
    let mut room = max.saturating_sub(fixed);
    let mut alloc: Vec<usize> = vec![0; items.len()];
    let mut want: Vec<usize> =
        items.iter().map(|it| it.body.as_ref().map(|b| b.chars().count()).unwrap_or(0)).collect();
    // Water-fill.
    loop {
        let open: Vec<usize> = (0..items.len()).filter(|&i| want[i] > 0).collect();
        if open.is_empty() || room == 0 {
            break;
        }
        let share = (room / open.len()).max(1);
        let mut gave = 0;
        for i in open {
            let g = share.min(want[i]).min(room - gave);
            alloc[i] += g;
            want[i] -= g;
            gave += g;
            if gave >= room {
                break;
            }
        }
        room -= gave;
        if gave == 0 {
            break;
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if it.body.is_some() && alloc[i] == 0 {
            // No room for any body text: still say what's there, without the quote block.
            lines.push(it.shown.as_ref().map(|f| f(0)).unwrap_or_else(|| it.head.clone()));
        } else {
            lines.push(it.render(alloc[i]));
        }
    }
    // Header digits can push us a little over; and fixed lines alone may exceed a tiny cap.
    let mut total: usize = lines.iter().map(|l| l.chars().count()).sum();
    while total > max {
        let Some(last) = lines.last_mut() else { break };
        let n = last.chars().count();
        let over = total - max;
        if n > over + 20 {
            *last = clip(last, n - over);
            total -= n - last.chars().count();
        } else {
            total -= n;
            lines.pop();
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Doc, DocKind, Page, Selection};
    use std::path::PathBuf;

    fn ctx() -> MachineContext {
        MachineContext {
            front_app: Some("Preview".into()),
            front_bundle: Some("com.apple.Preview".into()),
            front_pid: Some(42),
            window_title: Some("report.pdf".into()),
            document: Some(Doc {
                path: PathBuf::from("/tmp/report.pdf"),
                kind: DocKind::Pdf,
                chars_total: 12_340,
                text: "A".repeat(6000),
                pages: Some(12),
                estimated: false,
            }),
            apps_open: vec!["Preview".into(), "Safari".into()],
            ..Default::default()
        }
    }

    fn total(v: &[String]) -> usize {
        v.iter().map(|l| l.chars().count()).sum()
    }

    #[test]
    fn thousands() {
        assert_eq!(fmt_n(0), "0");
        assert_eq!(fmt_n(999), "999");
        assert_eq!(fmt_n(1000), "1,000");
        assert_eq!(fmt_n(12_340), "12,340");
        assert_eq!(fmt_n(1_234_567), "1,234,567");
    }

    #[test]
    fn renders_document_labelled() {
        let lines = render_for_prompt(&ctx(), 20_000);
        assert_eq!(lines[0], "front app: Preview (com.apple.Preview) — window \"report.pdf\"");
        assert!(
            lines[1].starts_with("open document: report.pdf (PDF, 12 pages, 12,340 chars; first 6,000 shown) — /tmp/report.pdf \"\"\"AAA"),
            "{}",
            &lines[1][..120]
        );
        assert!(lines[1].ends_with("A\"\"\""));
        assert_eq!(lines[2], "apps open (newest first): Preview, Safari");
    }

    #[test]
    fn caps_total_and_reports_shown_count() {
        for cap in [0, 10, 50, 200, 1000, 3000] {
            let lines = render_for_prompt(&ctx(), cap);
            assert!(total(&lines) <= cap, "cap {cap}: {}", total(&lines));
        }
        let lines = render_for_prompt(&ctx(), 1000);
        let doc = lines.iter().find(|l| l.starts_with("open document")).unwrap();
        let shown = doc.split("first ").nth(1).unwrap().split(' ').next().unwrap().replace(',', "");
        let body = doc.split("\"\"\"").nth(1).unwrap();
        assert_eq!(body.chars().count(), shown.parse::<usize>().unwrap() + 1); // + "…"
        assert!(body.ends_with('…'));
    }

    #[test]
    fn splits_room_between_doc_and_page() {
        let mut c = ctx();
        c.page = Some(Page {
            browser: "Safari".into(),
            url: Some("https://example.com/".into()),
            title: Some("Example Domain".into()),
            text: "B".repeat(6000),
            truncated: false,
        });
        let lines = render_for_prompt(&c, 4000);
        assert!(total(&lines) <= 4000);
        let a = lines.iter().find(|l| l.starts_with("open document")).unwrap().matches('A').count();
        let b = lines.iter().find(|l| l.starts_with("page text")).unwrap().matches('B').count();
        assert!(a > 1000 && b > 1000 && a.abs_diff(b) < 50, "{a} {b}");
        assert!(lines.contains(&"browser page: Example Domain — https://example.com/ (in Safari)".to_string()));
    }

    #[test]
    fn never_shows_secure_text() {
        let mut c = ctx();
        c.selection = Some(Selection { text: "hunter2".into(), before: "pw:".into(), after: "".into(), secure: false });
        c.secure_field_focused = true;
        let joined = render_for_prompt(&c, 10_000).join("\n");
        assert!(!joined.contains("hunter2") && !joined.contains("pw:"));
        assert!(joined.contains("password/secure field"));
        c.secure_field_focused = false;
        c.selection.as_mut().unwrap().secure = true;
        assert!(!render_for_prompt(&c, 10_000).join("\n").contains("hunter2"));
    }

    #[test]
    fn selection_and_caret() {
        let mut c = MachineContext {
            selection: Some(Selection {
                text: "the \"chosen\" words".into(),
                before: "before ".into(),
                after: " after".into(),
                secure: false,
            }),
            ..Default::default()
        };
        let lines = render_for_prompt(&c, 10_000);
        assert_eq!(lines[0], "selected text: \"the 'chosen' words\"");
        assert_eq!(lines[1], "text around the cursor: \"before [selection] after\"");
        c.selection = Some(Selection { text: "".into(), before: "abc".into(), after: "def".into(), secure: false });
        assert_eq!(render_for_prompt(&c, 10_000)[0], "text around the cursor: \"abc‸def\"");
    }

    #[test]
    fn unreadable_document_and_triple_quotes() {
        let c = MachineContext {
            document_path: Some("/Users/x/Desktop/plan.docx".into()),
            document_error: Some("no permission to read it (macOS folder access not granted)".into()),
            ..Default::default()
        };
        assert_eq!(
            render_for_prompt(&c, 10_000)[0],
            "open document: plan.docx — no permission to read it (macOS folder access not granted) — /Users/x/Desktop/plan.docx"
        );
        let mut c = ctx();
        c.document.as_mut().unwrap().text = "x \"\"\" y".into();
        c.document.as_mut().unwrap().chars_total = 7;
        let l = render_for_prompt(&c, 10_000)[1].clone();
        assert_eq!(l.matches("\"\"\"").count(), 2, "{l}");
    }
}
