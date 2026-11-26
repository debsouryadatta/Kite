//! Focused element: secure-field check, selected text and the text around the cursor.

use std::time::Duration;

use serde::Serialize;

use crate::cf::{CFRange, Ctx, El, Keys, ax_range_value, ax_trusted, is_secure_role, secure_event_input};

/// How much text to take on each side of the selection/caret (chars, roughly).
const AROUND: usize = 300;
const MAX_SELECTION: usize = 8000;
/// Only fall back to reading the whole AXValue when the field is at most this long.
const MAX_VALUE_FALLBACK: usize = 200_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Selection {
    /// Selected text (may be empty when there is only a caret).
    pub text: String,
    /// Up to ~300 chars before the selection/caret.
    pub before: String,
    /// Up to ~300 chars after it.
    pub after: String,
    /// Focus is in a password/secure field: all text fields above are empty.
    pub secure: bool,
}

/// Role and subrole of an element, one IPC.
pub(crate) fn role_of(ctx: &Ctx, keys: &Keys, el: &El) -> (Option<String>, Option<String>) {
    match el.attrs(ctx, &keys.role_sub, 2) {
        Some(v) => (v[0].as_ref().and_then(|c| c.string()), v[1].as_ref().and_then(|c| c.string())),
        None => (None, None),
    }
}

/// Some(true/false) when AX could tell; None when it couldn't read the role.
pub(crate) fn is_secure(ctx: &Ctx, keys: &Keys, el: &El) -> Option<bool> {
    let (role, sub) = role_of(ctx, keys, el);
    if role.is_none() && sub.is_none() {
        return None;
    }
    Some(is_secure_role(role.as_deref(), sub.as_deref()))
}

/// Secure decision: trust AX when it answers; otherwise fall back to the system-wide
/// "secure event input" flag (set while any password field has keyboard focus).
pub(crate) fn decide_secure(ax: Option<bool>) -> bool {
    ax.unwrap_or_else(secure_event_input)
}

fn string_for_range(ctx: &Ctx, keys: &Keys, el: &El, start: usize, len: usize) -> Option<String> {
    if len == 0 {
        return Some(String::new());
    }
    let r = ax_range_value(CFRange { location: start as isize, length: len as isize })?;
    el.param(ctx, &keys.string_for_range, &r)?.string()
}

/// Selection plus surrounding text of a (non-secure) focused element.
pub(crate) fn selection(ctx: &Ctx, keys: &Keys, el: &El) -> Option<Selection> {
    let text = el.attr(ctx, &keys.selected_text).and_then(|c| c.string_slice(0, MAX_SELECTION)).unwrap_or_default();
    let mut before = String::new();
    let mut after = String::new();
    if let Some(r) = el.attr(ctx, &keys.selected_range).and_then(|c| c.ax_range())
        && r.location >= 0 && r.length >= 0
    {
        let start = r.location as usize;
        let end = start.saturating_add(r.length as usize);
        let total = el.attr(ctx, &keys.n_chars).and_then(|c| c.as_i64()).map(|n| n.max(0) as usize);
        let bs = start.saturating_sub(AROUND);
        let b = string_for_range(ctx, keys, el, bs, start - bs);
        let a = total.and_then(|n| string_for_range(ctx, keys, el, end.min(n), AROUND.min(n.saturating_sub(end))));
        match (b, a) {
            (Some(b), Some(a)) => {
                before = b;
                after = a;
            }
            (b, a) => {
                // AXStringForRange unsupported or partial: slice AXValue if it's small enough.
                let small = total.is_none_or(|n| n <= MAX_VALUE_FALLBACK);
                let value = if small { el.attr(ctx, &keys.value).filter(|v| v.is_string()) } else { None };
                match value {
                    Some(v) if v.str_len().unwrap_or(0) <= MAX_VALUE_FALLBACK => {
                        before = b.unwrap_or_else(|| v.string_slice(bs, start - bs).unwrap_or_default());
                        after = a.unwrap_or_else(|| v.string_slice(end, AROUND).unwrap_or_default());
                    }
                    _ => {
                        before = b.unwrap_or_default();
                        after = a.unwrap_or_default();
                    }
                }
            }
        }
    }
    if text.is_empty() && before.trim().is_empty() && after.trim().is_empty() {
        return None;
    }
    Some(Selection { text, before, after, secure: false })
}

/// Is keyboard focus in a password/secure text field right now? Checks the system-wide
/// focused element through AX (≤ ~120 ms), falling back to `IsSecureEventInputEnabled`.
pub fn secure_field_focused() -> bool {
    if !ax_trusted() {
        return secure_event_input();
    }
    let ctx = Ctx::new(Duration::from_millis(120), 0.1);
    let (Some(keys), Some(sys)) = (Keys::new(), El::system_wide()) else {
        return secure_event_input();
    };
    let ax = sys.el(&ctx, &keys.focused_ui).and_then(|el| is_secure(&ctx, &keys, &el));
    decide_secure(ax)
}
