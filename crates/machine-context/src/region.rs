//! `elements_in_rect`: AX labels, values and links inside a screen region (a circled area).
//! Hit-tests a grid of points, climbs a few parents, then walks containers' children whose
//! frames intersect the region. Bounded in time and node count.

use std::collections::HashMap;
use std::time::Duration;

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;
use serde::Serialize;

use crate::cf::{Cf, Ctx, El, Keys, ax_trusted, frame_of, is_secure_role};
use crate::text::{clip, one_line};

pub type Rect = (f64, f64, f64, f64);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ElementInfo {
    /// Short role noun: "link", "button", "text", "heading", "text field", …
    pub role: String,
    pub label: String,
    pub value: Option<String>,
    pub url: Option<String>,
    /// Global points, top-left origin: (x, y, w, h).
    pub frame: Rect,
}

const BUDGET: Duration = Duration::from_millis(300);
const MAX_WALK_NODES: usize = 600;
const CONTAINER_ROLES: &[&str] = &[
    "AXWindow", "AXApplication", "AXWebArea", "AXScrollArea", "AXSplitGroup", "AXLayoutArea", "AXGroup", "AXList",
    "AXTable", "AXOutline", "AXBrowser", "AXTabGroup", "AXToolbar", "AXSplitter", "AXRow", "AXColumn",
    "AXUnknown", "AXMenuBar", "AXScrollBar", "AXValueIndicator",
];

fn intersects(a: Rect, b: Rect) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

fn role_noun(role: &str, roledesc: Option<&str>) -> String {
    let n = match role {
        "AXStaticText" => "text",
        "AXLink" => "link",
        "AXButton" => "button",
        "AXHeading" => "heading",
        "AXTextField" => "text field",
        "AXTextArea" => "text area",
        "AXSearchField" => "search field",
        "AXComboBox" => "combo box",
        "AXImage" => "image",
        "AXCheckBox" => "checkbox",
        "AXRadioButton" => "radio button",
        "AXMenuItem" => "menu item",
        "AXMenuButton" | "AXPopUpButton" => "pop-up button",
        "AXTab" => "tab",
        "AXCell" => "cell",
        "AXSlider" => "slider",
        "AXDockItem" => "dock item",
        _ => {
            return roledesc
                .map(|d| d.to_string())
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| role.trim_start_matches("AX").to_ascii_lowercase());
        }
    };
    n.to_string()
}

struct Raw {
    role: String,
    subrole: Option<String>,
    roledesc: Option<String>,
    title: Option<String>,
    desc: Option<String>,
    value: Option<Cf>,
    url: Option<String>,
    frame: Option<Rect>,
}

fn fetch(ctx: &Ctx, keys: &Keys, el: &El) -> Option<Raw> {
    let mut v = el.attrs(ctx, &keys.info, 9)?;
    let s = |c: &Option<Cf>| c.as_ref().and_then(|c| c.string_slice(0, 2000)).map(|s| one_line(&s)).filter(|s| !s.is_empty());
    Some(Raw {
        role: s(&v[0]).unwrap_or_default(),
        subrole: s(&v[1]),
        roledesc: s(&v[2]),
        title: s(&v[3]),
        desc: s(&v[4]),
        url: s(&v[6]),
        frame: frame_of(v[7].as_ref(), v[8].as_ref()),
        value: v[5].take(),
    })
}

fn to_info(raw: &Raw) -> Option<ElementInfo> {
    let secure = is_secure_role(Some(&raw.role), raw.subrole.as_deref());
    let frame = raw.frame?;
    let value = if secure {
        None
    } else {
        raw.value.as_ref().and_then(|v| v.string_slice(0, 2000)).map(|s| one_line(&s)).filter(|s| !s.is_empty())
    };
    let (label, value) = if raw.role == "AXStaticText" {
        (value.clone().or_else(|| raw.title.clone()).unwrap_or_default(), None)
    } else {
        let label = raw.title.clone().or_else(|| raw.desc.clone()).unwrap_or_default();
        (label, value)
    };
    let url = raw.url.clone();
    if label.is_empty() && value.is_none() && url.is_none() {
        return None;
    }
    Some(ElementInfo {
        role: role_noun(&raw.role, raw.roledesc.as_deref()),
        label: clip(&label, 300),
        value: value.map(|v| clip(&v, 300)),
        url,
        frame,
    })
}

struct Seen {
    by_hash: HashMap<usize, Vec<Cf>>,
}

