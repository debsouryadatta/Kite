//! Browser page through AX: URL (AXURL of the AXWebArea, else the address bar), title, and the
//! page text (text-marker range in one IPC when supported, else a budgeted tree walk).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use crate::cf::{Ctx, El, Keys, cf_true, frame_of, is_secure_role};
use crate::text::{take_chars, tidy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    WebKit,
    Chromium,
    Gecko,
}

pub(crate) fn family(bundle: &str) -> Option<Family> {
    let b = bundle.to_ascii_lowercase();
    if b == "com.apple.safari" || b.starts_with("com.apple.safaritechnologypreview") || b == "com.kagi.kagimacos" {
        return Some(Family::WebKit);
    }
    if b.starts_with("org.mozilla.") || b.starts_with("app.zen-browser") || b.starts_with("net.waterfox") {
        return Some(Family::Gecko);
    }
    const CHROMIUM: &[&str] = &[
        "com.google.chrome",
        "company.thebrowser.browser", // Arc
        "company.thebrowser.dia",
        "com.microsoft.edgemac",
        "com.brave.browser",
        "com.vivaldi.vivaldi",
        "org.chromium.chromium",
        "com.operasoftware.opera",
        "ai.perplexity.comet",
        "com.openai.atlas",
        "net.imput.helium",
    ];
    CHROMIUM.iter().any(|p| b.starts_with(p)).then_some(Family::Chromium)
}

/// Pids we already asked to expose their web AX tree.
static ENABLED: Mutex<Vec<i32>> = Mutex::new(Vec::new());

/// Chromium (and Firefox) build their web accessibility tree lazily. `AXManualAccessibility`
/// turns it on without the side effects of `AXEnhancedUserInterface` (which breaks window
/// animations). Returns true when it was switched on just now (the tree may still be building).
pub(crate) fn ensure_web_ax(ctx: &Ctx, keys: &Keys, app: &El, pid: i32) -> bool {
    {
        let list = ENABLED.lock().unwrap_or_else(|e| e.into_inner());
        if list.contains(&pid) {
            return false;
        }
    }
    let ok = app.set(ctx, &keys.manual_ax, cf_true());
    if ok {
        // Remember only successes: a timeout or an unsupported app is retried next time (one IPC).
        let mut list = ENABLED.lock().unwrap_or_else(|e| e.into_inner());
        if list.len() > 64 {
            list.remove(0);
        }
        list.push(pid);
    }
    ok
}

pub(crate) struct Found {
    pub web: Option<El>,
    pub address: Option<String>,
}

fn looks_like_address_field(ident: Option<&str>, desc: Option<&str>) -> bool {
    let hit = |s: &str| {
        let s = s.to_ascii_lowercase();
        s.contains("address") || s.contains("urlbar") || s.contains("smart search") || s.contains("location")
    };
    ident.is_some_and(hit) || desc.is_some_and(hit)
}

