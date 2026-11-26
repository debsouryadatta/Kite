//! Accessibility side: the focused element, secure-field detection and AX text insertion.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use crate::ffi::*;

/// Messaging timeout for calls on the focused element (the system default is 6 s).
const ELEMENT_TIMEOUT_S: f32 = 0.75;
/// How long we wait for an app to apply an AX edit before calling it "ignored".
const VERIFY_WINDOW: Duration = Duration::from_millis(200);
const VERIFY_STEP: Duration = Duration::from_millis(15);

pub(crate) fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Copy an attribute value (+1). `None` on any AX error or a null value.
fn copy_attr(el: &Cf, name: &str) -> Option<Cf> {
    let key = Cf::str(name)?;
    let mut out: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el.as_ptr(), key.as_ptr(), &mut out) };
    if err == kAXErrorSuccess { Cf::owned(out) } else { None }
}

fn attr_string(el: &Cf, name: &str) -> Option<String> {
    copy_attr(el, name).and_then(|v| cfstring_to_string(v.as_ptr()))
}

fn attr_i64(el: &Cf, name: &str) -> Option<i64> {
    copy_attr(el, name).and_then(|v| cfnumber_to_i64(v.as_ptr()))
}

fn attr_range(el: &Cf, name: &str) -> Option<CFRange> {
    let v = copy_attr(el, name)?;
    if !is_type(v.as_ptr(), unsafe { AXValueGetTypeID() }) {
        return None;
    }
    let mut r = CFRange::default();
    let ok = unsafe { AXValueGetValue(v.as_ptr(), kAXValueCFRangeType, &mut r as *mut CFRange as *mut c_void) };
    (ok != 0).then_some(r)
}

fn settable(el: &Cf, name: &str) -> bool {
    let Some(key) = Cf::str(name) else { return false };
    let mut out: u8 = 0;
    let err = unsafe { AXUIElementIsAttributeSettable(el.as_ptr(), key.as_ptr(), &mut out) };
    err == kAXErrorSuccess && out != 0
}

/// The system-wide focused UI element, with a short messaging timeout set on it. Falls back to
/// asking the frontmost app directly (with a short timeout) when the system-wide query fails.
pub(crate) fn focused_element() -> Option<Cf> {
    if !trusted() {
        return None;
    }
    let sys = Cf::owned(unsafe { AXUIElementCreateSystemWide() })?;
    let el = copy_attr(&sys, "AXFocusedUIElement").or_else(|| {
        let pid = crate::front_pid()?;
        let app = Cf::owned(unsafe { AXUIElementCreateApplication(pid) })?;
        unsafe { AXUIElementSetMessagingTimeout(app.as_ptr(), ELEMENT_TIMEOUT_S) };
        copy_attr(&app, "AXFocusedUIElement")
    })?;
    unsafe { AXUIElementSetMessagingTimeout(el.as_ptr(), ELEMENT_TIMEOUT_S) };
    Some(el)
}

/// Role/subrole check: `AXSecureTextField` on either.
pub(crate) fn element_is_secure(el: &Cf) -> bool {
    is_secure_role(attr_string(el, "AXRole").as_deref(), attr_string(el, "AXSubrole").as_deref())
}

pub(crate) fn is_secure_role(role: Option<&str>, subrole: Option<&str>) -> bool {
    role == Some("AXSecureTextField") || subrole == Some("AXSecureTextField")
}

/// `kCGSSessionSecureInputPID` from the session dictionary. Observed on macOS 27: when a
/// background process enables secure input, WindowServer reports the *frontmost* app's pid,
/// so treat it as "the app secure input applies to", not "who enabled it".
pub(crate) fn secure_input_owner_pid() -> Option<i32> {
    let dict = Cf::owned(unsafe { CGSessionCopyCurrentDictionary() })?;
    let key = Cf::str("kCGSSessionSecureInputPID")?;
    cfnumber_to_i64(dict_get(dict.as_ptr(), key.as_ptr())).map(|p| p as i32).filter(|p| *p > 0)
}

