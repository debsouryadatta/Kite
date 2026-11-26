//! Global push-to-talk via a listen-only CGEventTap (needs Input Monitoring).
//!
//! - Modifier-only chords (default Control+Option) detected from `flagsChanged`.
//! - Esc → cancel. Mouse moves (throttled) drive the buddy cursor. Clicks are reported for
//!   walkthroughs and pill hit-testing.
//! - macOS disables slow taps; we re-enable on `kCGEventTapDisabledBy*` and a watchdog
//!   re-creates the tap if it stays off.
//! - The dictation key (Right ⌥ by default, Right ⌘ or fn) held alone starts dictation; the core
//!   decides after the hold ([`DictKey::hold`]: 500 ms for Right ⌥, 250 ms otherwise) and never
//!   uses Right ⌥ on layouts where it is AltGr. The key always passes through (listen-only).
//! - Events Kite synthesizes itself (crates/drive, dictation paste) carry `drive::KITE_EVENT_TAG`
//!   in their user-data field and are ignored here, so they never trigger push-to-talk, the
//!   highlighter trail, Esc or walkthrough clicks.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use crate::settings::Hotkey;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputEvent {
    ChordDown,
    ChordUp,
    Escape,
    MouseMove { x: f64, y: f64 },
    MouseDown { x: f64, y: f64 },
    /// The dictation key went down alone (`true`) or came back up (`false`).
    DictKey(bool),
    /// Another key or modifier joined the dictation key: a shortcut, not dictation.
    DictAbort,
}

/// Which key dictates (Settings → Actions → Dictation key).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictKey {
    Off,
    RightOption,
    RightCommand,
    Fn,
}

impl DictKey {
    /// How long the key must be held alone before dictation starts. Right ⌥ waits longer: on
    /// US-style layouts it still composes characters (⌥e é, ⌥u ü), and a slow hold before the
    /// letter must not open the mic. (On AltGr layouts the core skips Right ⌥ altogether.)
    pub fn hold(self) -> Duration {
        match self {
            DictKey::RightOption => Duration::from_millis(500),
            _ => Duration::from_millis(250),
        }
    }

