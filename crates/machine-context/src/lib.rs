//! machine-context: what is on the Mac right now, for the model's turn context.
//! See docs/plan/CONTRACTS.md (WS2) and README.md.
//!
//! Everything here is sync and may do AX IPC or file IO: call it from a blocking thread
//! (`tokio::task::spawn_blocking`), never directly on the async runtime.
//! Needs the Accessibility permission (without it only the app fields are filled).

mod apps;
mod browser;
mod cf;
mod document;
mod focus;
mod recent;
mod region;
mod render;
mod text;
mod xlsx;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;

pub use document::{Doc, DocKind, MAX_FILE_BYTES, ReadError, clear_cache, read_document};
pub use focus::{Selection, secure_field_focused};
pub use recent::RecentApps;
pub use region::{ElementInfo, Rect, elements_in_rect, elements_in_rect_allow_self, elements_in_rect_excluding};
pub use render::render_for_prompt;

use cf::{Ctx, El, Keys};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GatherOpts {
    pub max_doc_chars: usize,
    pub max_page_chars: usize,
    /// Upper bound for the AX work (the whole call, apart from a cold document read).
    pub budget_ms: u64,
}

impl Default for GatherOpts {
    fn default() -> Self {
        GatherOpts { max_doc_chars: 6000, max_page_chars: 6000, budget_ms: 250 }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Page {
    /// Browser app name ("Safari", "Google Chrome", …).
    pub browser: String,
    pub url: Option<String>,
    pub title: Option<String>,
    /// Visible page text, at most `max_page_chars` (empty if the tree wasn't readable in time).
    pub text: String,
    /// The page has more text than `text`.
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MachineContext {
    pub front_app: Option<String>,
    pub front_bundle: Option<String>,
    pub front_pid: Option<i32>,
    pub window_title: Option<String>,
    pub document: Option<Doc>,
    pub page: Option<Page>,
    pub selection: Option<Selection>,
    /// Regular (Dock) apps, newest first.
    pub apps_open: Vec<String>,
    pub secure_field_focused: bool,
    // ---- additions beyond the v1 contract ----
    /// File behind the front window (AXDocument), even when it couldn't be read.
    pub document_path: Option<String>,
    /// Why `document` is None although `document_path` is set.
    pub document_error: Option<String>,
    /// The read failed on permissions (TCC): show the folder-access card (D7).
    pub document_access_denied: bool,
    /// Accessibility permission was available for this gather.
    pub ax_trusted: bool,
    pub elapsed_ms: u64,
}

/// Is Kite trusted for Accessibility? (Without it gather() returns only app info.)
pub fn accessibility_trusted() -> bool {
    cf::ax_trusted()
}

/// Snapshot of the front app, its window, document, browser page, selection and the open apps.
/// `skip_pid` (Kite itself) is never treated as the front app: the next app by window order is.
/// Sync and bounded by `budget_ms` for all AX work; never hangs on an unresponsive app.
pub fn gather(o: &GatherOpts, skip_pid: Option<i32>) -> MachineContext {
    run(o, Target::Front { skip_pid }, &[])
}

/// Like [`gather`], but when the front app's bundle id is in `excluded` (a password manager),
/// nothing of it is read: only the app name, bundle and the open-apps list are filled.
pub fn gather_excluding(o: &GatherOpts, skip_pid: Option<i32>, excluded: &[String]) -> MachineContext {
    run(o, Target::Front { skip_pid }, excluded)
}

/// Like `gather`, but for a specific app (e.g. the last app the user was in before Kite).
pub fn gather_for_pid(o: &GatherOpts, pid: i32) -> MachineContext {
    run(o, Target::Pid { pid }, &[])
}

enum Target {
    Front { skip_pid: Option<i32> },
    Pid { pid: i32 },
}

fn run(o: &GatherOpts, target: Target, excluded: &[String]) -> MachineContext {
    let start = Instant::now();
    let mut c = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gather_inner(o, target, start, excluded)))
        .unwrap_or_else(|_| {
            tracing::warn!("machine-context: gather panicked; returning empty context");
            MachineContext::default()
        });
    c.elapsed_ms = start.elapsed().as_millis() as u64;
    c
}

fn gather_inner(o: &GatherOpts, target: Target, start: Instant, excluded: &[String]) -> MachineContext {
    let own = std::process::id() as i32;
    let mut skip = vec![own];
    let front = match target {
        Target::Front { skip_pid } => {
            skip.extend(skip_pid);
            apps::front_app(&skip)
        }
        Target::Pid { pid } => Some(apps::app_info(pid)),
    };
    let mut c = MachineContext { apps_open: apps::apps_open(&skip, front.as_ref().map(|f| f.pid)), ..Default::default() };
    let Some(front) = front else { return c };
    c.front_app = front.name.clone();
    c.front_bundle = front.bundle.clone();
    c.front_pid = Some(front.pid);
    c.ax_trusted = cf::ax_trusted();
    if front.bundle.as_ref().is_some_and(|b| excluded.contains(b)) {
        // An excluded app (password manager): no window title, selection, page or document.
        return c;
    }
    // A process may always read its own AX tree (used by the self-test).
    if !c.ax_trusted && front.pid != own {
        c.secure_field_focused = cf::secure_event_input();
        return c;
    }

    let budget = Duration::from_millis(o.budget_ms).saturating_sub(start.elapsed());
    let ctx = Ctx::new(budget, 0.15);
    let (Some(keys), Some(app)) = (Keys::new(), El::application(front.pid)) else { return c };
    let fam = front.bundle.as_deref().and_then(browser::family);
    let just_enabled = match fam {
        Some(browser::Family::Chromium | browser::Family::Gecko) => browser::ensure_web_ax(&ctx, &keys, &app, front.pid),
        _ => false,
    };

    let window = app.el(&ctx, &keys.focused_window).or_else(|| app.el(&ctx, &keys.main_window));
    c.window_title = window.as_ref().and_then(|w| w.str(&ctx, &keys.title)).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());

