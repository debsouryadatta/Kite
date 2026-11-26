//! Kite Drive: on-screen actions through tagged CGEvents, the handback watcher, and app/URL/
//! AppleScript/music helpers. macOS only.
//!
//! - [`perform`] posts synthetic input at the HID tap. Every event carries
//!   [`KITE_EVENT_TAG`] in `kCGEventSourceUserData` so Kite's own taps can ignore it
//!   ([`is_kite_event`]).
//! - [`Watcher`] watches the *user's* input (listen-only) and reports pause/resume/stop.
//! - Everything here is blocking: call it from `spawn_blocking` or a plain thread.

mod action;
mod apps;
mod ffi;
mod keys;
mod post;
mod watch;

pub use action::{Action, Button, TypePiece, parse_action, split_typing, validate};
pub use apps::{AppCmd, MusicApp, MusicCmd, app_control, app_path_allowed, applescript_quote, music, open_app, open_url, resolve_app, run_applescript};
pub use keys::{Combo, Key, KeyClass, Modifier, parse_combo};
pub use post::{
    Cancelled, Paused, can_post_events, cancel, cursor_position, ease_in_out_cubic, generation, glide_path, glide_steps, is_cancelled,
    is_paused, is_paused_error, perform, perform_in, release_all, set_paused,
};
pub use watch::{Handback, StopReason, WatchCfg, Watcher, can_listen_events, is_kite_event, tag_value_of_event_ptr};

/// "KITE" in `kCGEventSourceUserData` (field 42) on every event Kite posts.
pub const KITE_EVENT_TAG: i64 = 0x4B49_5445;

/// How actions feel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opts {
    /// Cursor glide duration for moves before clicks/drags/scrolls (0 = jump). Capped at 5 s.
    pub glide_ms: u64,
    /// Typing speed in characters per second (1..=1000).
    pub type_cps: f64,
}

impl Default for Opts {
    fn default() -> Self {
        Self { glide_ms: 220, type_cps: 60.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_is_kite() {
        assert_eq!(&KITE_EVENT_TAG.to_be_bytes()[4..], b"KITE");
    }

    #[test]
    fn real_event_tag_round_trip() {
        // A CGEvent we create (not posted) carries the tag the way posted ones do.
        let ev = ffi::Cf::new(unsafe { ffi::CGEventCreate(std::ptr::null_mut()) }).expect("CGEventCreate");
        unsafe {
            assert!(!is_kite_event(ev.get()));
            ffi::CGEventSetIntegerValueField(ev.get(), ffi::F_SOURCE_USER_DATA, KITE_EVENT_TAG);
            assert!(is_kite_event(ev.get()));
            assert_eq!(tag_value_of_event_ptr(ev.get()), KITE_EVENT_TAG);
        }
    }

    #[test]
    fn defaults_match_contract() {
        assert_eq!(Opts::default(), Opts { glide_ms: 220, type_cps: 60.0 });
        assert_eq!(WatchCfg::default(), WatchCfg { pause_move_pt: 150.0, pause_window_ms: 3000, rest_ms: 1200 });
    }
}
