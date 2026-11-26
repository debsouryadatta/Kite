//! Clipboard-paste fallback: save every pasteboard item, write our text, post a tagged ⌘V,
//! wait, then put the user's clipboard back if nobody changed it meanwhile.

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::KITE_EVENT_TAG;
use crate::ffi::*;

/// One saved pasteboard item: every (type, data) pair we could read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SavedItem {
    pub types: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub items: Vec<SavedItem>,
    /// False when the pasteboard advertised types but returned no data for any of them
    /// (pasteboard privacy "deny"): restoring would only wipe the clipboard.
    pub readable: bool,
}

/// The pasteboard operations the paste flow needs; the real one is NSPasteboard, tests use a fake.
pub(crate) trait Pasteboard {
    fn change_count(&self) -> i64;
    fn snapshot(&self) -> Snapshot;
    /// Replace the contents with `text` as one plain-string item. Returns the change count
    /// right after our write.
    fn write_text(&self, text: &str) -> Result<i64>;
    /// Replace the contents with the saved items (an empty snapshot just clears).
    fn restore(&self, snap: &Snapshot) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Restore {
    /// The previous clipboard is back.
    Restored,
    /// Someone wrote to the clipboard after us; we left their content alone.
    SkippedChanged,
    /// The previous clipboard couldn't be read (pasteboard privacy); our text stays on it.
    SkippedUnreadable,
    /// Writing the saved items back failed (logged).
    Failed,
    /// The target never showed the pasted text (we could watch its field and it didn't change),
    /// so the dictated text stays on the clipboard: restoring now could let a slow app paste
    /// the user's *previous* clipboard instead. The user can paste it with ⌘V.
    KeptUnconfirmed,
}

/// Wait for the target field to take the paste. `confirm()` → `Some(true)` once the field
/// changed, `Some(false)` while it hasn't, `None` if the field can't be watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasteSeen {
    Confirmed,
    Unobservable,
    NotSeen,
}

/// After a confirmed change, give the app a moment to finish reading the pasteboard.
const CONFIRM_GRACE: Duration = Duration::from_millis(150);
const CONFIRM_POLL: Duration = Duration::from_millis(30);

pub(crate) fn wait_for_paste(wait: Duration, mut confirm: impl FnMut() -> Option<bool>) -> PasteSeen {
    let start = std::time::Instant::now();
    loop {
        match confirm() {
            Some(true) => {
                std::thread::sleep(CONFIRM_GRACE.min(wait));
                return PasteSeen::Confirmed;
            }
            None => {
                std::thread::sleep(wait.saturating_sub(start.elapsed()));
                return PasteSeen::Unobservable;
            }
            Some(false) if start.elapsed() >= wait => return PasteSeen::NotSeen,
            Some(false) => std::thread::sleep(CONFIRM_POLL.min(wait.saturating_sub(start.elapsed()))),
        }
    }
}

/// The whole paste dance, independent of the real pasteboard and keyboard. `wait` is the longest
/// we wait for the target to take the paste (see [`wait_for_paste`]).
pub(crate) fn paste_with_restore<P: Pasteboard>(
    pb: &P,
    text: &str,
    wait: Duration,
    send_paste: impl FnOnce() -> Result<()>,
    confirm: impl FnMut() -> Option<bool>,
) -> Result<Restore> {
    let saved = pb.snapshot();
    let ours = match pb.write_text(text) {
        Ok(c) => c,
        Err(e) => {
            // write_text may have cleared the board already; put things back.
            if saved.readable {
                let _ = pb.restore(&saved);
            }
            return Err(e.context("writing text to the pasteboard"));
        }
    };
    let sent = send_paste();
    let seen = if sent.is_ok() { wait_for_paste(wait, confirm) } else { PasteSeen::Unobservable };
    let outcome = if seen == PasteSeen::NotSeen && pb.change_count() == ours { Restore::KeptUnconfirmed } else { finish(pb, &saved, ours) };
    sent.map(|_| outcome)
}

fn finish<P: Pasteboard>(pb: &P, saved: &Snapshot, ours: i64) -> Restore {
    if pb.change_count() != ours {
        return Restore::SkippedChanged;
    }
    if !saved.readable {
        return Restore::SkippedUnreadable;
    }
    match pb.restore(saved) {
        Ok(()) => Restore::Restored,
        Err(e) => {
            tracing::warn!(error = %e, "restoring the clipboard failed");
            Restore::Failed
        }
    }
}