    let focused = app.el(&ctx, &keys.focused_ui);
    let secure = focus::decide_secure(focused.as_ref().and_then(|f| focus::is_secure(&ctx, &keys, f)));
    c.secure_field_focused = secure;

    let mut doc_path = window.as_ref().and_then(|w| w.str(&ctx, &keys.document)).and_then(|u| file_url_to_path(&u));

    // Browser page: find the web area (+ address bar), URL and title first; text later.
    let mut page: Option<Page> = None;
    let mut web: Option<El> = None;
    if let (Some(_), Some(w)) = (fam, window.as_ref()) {
        // Focus is usually in the page: climb from it. Otherwise search the window.
        let from_focus = focused.as_ref().and_then(|f| browser::web_area_above(&ctx, &keys, f));
        let mut found = match from_focus {
            Some(web) => browser::Found { web: Some(web), address: None },
            None => browser::find_web_area(&ctx, &keys, w),
        };
        if found.web.is_none() && just_enabled && ctx.remaining() > Duration::from_millis(100) {
            // The browser just started building its web AX tree; give it a moment once.
            std::thread::sleep(Duration::from_millis(40));
            found = browser::find_web_area(&ctx, &keys, w);
        }
        let mut url = found.web.as_ref().and_then(|e| browser::web_url(&ctx, &keys, e));
        if url.is_none() && found.address.is_none() && found.web.is_some() {
            // No AXURL on the web area: read the address bar instead.
            found.address = browser::find_web_area(&ctx, &keys, w).address;
        }
        if url.is_none() {
            url = found.address.take();
        }
        if found.web.is_some() || url.is_some() {
            let title = found
                .web
                .as_ref()
                .and_then(|e| browser::web_title(&ctx, &keys, e))
                .or_else(|| c.window_title.as_deref().map(browser::clean_window_title))
                .filter(|t| !t.is_empty());
            page = Some(Page { browser: front.name.clone().unwrap_or_default(), url, title, text: String::new(), truncated: false });
        }
        web = found.web;
    }