/// BFS of the window for AXWebArea (largest wins) and the address bar. Never descends into a web area.
pub(crate) fn find_web_area(ctx: &Ctx, keys: &Keys, window: &El) -> Found {
    const MAX_NODES: usize = 700;
    let mut queue: VecDeque<(El, u32)> = VecDeque::new();
    queue.push_back((window.clone(), 0));
    let mut webs: Vec<El> = Vec::new();
    let mut address_el: Option<El> = None;
    let mut seen = 0usize;
    let mut found_at = usize::MAX;
    while let Some((el, depth)) = queue.pop_front() {
        if !ctx.alive() || seen >= MAX_NODES {
            break;
        }
        // Once we have a web area and the address bar (or looked a bit further), stop.
        if !webs.is_empty() && (address_el.is_some() || seen > found_at.saturating_add(150)) {
            break;
        }
        seen += 1;
        let Some(v) = el.attrs(ctx, &keys.bfs, 5) else { continue };
        let role = v[0].as_ref().and_then(|c| c.string());
        let subrole = v[1].as_ref().and_then(|c| c.string());
        let ident = v[2].as_ref().and_then(|c| c.string());
        let desc = v[3].as_ref().and_then(|c| c.string());
        match role.as_deref() {
            Some("AXWebArea") => {
                if webs.is_empty() {
                    found_at = seen;
                }
                webs.push(el);
                continue;
            }
            Some("AXTextField") | Some("AXComboBox")
                if address_el.is_none()
                    && !is_secure_role(role.as_deref(), subrole.as_deref())
                    && looks_like_address_field(ident.as_deref(), desc.as_deref()) =>
            {
                address_el = Some(el);
                continue;
            }
            _ => {}
        }
        if depth >= 40 {
            continue;
        }
        if let Some(children) = v[4].as_ref() {
            for c in children.array_items(200) {
                if let Some(child) = El::from_cf(c) {
                    queue.push_back((child, depth + 1));
                }
            }
        }
    }
    let web = if webs.len() <= 1 {
        webs.pop()
    } else {
        let area = |e: &El| {
            frame_of(e.attr(ctx, &keys.position).as_ref(), e.attr(ctx, &keys.size).as_ref()).map(|f| f.2 * f.3).unwrap_or(0.0)
        };
        let mut best: Option<(f64, El)> = None;
        for w in webs {
            let a = area(&w);
            if best.as_ref().is_none_or(|(ba, _)| a > *ba) {
                best = Some((a, w));
            }
        }
        best.map(|b| b.1)
    };
    let address = address_el.and_then(|a| a.str(ctx, &keys.value)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    Found { web, address }
}

/// The outermost AXWebArea above `el` (the focused element), climbing at most 30 levels.
/// One IPC per level; much cheaper than searching the whole window when focus is in the page.
pub(crate) fn web_area_above(ctx: &Ctx, keys: &Keys, el: &El) -> Option<El> {
    let mut cur = el.clone();
    let mut best = None;
    for _ in 0..30 {
        let v = cur.attrs(ctx, &keys.role_parent, 2)?;
        let role = v[0].as_ref().and_then(|c| c.string());
        match role.as_deref() {
            Some("AXWebArea") => best = Some(cur.clone()),
            Some("AXWindow") | Some("AXApplication") | None => break,
            _ => {}
        }
        match v[1].clone().and_then(El::from_cf) {
            Some(p) => cur = p,
            None => break,
        }
    }
    best
}

/// URL of the web area (AXURL), as a string.
pub(crate) fn web_url(ctx: &Ctx, keys: &Keys, web: &El) -> Option<String> {
    let v = web.attr(ctx, &keys.url)?;
    v.string().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub(crate) fn web_title(ctx: &Ctx, keys: &Keys, web: &El) -> Option<String> {
    web.str(ctx, &keys.title)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| web.str(ctx, &keys.desc).filter(|s| !s.trim().is_empty()))
        .map(|s| s.trim().to_string())
}

/// Whole-document text via text markers (WebKit and Chromium support this). One or two IPCs.
fn text_by_markers(ctx: &Ctx, keys: &Keys, web: &El, max: usize) -> Option<(String, bool)> {
    let range = web.param(ctx, &keys.marker_range_for_el, &web.0)?;
    let s = web.param(ctx, &keys.string_for_marker_range, &range)?;
    // Read a generous prefix (tidy shrinks whitespace), then cap.
    let len = s.str_len()?;
    let limit = max.saturating_mul(3).saturating_add(256);
    let raw = s.string_slice(0, limit)?;
    let text = tidy(&raw);
    if text.is_empty() {
        return None;
    }
    let (head, cut) = take_chars(&text, max);
    Some((head.to_string(), cut || len > limit))
}

const BLOCK_ROLES: &[&str] = &[
    "AXHeading", "AXGroup", "AXList", "AXRow", "AXCell", "AXTable", "AXParagraph", "AXListMarker", "AXSection",
    "AXArticle", "AXLandmarkMain", "AXOutline",
];
const INPUT_ROLES: &[&str] = &[
    "AXTextField", "AXTextArea", "AXSecureTextField", "AXComboBox", "AXSearchField", "AXPopUpButton", "AXMenu",
];

/// Budgeted depth-first walk collecting AXStaticText values (headings, links and paragraphs
/// are made of these). Form inputs are skipped entirely, so typed text is never read.
fn text_by_walk(ctx: &Ctx, keys: &Keys, web: &El, max: usize) -> (String, bool) {
    const MAX_NODES: usize = 5000;
    let mut out = String::new();
    let mut nodes = 0usize;
    let mut stack: Vec<(El, u32)> = vec![(web.clone(), 0)];
    let mut cut = false;
    while let Some((el, depth)) = stack.pop() {
        if out.len() >= max.saturating_mul(2) || nodes >= MAX_NODES || !ctx.alive() {
            cut = true;
            break;
        }
        nodes += 1;
        let Some(v) = el.attrs(ctx, &keys.walk, 4) else { continue };
        let role = v[0].as_ref().and_then(|c| c.string()).unwrap_or_default();
        let subrole = v[1].as_ref().and_then(|c| c.string());
        if INPUT_ROLES.contains(&role.as_str()) || is_secure_role(Some(&role), subrole.as_deref()) {
            continue;
        }
        if role == "AXStaticText" {
            if let Some(t) = v[2].as_ref().and_then(|c| c.string_slice(0, 4000)) {
                let t = t.trim();
                if !t.is_empty() {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push(' ');
                    }
                    out.push_str(t);
                }
            }
            continue; // static text children repeat the same text
        }
        if BLOCK_ROLES.contains(&role.as_str()) && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if depth >= 80 {
            continue;
        }
        if let Some(children) = v[3].as_ref() {
            let kids: Vec<El> = children.array_items(500).into_iter().filter_map(El::from_cf).collect();
            for k in kids.into_iter().rev() {
                stack.push((k, depth + 1));
            }
        }
    }
    let text = tidy(&out);
    let (head, c2) = take_chars(&text, max);
    (head.to_string(), cut || c2)
}