// ---- NSPasteboard ---------------------------------------------------------------------------

pub(crate) mod system {
    use super::*;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSData, NSString};

    /// Markers from nspasteboard.org so clipboard managers don't record dictated text.
    const MARKERS: [&str; 2] = ["org.nspasteboard.TransientType", "org.nspasteboard.AutoGeneratedType"];

    pub(crate) struct SystemPasteboard(Retained<NSPasteboard>);

    impl SystemPasteboard {
        pub(crate) fn general() -> Self {
            Self(NSPasteboard::generalPasteboard())
        }

        fn write_items(&self, items: Vec<Retained<NSPasteboardItem>>) -> bool {
            let objs: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
                items.into_iter().map(ProtocolObject::from_retained).collect();
            self.0.writeObjects(&NSArray::from_retained_slice(&objs))
        }
    }

    impl Pasteboard for SystemPasteboard {
        fn change_count(&self) -> i64 {
            self.0.changeCount() as i64
        }

        fn snapshot(&self) -> Snapshot {
            autoreleasepool(|_| {
                let mut snap = Snapshot { items: Vec::new(), readable: true };
                let mut advertised = 0usize;
                if let Some(items) = self.0.pasteboardItems() {
                    for item in items.iter() {
                        let mut saved = SavedItem::default();
                        for ty in item.types().iter() {
                            advertised += 1;
                            if let Some(data) = item.dataForType(&ty) {
                                saved.types.push((ty.to_string(), data.to_vec()));
                            }
                        }
                        if !saved.types.is_empty() {
                            snap.items.push(saved);
                        }
                    }
                }
                snap.readable = advertised == 0 || !snap.items.is_empty();
                snap
            })
        }

        fn write_text(&self, text: &str) -> Result<i64> {
            autoreleasepool(|_| {
                let item = NSPasteboardItem::new();
                // SAFETY: an AppKit-provided constant NSString.
                let string_type = unsafe { NSPasteboardTypeString };
                if !item.setString_forType(&NSString::from_str(text), string_type) {
                    bail!("NSPasteboardItem refused the string");
                }
                let empty = NSData::new();
                for m in MARKERS {
                    item.setData_forType(&empty, &NSString::from_str(m));
                }
                self.0.clearContents();
                if !self.write_items(vec![item]) {
                    bail!("NSPasteboard writeObjects failed");
                }
                Ok(self.change_count())
            })
        }

        fn restore(&self, snap: &Snapshot) -> Result<()> {
            autoreleasepool(|_| {
                self.0.clearContents();
                if snap.items.is_empty() {
                    return Ok(());
                }
                let items: Vec<Retained<NSPasteboardItem>> = snap
                    .items
                    .iter()
                    .map(|saved| {
                        let item = NSPasteboardItem::new();
                        for (ty, data) in &saved.types {
                            item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(ty));
                        }
                        item
                    })
                    .collect();
                if self.write_items(items) { Ok(()) } else { bail!("NSPasteboard writeObjects failed") }
            })
        }
    }

    /// `NSPasteboard.accessBehavior` (macOS 15.4+): 0 default(ask), 1 ask, 2 always allow,
    /// 3 always deny. `None` on older systems.
    pub(crate) fn access_behavior() -> Option<isize> {
        use objc2::sel;
        use objc2_foundation::NSObjectProtocol;
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            pb.respondsToSelector(sel!(accessBehavior)).then(|| pb.accessBehavior().0)
        })
    }

    /// Plain-text contents of the general pasteboard (probe/test helper).
    pub(crate) fn read_string() -> Option<String> {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            // SAFETY: an AppKit-provided constant NSString.
            pb.stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string())
        })
    }

    /// Replace the general pasteboard with one plain string (probe/test helper).
    pub(crate) fn write_string(s: &str) -> bool {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            // SAFETY: an AppKit-provided constant NSString.
            pb.setString_forType(&NSString::from_str(s), unsafe { NSPasteboardTypeString })
        })
    }
}

// ---- ⌘V ---------------------------------------------------------------------------------------