    // Selection (cheap) before page text (can use the rest of the budget).
    if secure {
        c.selection = Some(Selection { secure: true, ..Default::default() });
    } else if let Some(f) = focused.as_ref() {
        let mut sel = focus::selection(&ctx, &keys, f);
        if sel.as_ref().is_none_or(|s| s.text.is_empty())
            && let Some(t) = web.as_ref().and_then(|w| browser::web_selection(&ctx, &keys, w))
        {
            let mut s = sel.unwrap_or_default();
            s.text = t;
            sel = Some(s);
        }
        c.selection = sel;
    }

    if let (Some(p), Some(w)) = (page.as_mut(), web.as_ref()) {
        let (text, truncated) = browser::page_text(&ctx, &keys, w, o.max_page_chars);
        p.text = text;
        p.truncated = truncated;
    }
    if doc_path.is_none() {
        // A local file open in the browser (file:///…/x.pdf) counts as a document.
        doc_path = page.as_ref().and_then(|p| p.url.as_deref()).filter(|u| u.starts_with("file://")).and_then(file_url_to_path);
    }
    c.page = page;

    // Documents switched off (max_doc_chars 0): never open the file, never note its path.
    if let Some(p) = doc_path.filter(|_| o.max_doc_chars > 0) {
        c.document_path = Some(p.to_string_lossy().into_owned());
        let count_until = Instant::now() + ctx.remaining().min(Duration::from_millis(150));
        match document::read_document_until(&p, o.max_doc_chars, count_until) {
            Ok(d) => c.document = Some(d),
            Err(e) => {
                c.document_access_denied = matches!(e.downcast_ref::<ReadError>(), Some(ReadError::AccessDenied));
                c.document_error = Some(e.to_string());
            }
        }
    }
    c
}

/// "file:///Users/me/My%20Doc.pdf" → /Users/me/My Doc.pdf. Non-file URLs → None.
fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.trim().strip_prefix("file://")?;
    // Drop an optional host ("localhost"), then the query/fragment.
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(b) = hex {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    let p = PathBuf::from(s.trim_end_matches('/').to_string());
    (p.as_os_str().len() > 1).then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls() {
        assert_eq!(file_url_to_path("file:///Users/me/My%20Doc.pdf"), Some(PathBuf::from("/Users/me/My Doc.pdf")));
        assert_eq!(file_url_to_path("file://localhost/tmp/a.txt"), Some(PathBuf::from("/tmp/a.txt")));
        assert_eq!(file_url_to_path("file:///tmp/caf%C3%A9.md"), Some(PathBuf::from("/tmp/café.md")));
        assert_eq!(file_url_to_path("file:///tmp/x.rtfd/"), Some(PathBuf::from("/tmp/x.rtfd")));
        assert_eq!(file_url_to_path("file:///tmp/100%"), Some(PathBuf::from("/tmp/100%")));
        assert_eq!(file_url_to_path("https://example.com/a.pdf"), None);
        assert_eq!(file_url_to_path("file:///"), None);
    }

    #[test]
    fn gather_never_panics_and_respects_budget() {
        let o = GatherOpts { budget_ms: 250, ..Default::default() };
        let t = Instant::now();
        let c = gather(&o, None);
        // A cold document read may add a little; AX itself is bounded.
        assert!(t.elapsed() < Duration::from_millis(1500), "{:?}", t.elapsed());
        assert!(c.elapsed_ms < 1500);
        let lines = render_for_prompt(&c, 2000);
        assert!(lines.iter().map(|l| l.chars().count()).sum::<usize>() <= 2000);
        // Zero budget: no AX work at all, still returns app info.
        let c0 = gather(&GatherOpts { budget_ms: 0, ..Default::default() }, None);
        assert!(c0.page.is_none() && c0.document.is_none());
    }

    #[test]
    fn secure_check_is_fast() {
        let t = Instant::now();
        let _ = secure_field_focused();
        assert!(t.elapsed() < Duration::from_millis(400));
    }
}