    pub fn from_setting(s: &str) -> Self {
        match s {
            "right_option" => DictKey::RightOption,
            "right_command" => DictKey::RightCommand,
            "fn" => DictKey::Fn,
            _ => DictKey::Off,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

type Ref = *mut c_void;
type TapCallback = extern "C" fn(Ref, u32, Ref, *mut c_void) -> Ref;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, cb: TapCallback, info: *mut c_void) -> Ref;
    fn CGEventTapEnable(tap: Ref, enable: bool);
    fn CGEventTapIsEnabled(tap: Ref) -> bool;
    fn CGEventGetFlags(ev: Ref) -> u64;
    fn CGEventGetIntegerValueField(ev: Ref, field: u32) -> i64;
    fn CGEventGetLocation(ev: Ref) -> CGPoint;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(alloc: *const c_void, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(rl: Ref, source: Ref, mode: *const c_void);
    fn CFRunLoopRun();
    static kCFRunLoopCommonModes: *const c_void;
}

const KCG_SESSION_EVENT_TAP: u32 = 1;
const KCG_HEAD_INSERT: u32 = 0;
const KCG_LISTEN_ONLY: u32 = 1;
const EV_LEFT_DOWN: u32 = 1;
const EV_RIGHT_DOWN: u32 = 3;
const EV_MOUSE_MOVED: u32 = 5;
const EV_LEFT_DRAGGED: u32 = 6;
const EV_KEY_DOWN: u32 = 10;
const EV_FLAGS_CHANGED: u32 = 12;
const EV_DISABLED_TIMEOUT: u32 = 0xFFFF_FFFE;
const EV_DISABLED_USER: u32 = 0xFFFF_FFFF;
const FIELD_KEYCODE: u32 = 9;
const FLAG_SHIFT: u64 = 0x20000;
const FLAG_CONTROL: u64 = 0x40000;
const FLAG_OPTION: u64 = 0x80000;
const FLAG_COMMAND: u64 = 0x100000;
const FLAG_RIGHT_COMMAND: u64 = 0x10;
const FLAG_LEFT_COMMAND: u64 = 0x08;
const FLAG_LEFT_OPTION: u64 = 0x20;
const FLAG_RIGHT_OPTION: u64 = 0x40;
const FLAG_FN: u64 = 0x80_0000;
const KEY_ESCAPE: i64 = 53;

struct State {
    tx: UnboundedSender<InputEvent>,
    hotkey: Mutex<Hotkey>,
    dict: Mutex<DictKey>,
    down: AtomicBool,
    /// The dictation key is held alone (DictKey(true) sent).
    dict_down: AtomicBool,
    /// Another key joined while the dictation key was held: ignore it until it is released.
    dict_spoiled: AtomicBool,
    /// The dictation key is physically down, as the last flagsChanged said. Key-down flags alone
    /// can't tell: arrows, Home/End and F-keys carry the fn flag without fn being held.
    dict_phys: AtomicBool,
    last_move_us: AtomicU64,
    epoch: Instant,
}

static STATE: OnceLock<State> = OnceLock::new();
static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn has_permission() -> bool {
    unsafe { CGPreflightListenEventAccess() }
}

pub fn request_permission() -> bool {
    unsafe { CGRequestListenEventAccess() }
}

pub fn set_hotkey(h: Hotkey) {
    if let Some(s) = STATE.get() {
        *s.hotkey.lock().unwrap() = h;
    }
}

pub fn set_dictation_key(k: DictKey) {
    if let Some(s) = STATE.get() {
        *s.dict.lock().unwrap() = k;
    }
}

/// Is the dictation key itself down (whatever else is held)?
fn dict_key_down(k: DictKey, flags: u64) -> bool {
    match k {
        DictKey::Off => false,
        DictKey::RightOption => flags & FLAG_RIGHT_OPTION != 0,
        DictKey::RightCommand => flags & FLAG_RIGHT_COMMAND != 0,
        DictKey::Fn => flags & FLAG_FN != 0,
    }
}

/// Is the dictation key held with nothing else (no other modifier, either side)?
fn dict_alone(k: DictKey, flags: u64) -> bool {
    let ctrl = flags & FLAG_CONTROL != 0;
    let shift = flags & FLAG_SHIFT != 0;
    let opt = flags & FLAG_OPTION != 0;
    let cmd = flags & FLAG_COMMAND != 0;
    match k {
        DictKey::Off => false,
        DictKey::RightOption => flags & FLAG_RIGHT_OPTION != 0 && flags & FLAG_LEFT_OPTION == 0 && !ctrl && !shift && !cmd,
        DictKey::RightCommand => flags & FLAG_RIGHT_COMMAND != 0 && flags & FLAG_LEFT_COMMAND == 0 && !ctrl && !shift && !opt,
        DictKey::Fn => flags & FLAG_FN != 0 && !ctrl && !shift && !opt && !cmd,
    }
}

/// Dictation-key transitions for one flagsChanged event.
fn dict_transition(s: &State, flags: u64) {
    let k = *s.dict.lock().unwrap();
    // Push-to-talk on Right ⌘ wins over dictation on the same key.
    if k == DictKey::Off || (k == DictKey::RightCommand && *s.hotkey.lock().unwrap() == Hotkey::RightCommand) {
        return;
    }
    let key = dict_key_down(k, flags);
    let alone = dict_alone(k, flags);
    s.dict_phys.store(key, Ordering::SeqCst);
    if !key {
        s.dict_spoiled.store(false, Ordering::SeqCst);
        if s.dict_down.swap(false, Ordering::SeqCst) {
            let _ = s.tx.send(InputEvent::DictKey(false));
        }
        return;
    }
    if !alone {
        s.dict_spoiled.store(true, Ordering::SeqCst);
        if s.dict_down.swap(false, Ordering::SeqCst) {
            let _ = s.tx.send(InputEvent::DictAbort);
        }
        return;
    }
    if !s.dict_spoiled.load(Ordering::SeqCst) && !s.dict_down.swap(true, Ordering::SeqCst) {
        let _ = s.tx.send(InputEvent::DictKey(true));
    }
}

/// A key went down: if the dictation key is held, it was a shortcut or AltGr character (⌥e,
/// ⌥L = @, ⌘S …), not dictation. Uses the flagsChanged-tracked state, not this event's flags,
/// so an arrow or F-key (which carry the fn flag) never spoils the next fn hold.
fn dict_keydown(s: &State) {
    if s.dict_down.swap(false, Ordering::SeqCst) {
        s.dict_spoiled.store(true, Ordering::SeqCst);
        let _ = s.tx.send(InputEvent::DictAbort);
    } else if s.dict_phys.load(Ordering::SeqCst) {
        s.dict_spoiled.store(true, Ordering::SeqCst);
    }
}

fn chord_held(h: Hotkey, flags: u64) -> bool {
    let ctrl = flags & FLAG_CONTROL != 0;
    let opt = flags & FLAG_OPTION != 0;
    let cmd = flags & FLAG_COMMAND != 0;
    let shift = flags & FLAG_SHIFT != 0;
    match h {
        Hotkey::ControlOption => ctrl && opt && !cmd && !shift,
        Hotkey::ControlCommand => ctrl && cmd && !opt && !shift,
        Hotkey::OptionCommand => opt && cmd && !ctrl && !shift,
        Hotkey::RightCommand => cmd && flags & FLAG_RIGHT_COMMAND != 0 && !ctrl && !opt && !shift,
    }
}

extern "C" fn tap_callback(_proxy: Ref, ty: u32, ev: Ref, _info: *mut c_void) -> Ref {
    let Some(s) = STATE.get() else { return ev };
    if ty == EV_DISABLED_TIMEOUT || ty == EV_DISABLED_USER {
        let tap = TAP.load(Ordering::SeqCst);
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, true) };
        }
        return ev;
    }
    // SAFETY: `ev` is the event the tap was handed; it is valid for this callback.
    if unsafe { drive::is_kite_event(ev as *const c_void) } {
        return ev;
    }
    match ty {
        EV_FLAGS_CHANGED => {
            let flags = unsafe { CGEventGetFlags(ev) };
            dict_transition(s, flags);
            let held = chord_held(*s.hotkey.lock().unwrap(), flags);
            let was = s.down.swap(held, Ordering::SeqCst);
            if held && !was {
                let _ = s.tx.send(InputEvent::ChordDown);
            } else if !held && was {
                let _ = s.tx.send(InputEvent::ChordUp);
            }
        }
        EV_KEY_DOWN => {
            dict_keydown(s);
            if unsafe { CGEventGetIntegerValueField(ev, FIELD_KEYCODE) } == KEY_ESCAPE {
                let _ = s.tx.send(InputEvent::Escape);
            }
        }
        EV_MOUSE_MOVED | EV_LEFT_DRAGGED => {
            let now = s.epoch.elapsed().as_micros() as u64;
            if now.saturating_sub(s.last_move_us.load(Ordering::Relaxed)) >= 16_000 {
                s.last_move_us.store(now, Ordering::Relaxed);
                let p = unsafe { CGEventGetLocation(ev) };
                let _ = s.tx.send(InputEvent::MouseMove { x: p.x, y: p.y });
            }
        }
        EV_LEFT_DOWN | EV_RIGHT_DOWN => {
            // A click while the dictation key is held (⌥-click, ⌘-click): not dictation.
            if s.dict_down.swap(false, Ordering::SeqCst) {
                s.dict_spoiled.store(true, Ordering::SeqCst);
                let _ = s.tx.send(InputEvent::DictAbort);
            }
            let p = unsafe { CGEventGetLocation(ev) };
            let _ = s.tx.send(InputEvent::MouseDown { x: p.x, y: p.y });
        }
        _ => {}
    }
    ev
}