/// Post ⌘V as four tagged key events at the HID tap.
pub(crate) fn post_cmd_v() -> Result<()> {
    if !unsafe { CGPreflightPostEventAccess() } {
        bail!("Kite can't post keyboard events: allow it under Privacy & Security → Accessibility");
    }
    let v = v_keycode();
    let cmd = kCGEventFlagMaskCommand | NX_DEVICELCMDKEYMASK;
    // A null source is allowed; we still release a non-null one.
    let src = unsafe { CGEventSourceCreate(kCGEventSourceStateCombinedSessionState) };
    let steps: [(u16, bool, u64); 4] = [(kVK_Command, true, cmd), (v, true, cmd), (v, false, cmd), (kVK_Command, false, 0)];
    let mut result = Ok(());
    for (key, down, flags) in steps {
        let ev = unsafe { CGEventCreateKeyboardEvent(src, key, down) };
        if ev.is_null() {
            result = Err(anyhow::anyhow!("CGEventCreateKeyboardEvent failed"));
            // Never leave ⌘ logically held: still send the remaining key-ups.
            continue;
        }
        unsafe {
            CGEventSetFlags(ev, flags);
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, KITE_EVENT_TAG);
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev as CFTypeRef);
        }
        std::thread::sleep(Duration::from_millis(6));
    }
    if !src.is_null() {
        unsafe { CFRelease(src as CFTypeRef) };
    }
    result.context("posting ⌘V")
}

/// Virtual key code that types "v" with ⌘ held on the current layout (Dvorak, AZERTY…).
/// Text Input Sources must be read on the main thread, so off-main we hop there and wait
/// briefly; if the main queue isn't serviced in time we fall back to ANSI V.
pub(crate) fn v_keycode() -> u16 {
    if unsafe { pthread_main_np() } != 0 {
        return lookup_v_keycode().unwrap_or(kVK_ANSI_V);
    }
    extern "C" fn work(ctx: *mut c_void) {
        // SAFETY: ctx is the Box we leaked below; reclaimed exactly once here.
        let tx = unsafe { Box::from_raw(ctx as *mut mpsc::Sender<Option<u16>>) };
        let _ = tx.send(lookup_v_keycode());
    }
    let (tx, rx) = mpsc::channel::<Option<u16>>();
    let ctx = Box::into_raw(Box::new(tx)) as *mut c_void;
    // SAFETY: the main queue is a valid global; `work` takes ownership of ctx.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, ctx, work) };
    rx.recv_timeout(Duration::from_millis(250)).ok().flatten().unwrap_or(kVK_ANSI_V)
}

fn lookup_v_keycode() -> Option<u16> {
    unsafe {
        let src = Cf::owned(TISCopyCurrentKeyboardLayoutInputSource())
            .filter(|s| !TISGetInputSourceProperty(s.as_ptr(), kTISPropertyUnicodeKeyLayoutData).is_null())
            .or_else(|| Cf::owned(TISCopyCurrentASCIICapableKeyboardLayoutInputSource()))?;
        v_keycode_in(&src)
    }
}

/// Main thread only. Key code for ⌘V in the installed layout `id` (e.g.
/// "com.apple.keylayout.Dvorak"); for the probe's layout check.
pub(crate) fn v_keycode_for_layout(id: &str) -> Option<u16> {
    unsafe {
        let key = kTISPropertyInputSourceID;
        let val = Cf::str(id)?;
        let filter = Cf::owned(CFDictionaryCreate(
            std::ptr::null(),
            &key,
            &val.as_ptr(),
            1,
            kCFTypeDictionaryKeyCallBacks.as_ptr() as *const c_void,
            kCFTypeDictionaryValueCallBacks.as_ptr() as *const c_void,
        ))?;
        let list = Cf::owned(TISCreateInputSourceList(filter.as_ptr(), 1))?;
        if CFArrayGetCount(list.as_ptr()) < 1 {
            return None;
        }
        let src = Cf::retained(CFArrayGetValueAtIndex(list.as_ptr(), 0))?;
        v_keycode_in(&src)
    }
}