/// Page text: markers first, then the walk. Returns (text, truncated).
pub(crate) fn page_text(ctx: &Ctx, keys: &Keys, web: &El, max: usize) -> (String, bool) {
    if max == 0 {
        return (String::new(), false);
    }
    // Give the marker call at most ~60% of what's left, so a slow page still leaves room.
    let sub = ctx.sub(ctx.remaining().mul_f32(0.6).max(Duration::from_millis(40)));
    let by_markers = text_by_markers(&sub, keys, web, max);
    ctx.absorb(&sub);
    if let Some(r) = by_markers {
        return r;
    }
    text_by_walk(ctx, keys, web, max)
}

/// Best-effort selection in a web area: AXSelectedTextMarkerRange → string.
pub(crate) fn web_selection(ctx: &Ctx, keys: &Keys, web: &El) -> Option<String> {
    let range = web.attr(ctx, &keys.selected_marker_range)?;
    let s = web.param(ctx, &keys.string_for_marker_range, &range)?;
    s.string_slice(0, 8000).filter(|t| !t.trim().is_empty())
}

/// Strip a browser suffix from a window title ("Page - Google Chrome" → "Page").
pub(crate) fn clean_window_title(title: &str) -> String {
    let mut t = title.trim();
    for suffix in [
        " - Google Chrome", " - Chromium", " - Brave", " - Microsoft Edge", " - Vivaldi", " — Mozilla Firefox",
        " - Mozilla Firefox", " — Firefox", " - Opera",
    ] {
        if let Some(s) = t.strip_suffix(suffix) {
            t = s.trim_end();
        }
    }
    // Chrome profiles: "Title - Google Chrome - Work"
    if let Some(i) = t.find(" - Google Chrome - ") {
        t = &t[..i];
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families() {
        assert_eq!(family("com.apple.Safari"), Some(Family::WebKit));
        assert_eq!(family("com.google.Chrome.canary"), Some(Family::Chromium));
        assert_eq!(family("company.thebrowser.Browser"), Some(Family::Chromium));
        assert_eq!(family("org.mozilla.firefox"), Some(Family::Gecko));
        assert_eq!(family("com.apple.TextEdit"), None);
    }

    #[test]
    fn titles() {
        assert_eq!(clean_window_title("Example Domain - Google Chrome"), "Example Domain");
        assert_eq!(clean_window_title("Example Domain - Google Chrome - Work"), "Example Domain");
        assert_eq!(clean_window_title("Docs — Mozilla Firefox"), "Docs");
        assert_eq!(clean_window_title("Plain"), "Plain");
    }

    #[test]
    fn address_field_heuristic() {
        assert!(looks_like_address_field(Some("WEB_BROWSER_ADDRESS_AND_SEARCH_FIELD"), None));
        assert!(looks_like_address_field(None, Some("Address and search bar")));
        assert!(looks_like_address_field(Some("urlbar-input"), None));
        assert!(!looks_like_address_field(Some("search"), Some("Find in page")));
    }
}
