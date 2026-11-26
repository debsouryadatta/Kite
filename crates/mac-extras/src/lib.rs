//! mac-extras: dictation text insertion, "stay quiet" detection, secure-field check and the
//! login item. See docs/plan/CONTRACTS.md (WS7) and README.md.
//!
//! Everything here is synchronous. `insert_text` and `focused_is_secure` talk to other apps
//! over Accessibility and can take a while if the target app is busy: call them from a
//! blocking thread (`spawn_blocking`). `quiet_state` is a few ms of CoreAudio/WindowServer
//! queries and never waits on another app.

#![cfg(target_os = "macos")]

mod ax;
mod ffi;
pub mod focus;
mod login;
mod paste;
pub mod quiet;
mod windows;

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::Serialize;

pub use focus::FocusRead;
pub use login::LoginItemStatus;
pub use paste::Restore;
pub use quiet::MicUser;
pub use windows::{ScreenWindow, screen_windows, window_at};

/// "KITE" in kCGEventSourceUserData; same value as `drive::KITE_EVENT_TAG`.
pub const KITE_EVENT_TAG: i64 = 0x4B49_5445;

/// The longest wait after ⌘V for the target to take the text before restoring the previous
/// clipboard. When the field can be watched, the restore happens as soon as it changes (plus a
/// short grace); when it can't, after this whole wait. Slow targets (busy Electron apps, remote
/// desktops) read the pasteboard late, and restoring first would paste the *old* clipboard.
pub const DEFAULT_RESTORE_MS: u64 = 1200;

/// How `insert_text` got the text in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "method")]
pub enum InsertMethod {
    /// Set `AXSelectedText` on the focused element (no clipboard use, no key events).
    Accessibility,
    /// Clipboard + tagged ⌘V; `clipboard` says what happened to the user's clipboard.
    Paste { clipboard: Restore },
    /// Empty text: nothing to do.
    Nothing,
}

#[derive(Debug, Clone, Copy)]
pub struct InsertOpts {
    /// Skip the AX attempt and go straight to the clipboard (testing, or apps known to lie).
    pub force_paste: bool,
    /// Wait before restoring the clipboard after ⌘V.
    pub restore_after_ms: u64,
}

impl Default for InsertOpts {
    fn default() -> Self {
        Self { force_paste: false, restore_after_ms: DEFAULT_RESTORE_MS }
    }
}

/// Insert `text` at the caret of the focused field (replacing any selection).
///
/// 1. Secure field (AXSecureTextField) → `Err`, nothing typed.
/// 2. AX: set `AXSelectedText`, then check that the character count / selection actually
///    changed (many Electron and web views accept the call and ignore it).
/// 3. Fallback (refused while Secure Event Input is on): save every pasteboard item, write
///    the text, post ⌘V tagged with [`KITE_EVENT_TAG`], wait ~400 ms, and restore the old
///    clipboard if its change count is still ours.
pub fn insert_text(text: &str) -> Result<InsertMethod> {
    insert_text_with(text, InsertOpts::default())
}

pub fn insert_text_with(text: &str, opts: InsertOpts) -> Result<InsertMethod> {
    if text.is_empty() {
        return Ok(InsertMethod::Nothing);
    }
    let started = Instant::now();
    let mut watch: Option<ax::ChangeWatch> = None;
    match ax::focus() {
        ax::Focus::Secure => bail!("the focused field is a password field; Kite won't type into it"),
        ax::Focus::Element(el) => {
            // A browser password input can look like a plain AXWebArea/AXGroup; Secure Event
            // Input still gives it away (see `focused_is_secure`).
            if ax::secure_input_blocks(front_pid()) {
                bail!("secure input is on (a password field has focus); Kite won't type into it");
            }
            if !opts.force_paste {
                match ax::ax_insert(&el, text) {
                    ax::AxOutcome::Inserted => {
                        tracing::debug!(chars = text.chars().count(), ms = started.elapsed().as_millis() as u64, "inserted via AX");
                        return Ok(InsertMethod::Accessibility);
                    }
                    ax::AxOutcome::NotApplied(why) => tracing::debug!(why, "AX insert not applied; pasting"),
                }
            }
            watch = ax::ChangeWatch::new(&el);
        }
        ax::Focus::Unknown => {}
    }
    // About to paste somewhere AX couldn't (fully) see, e.g. a browser password input whose
    // page exposes no AX tree. Browsers and password prompts turn on Secure Event Input there.
    if ax::secure_input_blocks(front_pid()) {
        bail!("secure input is on (a password field has focus); Kite won't paste into it");
    }
    // Check event permission before touching the user's clipboard.
    if !unsafe { ffi::CGPreflightPostEventAccess() } {
        bail!("Kite can't paste: allow it under System Settings → Privacy & Security → Accessibility");
    }
    let pb = paste::system::SystemPasteboard::general();
    let clipboard =
        paste::paste_with_restore(&pb, text, Duration::from_millis(opts.restore_after_ms), paste::post_cmd_v, || watch.as_ref().map(|w| w.changed()))?;
    tracing::debug!(chars = text.chars().count(), ?clipboard, "inserted via paste");
    Ok(InsertMethod::Paste { clipboard })
}