/// Scan key codes 0..128 of a keyboard-layout input source for the one that gives "v" with ⌘.
fn v_keycode_in(src: &Cf) -> Option<u16> {
    unsafe {
        let data = TISGetInputSourceProperty(src.as_ptr(), kTISPropertyUnicodeKeyLayoutData);
        if data.is_null() || CFDataGetLength(data) <= 0 {
            return None;
        }
        let layout = CFDataGetBytePtr(data) as *const c_void;
        let kbd = LMGetKbdType() as u32;
        const CMD_MOD: u32 = (1 << 8) >> 8; // (cmdKey >> 8) & 0xFF
        const KEY_DOWN: u16 = 0; // kUCKeyActionDown
        const NO_DEAD_KEYS: u32 = 1; // kUCKeyTranslateNoDeadKeysMask
        for code in 0u16..128 {
            let mut dead = 0u32;
            let mut len = 0usize;
            let mut buf = [0u16; 4];
            let st = UCKeyTranslate(layout, code, KEY_DOWN, CMD_MOD, kbd, NO_DEAD_KEYS, &mut dead, buf.len(), &mut len, buf.as_mut_ptr());
            if st == 0 && len == 1 && (buf[0] == u16::from(b'v') || buf[0] == u16::from(b'V')) {
                return Some(code);
            }
        }
        None
    }
}

// ---- does Option type characters on this layout? (dictation key safety) --------------------

/// ASCII symbols people type every day. On many layouts (German, French, Nordic, Polish, UK
/// `#` …) some of these need ⌥ (AltGr), so holding Right ⌥ is ordinary typing there.
const EVERYDAY_SYMBOLS: &[char] = &['@', '#', '[', ']', '{', '}', '|', '\\', '~'];

/// UCKeyTranslate modifier states: (EventModifiers >> 8) & 0xFF.
const MOD_NONE: u32 = 0;
const MOD_SHIFT: u32 = 2;
const MOD_OPTION: u32 = 8;
const MOD_OPTION_SHIFT: u32 = 10;

/// Does some everyday symbol need ⌥ on this layout (it isn't on any key alone or with ⇧, but is
/// with ⌥ or ⌥⇧)? `translate(code, mods)` gives the character a key types.
pub(crate) fn option_needed_for_symbols(translate: impl Fn(u16, u32) -> Option<char>) -> bool {
    let reach = |mods: &[u32]| -> Vec<char> { (0u16..128).flat_map(|c| mods.iter().map(move |m| (c, *m))).filter_map(|(c, m)| translate(c, m)).collect() };
    let plain = reach(&[MOD_NONE, MOD_SHIFT]);
    let with_opt = reach(&[MOD_OPTION, MOD_OPTION_SHIFT]);
    EVERYDAY_SYMBOLS.iter().any(|s| !plain.contains(s) && with_opt.contains(s))
}

fn translate_in(src: &Cf, code: u16, mods: u32) -> Option<char> {
    unsafe {
        let data = TISGetInputSourceProperty(src.as_ptr(), kTISPropertyUnicodeKeyLayoutData);
        if data.is_null() || CFDataGetLength(data) <= 0 {
            return None;
        }
        let layout = CFDataGetBytePtr(data) as *const c_void;
        let kbd = LMGetKbdType() as u32;
        let mut dead = 0u32;
        let mut len = 0usize;
        let mut buf = [0u16; 4];
        let st = UCKeyTranslate(layout, code, 0, mods, kbd, 1, &mut dead, buf.len(), &mut len, buf.as_mut_ptr());
        if st != 0 || len != 1 {
            return None;
        }
        char::from_u32(buf[0] as u32)
    }
}

fn lookup_option_needed() -> Option<bool> {
    unsafe {
        let src = Cf::owned(TISCopyCurrentKeyboardLayoutInputSource())
            .filter(|s| !TISGetInputSourceProperty(s.as_ptr(), kTISPropertyUnicodeKeyLayoutData).is_null())?;
        Some(option_needed_for_symbols(|c, m| translate_in(&src, c, m)))
    }
}