impl Seen {
    /// True if new.
    fn insert(&mut self, el: &El) -> bool {
        let bucket = self.by_hash.entry(el.0.hash()).or_default();
        if bucket.iter().any(|c| c.equal(&el.0)) {
            return false;
        }
        bucket.push(el.0.clone());
        true
    }
}

fn front_pid_not(own: i32) -> Option<i32> {
    autoreleasepool(|_| NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier()))
        .filter(|p| *p != own)
}

/// AX elements whose frames intersect `rect` (global points, top-left origin), at most `max`,
/// sorted top-to-bottom then left-to-right. Kite's own windows are skipped. ≤ ~300 ms.
pub fn elements_in_rect(rect: Rect, max: usize) -> Vec<ElementInfo> {
    elements_in_rect_impl(rect, max, false, &[])
}

/// Like [`elements_in_rect`], but never reads elements of apps whose bundle id is in
/// `skip_bundles` (password managers and other apps the user excluded).
pub fn elements_in_rect_excluding(rect: Rect, max: usize, skip_bundles: &[String]) -> Vec<ElementInfo> {
    elements_in_rect_impl(rect, max, false, skip_bundles)
}

/// Test hook (examples/selftest.rs): also accept hits on our own windows.
#[doc(hidden)]
pub fn elements_in_rect_allow_self(rect: Rect, max: usize) -> Vec<ElementInfo> {
    elements_in_rect_impl(rect, max, true, &[])
}

fn elements_in_rect_impl(rect: Rect, max: usize, allow_self: bool, skip_bundles: &[String]) -> Vec<ElementInfo> {
    let (x, y, w, h) = rect;
    if max == 0 || !(ax_trusted() || allow_self) || !(w.is_finite() && h.is_finite() && x.is_finite() && y.is_finite()) || w <= 0.0 || h <= 0.0
    {
        return Vec::new();
    }
    let ctx = Ctx::new(BUDGET, 0.1);
    let (Some(keys), Some(sys)) = (Keys::new(), El::system_wide()) else { return Vec::new() };
    let own = std::process::id() as i32;
    let front_app = front_pid_not(own).and_then(El::application);
    let mut seen = Seen { by_hash: HashMap::new() };
    let mut out: Vec<ElementInfo> = Vec::new();
    let mut containers: Vec<El> = Vec::new();
    // pid → "belongs to an excluded app" (an unknown pid counts as excluded).
    let mut excluded: HashMap<Option<i32>, bool> = HashMap::new();

    // 1. Grid hit-test (≤ 6×6 points, ~40 pt apart).
    let nx = ((w / 40.0).ceil() as usize).clamp(1, 6);
    let ny = ((h / 40.0).ceil() as usize).clamp(1, 6);
    'grid: for iy in 0..ny {
        for ix in 0..nx {
            if !ctx.alive() || out.len() >= max * 2 {
                break 'grid;
            }
            let px = x + w * (ix as f64 + 0.5) / nx as f64;
            let py = y + h * (iy as f64 + 0.5) / ny as f64;
            let mut hit = sys.element_at(&ctx, px, py);
            if !allow_self && hit.as_ref().and_then(|e| e.pid()) == Some(own) {
                hit = front_app.as_ref().and_then(|a| a.element_at(&ctx, px, py));
            }
            let Some(mut cur) = hit else { continue };
            if !skip_bundles.is_empty() {
                let pid = cur.pid();
                let skip = *excluded.entry(pid).or_insert_with(|| {
                    pid.and_then(|p| crate::apps::app_info(p).bundle).is_none_or(|b| skip_bundles.iter().any(|x| x == &b))
                });
                if skip {
                    continue;
                }
            }
            // The hit and up to 3 ancestors: keep the ones with text; remember a container.
            for level in 0..4 {
                if !seen.insert(&cur) {
                    break;
                }
                let Some(raw) = fetch(&ctx, &keys, &cur) else { break };
                let inside = raw.frame.is_some_and(|f| intersects(f, rect));
                let is_container = CONTAINER_ROLES.contains(&raw.role.as_str());
                if is_container {
                    if level <= 2 && raw.frame.is_some_and(|f| f.2 * f.3 <= 16.0 * w * h + 40_000.0) {
                        containers.push(cur.clone());
                    }
                    break;
                }
                if inside
                    && let Some(info) = to_info(&raw)
                {
                    out.push(info);
                }
                match cur.el(&ctx, &keys.parent) {
                    Some(p) => cur = p,
                    None => break,
                }
            }
        }
    }

    // 2. Walk containers' children whose frames intersect the rect.
    let mut nodes = 0usize;
    let mut stack: Vec<(El, u32)> = containers.into_iter().map(|c| (c, 0)).collect();
    let mut walked = Seen { by_hash: HashMap::new() };
    while let Some((el, depth)) = stack.pop() {
        if !ctx.alive() || nodes >= MAX_WALK_NODES || out.len() >= max * 2 {
            break;
        }
        if !walked.insert(&el) {
            continue;
        }
        nodes += 1;
        let Some(v) = el.attrs(&ctx, &keys.frame_walk, 5) else { continue };
        let role = v[0].as_ref().and_then(|c| c.string()).unwrap_or_default();
        let subrole = v[1].as_ref().and_then(|c| c.string());
        let frame = frame_of(v[2].as_ref(), v[3].as_ref());
        if depth > 0 && frame.is_some_and(|f| !intersects(f, rect)) {
            continue;
        }
        if depth > 0 && !CONTAINER_ROLES.contains(&role.as_str()) && seen.insert(&el)
            && let Some(info) = fetch(&ctx, &keys, &el).as_ref().and_then(to_info)
            && info.frame.2 > 0.0
            && intersects(info.frame, rect)
        {
            out.push(info);
        }
        if is_secure_role(Some(&role), subrole.as_deref()) || depth >= 12 || role == "AXStaticText" {
            continue;
        }
        if let Some(children) = v[4].as_ref() {
            for c in children.array_items(300).into_iter().rev() {
            if let Some(child) = El::from_cf(c) {
                stack.push((child, depth + 1));
            }
        }
        }
    }

    dedupe_and_sort(out, max)
}