/// Start the tap on its own thread with its own run loop. Returns false if the tap could not
/// be created (no Input Monitoring permission yet); the watchdog keeps retrying.
pub fn start(tx: UnboundedSender<InputEvent>, hotkey: Hotkey, dict: DictKey) {
    let _ = STATE.set(State {
        tx,
        hotkey: Mutex::new(hotkey),
        dict: Mutex::new(dict),
        down: AtomicBool::new(false),
        dict_down: AtomicBool::new(false),
        dict_spoiled: AtomicBool::new(false),
        dict_phys: AtomicBool::new(false),
        last_move_us: AtomicU64::new(0),
        epoch: Instant::now(),
    });
    std::thread::Builder::new()
        .name("kite-hotkey".into())
        .spawn(|| {
            loop {
                if create_and_run() {
                    // Run loop returned (tap invalidated): recreate after a moment.
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("hotkey thread");
    // Watchdog: if the tap is off for >5 s, turn it back on.
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let tap = TAP.load(Ordering::SeqCst);
            if !tap.is_null() && unsafe { !CGEventTapIsEnabled(tap) } {
                unsafe { CGEventTapEnable(tap, true) };
            }
        }
    });
}

fn create_and_run() -> bool {
    let mask: u64 = (1 << EV_FLAGS_CHANGED)
        | (1 << EV_KEY_DOWN)
        | (1 << EV_MOUSE_MOVED)
        | (1 << EV_LEFT_DRAGGED)
        | (1 << EV_LEFT_DOWN)
        | (1 << EV_RIGHT_DOWN);
    unsafe {
        let tap = CGEventTapCreate(KCG_SESSION_EVENT_TAP, KCG_HEAD_INSERT, KCG_LISTEN_ONLY, mask, tap_callback, std::ptr::null_mut());
        if tap.is_null() {
            return false;
        }
        TAP.store(tap, Ordering::SeqCst);
        let src = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
        CFRunLoopAddSource(CFRunLoopGetCurrent(), src, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
        tracing::info!("hotkey tap running");
        CFRunLoopRun();
        TAP.store(std::ptr::null_mut(), Ordering::SeqCst);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords() {
        assert!(chord_held(Hotkey::ControlOption, FLAG_CONTROL | FLAG_OPTION));
        assert!(!chord_held(Hotkey::ControlOption, FLAG_CONTROL | FLAG_OPTION | FLAG_COMMAND));
        assert!(!chord_held(Hotkey::ControlOption, FLAG_CONTROL));
        assert!(chord_held(Hotkey::RightCommand, FLAG_COMMAND | FLAG_RIGHT_COMMAND));
    }

    #[test]
    fn dictation_key_alone() {
        let ropt = FLAG_OPTION | FLAG_RIGHT_OPTION;
        assert!(dict_alone(DictKey::RightOption, ropt));
        assert!(!dict_alone(DictKey::RightOption, ropt | FLAG_CONTROL)); // ⌃⌥ is push-to-talk
        assert!(!dict_alone(DictKey::RightOption, FLAG_OPTION | FLAG_LEFT_OPTION));
        assert!(!dict_alone(DictKey::RightOption, ropt | FLAG_LEFT_OPTION));
        assert!(dict_key_down(DictKey::RightOption, ropt | FLAG_CONTROL));
        assert!(dict_alone(DictKey::RightCommand, FLAG_COMMAND | FLAG_RIGHT_COMMAND));
        assert!(!dict_alone(DictKey::RightCommand, FLAG_COMMAND | FLAG_LEFT_COMMAND));
        assert!(dict_alone(DictKey::Fn, FLAG_FN));
        assert!(!dict_alone(DictKey::Fn, FLAG_FN | FLAG_SHIFT));
        assert!(!dict_alone(DictKey::Off, ropt));
        assert_eq!(DictKey::from_setting("fn"), DictKey::Fn);
        assert_eq!(DictKey::from_setting("off"), DictKey::Off);
        assert_eq!(DictKey::from_setting("bogus"), DictKey::Off);
    }

    fn state(k: DictKey) -> (State, tokio::sync::mpsc::UnboundedReceiver<InputEvent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let s = State {
            tx,
            hotkey: Mutex::new(Hotkey::ControlOption),
            dict: Mutex::new(k),
            down: AtomicBool::new(false),
            dict_down: AtomicBool::new(false),
            dict_spoiled: AtomicBool::new(false),
            dict_phys: AtomicBool::new(false),
            last_move_us: AtomicU64::new(0),
            epoch: Instant::now(),
        };
        (s, rx)
    }

    #[test]
    fn fn_key_survives_arrows_and_f_keys() {
        let (s, mut rx) = state(DictKey::Fn);
        // An arrow key (its key-down carries the fn flag; no flagsChanged): nothing spoiled.
        dict_keydown(&s);
        dict_keydown(&s);
        assert!(rx.try_recv().is_err());
        // The next real fn hold still dictates.
        dict_transition(&s, FLAG_FN);
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictKey(true)));
        // fn + a key while held: a shortcut → abort; the rest of that hold is ignored.
        dict_keydown(&s);
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictAbort));
        dict_transition(&s, FLAG_FN);
        assert!(rx.try_recv().is_err());
        dict_transition(&s, 0);
        dict_transition(&s, FLAG_FN);
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictKey(true)));
    }

    #[test]
    fn altgr_typing_aborts_and_right_option_waits_longer() {
        let (s, mut rx) = state(DictKey::RightOption);
        let ropt = FLAG_OPTION | FLAG_RIGHT_OPTION;
        // Right ⌥ down, then L (⌥L = @ on German layouts): abort before any hold completes.
        dict_transition(&s, ropt);
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictKey(true)));
        dict_keydown(&s);
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictAbort));
        // Another letter while still held: nothing new.
        dict_keydown(&s);
        assert!(rx.try_recv().is_err());
        assert!(DictKey::RightOption.hold() >= Duration::from_millis(500));
        assert_eq!(DictKey::Fn.hold(), Duration::from_millis(250));
    }

    #[test]
    fn dictation_transitions() {
        let (s, mut rx) = state(DictKey::RightOption);
        let ropt = FLAG_OPTION | FLAG_RIGHT_OPTION;
        dict_transition(&s, ropt);
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictKey(true)));
        dict_transition(&s, 0);
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictKey(false)));
        // Right ⌥ then ⌃ (push-to-talk): abort, and no new press while ⌃ is let go first.
        dict_transition(&s, ropt);
        dict_transition(&s, ropt | FLAG_CONTROL);
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictKey(true)));
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::DictAbort));
        dict_transition(&s, ropt);
        assert!(rx.try_recv().is_err());
        dict_transition(&s, 0);
        assert!(rx.try_recv().is_err());
        // ⌃ first, then Right ⌥: never dictation.
        dict_transition(&s, FLAG_CONTROL);
        dict_transition(&s, ropt | FLAG_CONTROL);
        assert!(rx.try_recv().is_err());
    }
}