/// Is keyboard focus in a password field? True when the focused element is an
/// `AXSecureTextField`, *or* Secure Event Input is on for the front app. The second check runs
/// even when AX returns an ordinary-looking element: Chromium/Electron pages often expose only
/// an `AXWebArea` or `AXGroup` for a focused `<input type=password>`, but the browser still
/// turns Secure Event Input on for it.
pub fn focused_is_secure() -> bool {
    let element = match ax::focus() {
        ax::Focus::Secure => Some(true),
        ax::Focus::Element(_) => Some(false),
        ax::Focus::Unknown => None,
    };
    // Only ask WindowServer when the element didn't already say "secure".
    secure_decision(element, || ax::secure_input_blocks(front_pid()))
}

/// `element`: the focused element's own answer (None = AX couldn't see one).
pub(crate) fn secure_decision(element: Option<bool>, secure_input: impl FnOnce() -> bool) -> bool {
    element == Some(true) || secure_input()
}

/// Where keyboard focus is (front app and focused element), to check later that text still goes
/// where it was meant to (dictation: the words go to the app they were spoken for).
pub struct FocusTarget {
    pid: Option<i32>,
    element: Option<ffi::Cf>,
}

impl FocusTarget {
    /// Read it now (AX: call from a blocking thread).
    pub fn now() -> Self {
        let element = match ax::focus() {
            ax::Focus::Element(el) => Some(el),
            _ => ax::focused_element(),
        };
        Self { pid: front_pid(), element }
    }

    pub fn pid(&self) -> Option<i32> {
        self.pid
    }

    /// Is focus still in the same app and (when both reads saw one) the same element?
    pub fn still_focused(&self) -> bool {
        let now = Self::now();
        focus_matches(self.pid, now.pid, match (&self.element, &now.element) {
            (Some(a), Some(b)) => Some(ax::same_element(a, b)),
            _ => None,
        })
    }
}

/// `same_element`: None when either read couldn't see an element (then only the app counts).
pub(crate) fn focus_matches(before: Option<i32>, now: Option<i32>, same_element: Option<bool>) -> bool {
    before.is_some() && before == now && same_element != Some(false)
}

/// Does the current keyboard layout need ⌥ for everyday symbols (`@ # [ ] { } | \ ~`), as
/// German, French, Nordic, Polish and UK layouts do? Then Right ⌥ is how the user types and must
/// not start dictation. `None` if the layout couldn't be read in time.
pub fn option_key_types_symbols() -> Option<bool> {
    paste::option_needed_for_symbols_now()
}

/// Reasons to keep Kite's voice and sounds off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Quiet {
    pub on_call: bool,
    pub screen_sharing: bool,
    pub focus_mode: bool,
}

impl Quiet {
    pub fn any(&self) -> bool {
        self.on_call || self.screen_sharing || self.focus_mode
    }
    /// Short reason for the `quiet {on, reason}` UI event.
    pub fn reason(&self) -> Option<&'static str> {
        if self.on_call {
            Some("on a call")
        } else if self.screen_sharing {
            Some("sharing your screen")
        } else if self.focus_mode {
            Some("Focus is on")
        } else {
            None
        }
    }
}