pub(crate) fn secure_input_enabled() -> bool {
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// Secure Event Input says "a password is being typed" for `pid` (or for an unknown owner).
pub(crate) fn secure_input_blocks(pid: Option<i32>) -> bool {
    if !secure_input_enabled() {
        return false;
    }
    match (secure_input_owner_pid(), pid) {
        (Some(owner), Some(pid)) => owner == pid,
        // Can't tell who holds it: be safe.
        _ => true,
    }
}

/// What we saw about the focused element, used by `insert_text`.
pub(crate) enum Focus {
    /// No element (AX untrusted, nothing focused, or the app exposes nothing).
    Unknown,
    Secure,
    Element(Cf),
}

pub(crate) fn focus() -> Focus {
    match focused_element() {
        None => Focus::Unknown,
        Some(el) if element_is_secure(&el) => Focus::Secure,
        Some(el) => Focus::Element(el),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Snap {
    chars: Option<i64>,
    sel: Option<CFRange>,
    value_len: Option<i64>,
}

impl Snap {
    fn observable(&self) -> bool {
        self.chars.is_some() || self.sel.is_some() || self.value_len.is_some()
    }
    /// A field changed that we could read both times (a transient read failure is not a change).
    fn changed_from(&self, before: &Snap) -> bool {
        fn diff<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> bool {
            matches!((a, b), (Some(a), Some(b)) if a != b)
        }
        diff(&self.chars, &before.chars) || diff(&self.sel, &before.sel) || diff(&self.value_len, &before.value_len)
    }
}

fn snap(el: &Cf, read_value: bool) -> Snap {
    let chars = attr_i64(el, "AXNumberOfCharacters");
    let sel = attr_range(el, "AXSelectedTextRange");
    // Reading the whole value crosses the process boundary; only do it when the cheap
    // character count is missing.
    let value_len = if read_value && chars.is_none() {
        copy_attr(el, "AXValue").and_then(|v| {
            is_type(v.as_ptr(), unsafe { CFStringGetTypeID() }).then(|| unsafe { CFStringGetLength(v.as_ptr()) } as i64)
        })
    } else {
        None
    };
    Snap { chars, sel, value_len }
}

/// Watches a field for any change (character count, selection or value length): how the paste
/// fallback knows the target took the text before it restores the clipboard.
pub(crate) struct ChangeWatch {
    el: Cf,
    before: Snap,
}

impl ChangeWatch {
    /// `None` when nothing about the field can be read (then a change can't be confirmed).
    pub(crate) fn new(el: &Cf) -> Option<Self> {
        let before = snap(el, true);
        let el = Cf::retained(el.as_ptr())?;
        before.observable().then_some(Self { el, before })
    }

    pub(crate) fn changed(&self) -> bool {
        snap(&self.el, self.before.value_len.is_some()).changed_from(&self.before)
    }
}

/// Two AX element refs name the same UI element.
pub(crate) fn same_element(a: &Cf, b: &Cf) -> bool {
    unsafe { CFEqual(a.as_ptr(), b.as_ptr()) != 0 }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AxOutcome {
    Inserted,
    /// The element doesn't take AX text edits, or it accepted the call and changed nothing.
    NotApplied(&'static str),
}

/// Try to insert `text` at the caret (replacing the selection) of `el` via AXSelectedText.
pub(crate) fn ax_insert(el: &Cf, text: &str) -> AxOutcome {
    if !settable(el, "AXSelectedText") {
        return AxOutcome::NotApplied("AXSelectedText not settable");
    }
    let Some(value) = Cf::str(text) else { return AxOutcome::NotApplied("bad string") };
    let before = snap(el, true);
    let key = match Cf::str("AXSelectedText") {
        Some(k) => k,
        None => return AxOutcome::NotApplied("bad string"),
    };
    let err = unsafe { AXUIElementSetAttributeValue(el.as_ptr(), key.as_ptr(), value.as_ptr()) };
    if err != kAXErrorSuccess {
        tracing::debug!(err, "AX set AXSelectedText failed");
        return AxOutcome::NotApplied("AX set failed");
    }
    if !before.observable() {
        // Nothing to compare against; the app said yes, so trust it (a paste now could
        // double-insert).
        return AxOutcome::Inserted;
    }
    let start = Instant::now();
    loop {
        if snap(el, before.value_len.is_some()).changed_from(&before) {
            return AxOutcome::Inserted;
        }
        if start.elapsed() >= VERIFY_WINDOW {
            return AxOutcome::NotApplied("app ignored the AX edit");
        }
        std::thread::sleep(VERIFY_STEP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_roles() {
        assert!(is_secure_role(Some("AXTextField"), Some("AXSecureTextField")));
        assert!(is_secure_role(Some("AXSecureTextField"), None));
        assert!(!is_secure_role(Some("AXTextField"), Some("AXSearchField")));
        assert!(!is_secure_role(None, None));
    }

    #[test]
    fn snap_change_detection() {
        let r = |location, length| Some(CFRange { location, length });
        let before = Snap { chars: Some(10), sel: r(4, 2), value_len: None };
        // Text inserted: count and caret move.
        assert!(Snap { chars: Some(13), sel: r(9, 0), value_len: None }.changed_from(&before));
        // Same-length replacement: only the selection collapses.
        assert!(Snap { chars: Some(10), sel: r(6, 0), value_len: None }.changed_from(&before));
        // Ignored edit.
        assert!(!Snap { chars: Some(10), sel: r(4, 2), value_len: None }.changed_from(&before));
        // A transient read failure is not a change.
        assert!(!Snap { chars: None, sel: None, value_len: None }.changed_from(&before));
        assert!(!before.changed_from(&before));
        assert!(!Snap { chars: None, sel: None, value_len: None }.observable());
    }
}