/// Does the current keyboard layout need ⌥ for everyday symbols (`@`, `[`, `{`, `|`, `\`,
/// `#` …)? Then Right ⌥ is AltGr and must not start dictation. `None` if the layout can't be
/// read in time (Text Input Sources are main-thread only; off-main we hop there and wait).
pub(crate) fn option_needed_for_symbols_now() -> Option<bool> {
    if unsafe { pthread_main_np() } != 0 {
        return lookup_option_needed();
    }
    extern "C" fn work(ctx: *mut c_void) {
        // SAFETY: ctx is the Box we leaked below; reclaimed exactly once here.
        let tx = unsafe { Box::from_raw(ctx as *mut mpsc::Sender<Option<bool>>) };
        let _ = tx.send(lookup_option_needed());
    }
    let (tx, rx) = mpsc::channel::<Option<bool>>();
    let ctx = Box::into_raw(Box::new(tx)) as *mut c_void;
    // SAFETY: the main queue is a valid global; `work` takes ownership of ctx.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, ctx, work) };
    rx.recv_timeout(Duration::from_millis(250)).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Fake {
        count: Cell<i64>,
        items: RefCell<Vec<SavedItem>>,
        unreadable: bool,
        fail_write: bool,
        fail_restore: bool,
    }

    impl Fake {
        fn with(items: Vec<SavedItem>) -> Self {
            Self { items: RefCell::new(items), count: Cell::new(7), ..Default::default() }
        }
        fn bump(&self) {
            self.count.set(self.count.get() + 1);
        }
        fn text(&self) -> Option<String> {
            self.items.borrow().first().and_then(|i| {
                i.types.iter().find(|(t, _)| t == "public.utf8-plain-text").map(|(_, d)| String::from_utf8(d.clone()).unwrap())
            })
        }
    }

    impl Pasteboard for Fake {
        fn change_count(&self) -> i64 {
            self.count.get()
        }
        fn snapshot(&self) -> Snapshot {
            if self.unreadable {
                return Snapshot { items: vec![], readable: false };
            }
            Snapshot { items: self.items.borrow().clone(), readable: true }
        }
        fn write_text(&self, text: &str) -> Result<i64> {
            self.bump();
            self.items.borrow_mut().clear();
            if self.fail_write {
                bail!("nope");
            }
            self.items.borrow_mut().push(item("public.utf8-plain-text", text));
            Ok(self.count.get())
        }
        fn restore(&self, snap: &Snapshot) -> Result<()> {
            self.bump();
            if self.fail_restore {
                bail!("nope");
            }
            *self.items.borrow_mut() = snap.items.clone();
            Ok(())
        }
    }

    fn item(ty: &str, s: &str) -> SavedItem {
        SavedItem { types: vec![(ty.to_string(), s.as_bytes().to_vec())] }
    }

    fn user_items() -> Vec<SavedItem> {
        vec![
            SavedItem {
                types: vec![
                    ("public.utf8-plain-text".into(), b"hello".to_vec()),
                    ("public.html".into(), b"<b>hello</b>".to_vec()),
                ],
            },
            item("public.png", "\u{89}PNG"),
        ]
    }

    /// A tiny fake layout: (code, mods) → char.
    fn layout(keys: &[(u16, u32, char)]) -> impl Fn(u16, u32) -> Option<char> + '_ {
        move |c, m| keys.iter().find(|(kc, km, _)| *kc == c && *km == m).map(|k| k.2)
    }

    #[test]
    fn altgr_layouts_are_detected() {
        // US-like: every everyday symbol is plain or shifted; ⌥ only gives extras (å, ∫ …).
        let us = [(19, MOD_SHIFT, '@'), (20, MOD_SHIFT, '#'), (33, MOD_NONE, '['), (30, MOD_NONE, ']'), (33, MOD_SHIFT, '{'), (30, MOD_SHIFT, '}'),
                  (42, MOD_NONE, '\\'), (42, MOD_SHIFT, '|'), (50, MOD_SHIFT, '~'), (0, MOD_OPTION, 'å')];
        assert!(!option_needed_for_symbols(layout(&us)));
        // German: @ is ⌥L, [ is ⌥5, { is ⌥8, | is ⌥7 …
        let de = [(37, MOD_OPTION, '@'), (23, MOD_OPTION, '['), (28, MOD_OPTION, '{'), (26, MOD_OPTION, '|'), (42, MOD_NONE, '#')];
        assert!(option_needed_for_symbols(layout(&de)));
        // UK: # is ⌥3.
        let uk = [(20, MOD_OPTION, '#'), (19, MOD_SHIFT, '@')];
        assert!(option_needed_for_symbols(layout(&uk)));
        // A symbol reachable both ways doesn't count.
        let both = [(19, MOD_SHIFT, '@'), (37, MOD_OPTION, '@')];
        assert!(!option_needed_for_symbols(layout(&both)));
    }

    #[test]
    fn waits_for_the_field_before_restoring() {
        // The field changed on the 3rd look: restored.
        let pb = Fake::with(user_items());
        let mut n = 0;
        let r = paste_with_restore(&pb, "dictated", Duration::from_millis(500), || Ok(()), || { n += 1; Some(n >= 3) }).unwrap();
        assert_eq!(r, Restore::Restored);
        assert_eq!(*pb.items.borrow(), user_items());
        // Watchable but never changed: our text stays, the old clipboard is not pasted by a slow app.
        let pb = Fake::with(user_items());
        let t = std::time::Instant::now();
        let r = paste_with_restore(&pb, "dictated", Duration::from_millis(120), || Ok(()), || Some(false)).unwrap();
        assert_eq!(r, Restore::KeptUnconfirmed);
        assert_eq!(pb.text().as_deref(), Some("dictated"));
        assert!(t.elapsed() >= Duration::from_millis(120));
        // Not watchable: wait the whole time, then restore.
        let pb = Fake::with(user_items());
        let t = std::time::Instant::now();
        let r = paste_with_restore(&pb, "dictated", Duration::from_millis(80), || Ok(()), || None).unwrap();
        assert_eq!(r, Restore::Restored);
        assert!(t.elapsed() >= Duration::from_millis(80));
        assert_eq!(wait_for_paste(Duration::ZERO, || Some(false)), PasteSeen::NotSeen);
        assert_eq!(wait_for_paste(Duration::from_millis(50), || Some(true)), PasteSeen::Confirmed);
    }

    #[test]
    fn restores_all_items_when_untouched() {
        let pb = Fake::with(user_items());
        let mut seen = None;
        let r = paste_with_restore(&pb, "dictated", Duration::ZERO, || {
            seen = pb.text();
            Ok(())
        }, || None)
        .unwrap();
        assert_eq!(seen.as_deref(), Some("dictated"));
        assert_eq!(r, Restore::Restored);
        assert_eq!(*pb.items.borrow(), user_items());
    }

    #[test]
    fn skips_restore_when_clipboard_changed() {
        let pb = Fake::with(user_items());
        let r = paste_with_restore(&pb, "dictated", Duration::ZERO, || {
            // The user copies something while we wait.
            pb.bump();
            *pb.items.borrow_mut() = vec![item("public.utf8-plain-text", "new copy")];
            Ok(())
        }, || None)
        .unwrap();
        assert_eq!(r, Restore::SkippedChanged);
        assert_eq!(pb.text().as_deref(), Some("new copy"));
    }

    #[test]
    fn empty_clipboard_is_cleared_again() {
        let pb = Fake::with(vec![]);
        let r = paste_with_restore(&pb, "x", Duration::ZERO, || Ok(()), || None).unwrap();
        assert_eq!(r, Restore::Restored);
        assert!(pb.items.borrow().is_empty());
    }

    #[test]
    fn unreadable_clipboard_keeps_our_text() {
        let pb = Fake { unreadable: true, ..Fake::with(user_items()) };
        let r = paste_with_restore(&pb, "dictated", Duration::ZERO, || Ok(()), || None).unwrap();
        assert_eq!(r, Restore::SkippedUnreadable);
        assert_eq!(pb.text().as_deref(), Some("dictated"));
    }

    #[test]
    fn paste_error_still_restores() {
        let pb = Fake::with(user_items());
        let r = paste_with_restore(&pb, "dictated", Duration::ZERO, || bail!("no events"), || None);
        assert!(r.is_err());
        assert_eq!(*pb.items.borrow(), user_items());
    }

    #[test]
    fn write_error_restores_and_errs() {
        let pb = Fake { fail_write: true, ..Fake::with(user_items()) };
        let mut called = false;
        let r = paste_with_restore(&pb, "dictated", Duration::ZERO, || {
            called = true;
            Ok(())
        }, || None);
        assert!(r.is_err());
        assert!(!called, "must not paste when the write failed");
        assert_eq!(*pb.items.borrow(), user_items());
    }

    #[test]
    fn restore_failure_is_reported() {
        let pb = Fake { fail_restore: true, ..Fake::with(user_items()) };
        let r = paste_with_restore(&pb, "dictated", Duration::ZERO, || Ok(()), || None).unwrap();
        assert_eq!(r, Restore::Failed);
    }
}