/// Drop repeats (same text) and static text that only repeats a link/button label.
fn dedupe_and_sort(mut v: Vec<ElementInfo>, max: usize) -> Vec<ElementInfo> {
    v.sort_by(|a, b| a.frame.1.total_cmp(&b.frame.1).then(a.frame.0.total_cmp(&b.frame.0)));
    let labelled: Vec<(String, Rect)> =
        v.iter().filter(|e| e.role != "text" && !e.label.is_empty()).map(|e| (e.label.clone(), e.frame)).collect();
    let mut keys: Vec<(String, String, Option<String>, Option<String>)> = Vec::new();
    let mut out = Vec::new();
    for e in v {
        if e.role == "text" && labelled.iter().any(|(l, f)| l.contains(&e.label) && intersects(*f, e.frame)) {
            continue;
        }
        let k = (e.role.clone(), e.label.clone(), e.value.clone(), e.url.clone());
        if keys.contains(&k) {
            continue;
        }
        keys.push(k);
        out.push(e);
        if out.len() >= max {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(role: &str, label: &str, frame: Rect) -> ElementInfo {
        ElementInfo { role: role.into(), label: label.into(), value: None, url: None, frame }
    }

    #[test]
    fn dedupes_link_text_and_sorts() {
        let v = vec![
            info("text", "More information...", (10.0, 50.0, 100.0, 14.0)),
            info("link", "More information...", (10.0, 50.0, 100.0, 14.0)),
            info("heading", "Example Domain", (10.0, 10.0, 200.0, 30.0)),
            info("heading", "Example Domain", (10.0, 10.0, 200.0, 30.0)),
        ];
        let out = dedupe_and_sort(v, 10);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].label, "Example Domain");
        assert_eq!(out[1].role, "link");
        assert_eq!(dedupe_and_sort(out, 1).len(), 1);
    }

    #[test]
    fn rect_math_and_roles() {
        assert!(intersects((0.0, 0.0, 10.0, 10.0), (5.0, 5.0, 10.0, 10.0)));
        assert!(!intersects((0.0, 0.0, 10.0, 10.0), (10.0, 0.0, 10.0, 10.0)));
        assert_eq!(role_noun("AXLink", None), "link");
        assert_eq!(role_noun("AXDisclosureTriangle", Some("disclosure triangle")), "disclosure triangle");
        assert_eq!(role_noun("AXFoo", None), "foo");
    }

    #[test]
    fn bad_rects_are_empty() {
        assert!(elements_in_rect((0.0, 0.0, 0.0, 10.0), 10).is_empty());
        assert!(elements_in_rect((f64::NAN, 0.0, 10.0, 10.0), 10).is_empty());
        assert!(elements_in_rect((0.0, 0.0, 10.0, 10.0), 0).is_empty());
    }
}