/// Everything `quiet_state` looked at (for logs, settings diagnostics and the probe).
#[derive(Debug, Clone, Serialize)]
pub struct QuietReport {
    pub quiet: Quiet,
    /// Processes with mic input running (macOS 14+); `None` = per-process API missing and the
    /// device-level fallback was used.
    pub mic_users: Option<Vec<MicUser>>,
    pub default_input_running: bool,
    /// Front app is a known call app (only consulted in the fallback path).
    pub call_app_front: bool,
    /// Owner/title of windows that matched the screen-share heuristic.
    pub share_windows: Vec<String>,
    pub remote_screen_session: bool,
    /// Window titles are only visible with Screen Recording permission.
    pub window_titles_visible: bool,
    #[serde(skip)]
    pub focus: FocusRead,
    pub elapsed_us: u64,
}

/// Should Kite stay quiet? `own_pid` is Kite's pid (excluded from mic users and windows);
/// `own_mic_active` is whether Kite itself is recording (only matters on systems without
/// per-process audio info, where a busy mic could be our own).
pub fn quiet_state(own_pid: i32, own_mic_active: bool) -> Quiet {
    quiet_report(own_pid, own_mic_active).quiet
}

pub fn quiet_report(own_pid: i32, own_mic_active: bool) -> QuietReport {
    let t = Instant::now();
    let wins = quiet::windows();
    let window_titles_visible = unsafe { ffi::CGPreflightScreenCaptureAccess() };

    let mic_users = quiet::mic_users();
    let default_input_running = quiet::default_input_running();
    let mut call_app_front = false;
    let on_call = match &mic_users {
        Some(users) => users.iter().any(|u| quiet::is_call_mic_user(u, own_pid)),
        None => {
            if default_input_running && own_mic_active {
                call_app_front = front_is_call_app(&wins);
            }
            default_input_running && (!own_mic_active || call_app_front)
        }
    };

    let share_windows: Vec<String> = wins
        .iter()
        .filter(|w| w.pid != own_pid && quiet::is_share_indicator(&w.owner, &w.title))
        .map(|w| format!("{}: {}", w.owner, w.title))
        .collect();
    let remote_screen_session = quiet::remote_screen_session();

    let focus = match focus::default_db_dir() {
        Some(dir) => focus::read_focus_at(&dir, focus::local_now()),
        None => FocusRead::Unknown("HOME not set".into()),
    };

    let quiet = Quiet {
        on_call,
        screen_sharing: !share_windows.is_empty() || remote_screen_session,
        focus_mode: matches!(focus, FocusRead::Active { .. }),
    };
    QuietReport {
        quiet,
        mic_users,
        default_input_running,
        call_app_front,
        share_windows,
        remote_screen_session,
        window_titles_visible,
        focus,
        elapsed_us: t.elapsed().as_micros() as u64,
    }
}

fn front_is_call_app(wins: &[quiet::Win]) -> bool {
    let Some((pid, bundle)) = front_app() else { return false };
    let Some(bundle) = bundle else { return false };
    let titles: Vec<&str> = wins.iter().filter(|w| w.pid == pid).map(|w| w.title.as_str()).collect();
    quiet::is_call_app(&bundle, &titles)
}

/// Is "Open at login" on (registered and approved)?
pub fn login_item_enabled() -> bool {
    login::status() == LoginItemStatus::Enabled
}

pub fn login_item_status() -> LoginItemStatus {
    login::status()
}

/// Register / unregister Kite as a login item via `SMAppService.mainApp`. No-op when it's
/// already in the requested state. Errors carry macOS's reason (needs approval in System
/// Settings, …). Registering is refused outside an `.app` bundle (dev builds).
pub fn set_login_item(on: bool) -> Result<()> {
    login::set(on)
}

pub(crate) fn front_app() -> Option<(i32, Option<String>)> {
    use objc2_app_kit::NSWorkspace;
    objc2::rc::autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        Some((app.processIdentifier(), app.bundleIdentifier().map(|b| b.to_string())))
    })
}

pub(crate) fn front_pid() -> Option<i32> {
    front_app().map(|(p, _)| p).filter(|p| *p > 0)
}

/// Probe/test helpers. Not part of the app API.
#[doc(hidden)]
pub mod testing {
    pub fn ax_trusted() -> bool {
        crate::ax::trusted()
    }
    pub fn can_post_events() -> bool {
        unsafe { crate::ffi::CGPreflightPostEventAccess() }
    }
    /// Current plain-text clipboard (for the probe's restore check; never log it).
    pub fn clipboard_text() -> Option<String> {
        crate::paste::system::read_string()
    }
    pub fn set_clipboard_text(s: &str) -> bool {
        crate::paste::system::write_string(s)
    }
    /// Real-NSPasteboard round trip without any key events: snapshot, write `text`, check it
    /// is there, restore, and compare every item/type/byte with the snapshot.
    /// Returns (items, types, our_text_seen, restored_identical, readable).
    pub fn clipboard_roundtrip(text: &str) -> anyhow::Result<(usize, usize, bool, bool, bool)> {
        use crate::paste::Pasteboard;
        let pb = crate::paste::system::SystemPasteboard::general();
        let before = pb.snapshot();
        let ours = pb.write_text(text)?;
        let seen = crate::paste::system::read_string().as_deref() == Some(text) && pb.change_count() == ours;
        pb.restore(&before)?;
        let after = pb.snapshot();
        let types = before.items.iter().map(|i| i.types.len()).sum();
        Ok((before.items.len(), types, seen, after == before, before.readable))
    }
    /// Key code used for ⌘V on the current layout (9 = ANSI V).
    pub fn paste_keycode() -> u16 {
        crate::paste::v_keycode()
    }
    /// Main thread only: ⌘V key code in an installed layout, e.g. "com.apple.keylayout.Dvorak".
    pub fn paste_keycode_for_layout(id: &str) -> Option<u16> {
        crate::paste::v_keycode_for_layout(id)
    }
    pub fn pasteboard_access_behavior() -> Option<isize> {
        crate::paste::system::access_behavior()
    }
    pub fn secure_input_owner_pid() -> Option<i32> {
        crate::ax::secure_input_owner_pid()
    }
    pub fn secure_input_enabled() -> bool {
        crate::ax::secure_input_enabled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_reason_order() {
        assert_eq!(Quiet::default().reason(), None);
        assert!(!Quiet::default().any());
        let q = Quiet { on_call: true, screen_sharing: true, focus_mode: false };
        assert_eq!(q.reason(), Some("on a call"));
        assert_eq!(Quiet { focus_mode: true, ..Default::default() }.reason(), Some("Focus is on"));
    }

    #[test]
    fn secure_input_counts_even_with_a_plain_element() {
        // AX says "secure" → secure, without asking WindowServer.
        assert!(secure_decision(Some(true), || panic!("not needed")));
        // An AXWebArea / AXGroup with Secure Event Input on (a browser password input) → secure.
        assert!(secure_decision(Some(false), || true));
        assert!(secure_decision(None, || true));
        assert!(!secure_decision(Some(false), || false));
        assert!(!secure_decision(None, || false));
    }

    #[test]
    fn focus_must_stay_in_the_same_app_and_field() {
        assert!(focus_matches(Some(10), Some(10), Some(true)));
        assert!(focus_matches(Some(10), Some(10), None)); // element unreadable: the app decides
        assert!(!focus_matches(Some(10), Some(10), Some(false))); // another field in the same app
        assert!(!focus_matches(Some(10), Some(11), Some(true))); // another app
        assert!(!focus_matches(None, None, None)); // never knew where it was
        let _ = FocusTarget::now().still_focused(); // runs without AX permission too
    }

    #[test]
    fn empty_insert_is_a_no_op() {
        assert_eq!(insert_text("").unwrap(), InsertMethod::Nothing);
    }

    #[test]
    fn insert_method_json() {
        let j = serde_json::to_value(InsertMethod::Paste { clipboard: Restore::Restored }).unwrap();
        assert_eq!(j, serde_json::json!({"method": "paste", "clipboard": "restored"}));
        assert_eq!(serde_json::to_value(InsertMethod::Accessibility).unwrap(), serde_json::json!({"method": "accessibility"}));
    }

    #[test]
    fn quiet_report_is_fast_and_safe() {
        // Doesn't assert machine state, only that it runs without panicking and quickly
        // (the first CoreAudio call in a process initialises the HAL, so take the second).
        let _ = quiet_report(std::process::id() as i32, false);
        let r = quiet_report(std::process::id() as i32, false);
        assert!(r.elapsed_us < 200_000, "quiet_report took {} us", r.elapsed_us);
    }

    #[test]
    fn login_status_does_not_panic() {
        let _ = login_item_status();
    }
}
