//! Raw CoreGraphics / CoreFoundation bindings (same style as `app/src/mac/hotkey.rs`).
//!
//! Ownership rules used everywhere in this crate:
//! - every `*Create*` / `*Copy*` result is owned (+1) and wrapped in [`Cf`], which releases it once;
//! - everything else (`Get*`, statics) is borrowed and never released.

use std::ffi::{c_ulong, c_void};

/// Any CoreFoundation object reference (CGEventRef, CGEventSourceRef, CFMachPortRef, ...).
pub type Ref = *mut c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

pub type TapCallback = extern "C" fn(proxy: Ref, ty: u32, ev: Ref, info: *mut c_void) -> Ref;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub fn CGEventSourceCreate(state: i32) -> Ref;
    pub fn CGEventSourceSetUserData(src: Ref, data: i64);
    pub fn CGEventSourceSetLocalEventsSuppressionInterval(src: Ref, seconds: f64);

    pub fn CGEventCreate(src: Ref) -> Ref;
    pub fn CGEventCreateMouseEvent(src: Ref, ty: u32, p: CGPoint, button: u32) -> Ref;
    pub fn CGEventCreateKeyboardEvent(src: Ref, keycode: u16, down: bool) -> Ref;
    pub fn CGEventCreateScrollWheelEvent2(src: Ref, units: u32, wheel_count: u32, w1: i32, w2: i32, w3: i32) -> Ref;
    pub fn CGEventKeyboardSetUnicodeString(ev: Ref, len: c_ulong, chars: *const u16);
    pub fn CGEventSetType(ev: Ref, ty: u32);
    pub fn CGEventSetFlags(ev: Ref, flags: u64);
    pub fn CGEventSetLocation(ev: Ref, p: CGPoint);
    pub fn CGEventGetLocation(ev: Ref) -> CGPoint;
    pub fn CGEventSetIntegerValueField(ev: Ref, field: u32, value: i64);
    pub fn CGEventGetIntegerValueField(ev: Ref, field: u32) -> i64;
    pub fn CGEventGetDoubleValueField(ev: Ref, field: u32) -> f64;
    pub fn CGEventPost(tap: u32, ev: Ref);

    pub fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, cb: TapCallback, info: *mut c_void) -> Ref;
    pub fn CGEventTapEnable(tap: Ref, enable: bool);
    pub fn CGEventTapIsEnabled(tap: Ref) -> bool;

    pub fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    pub fn CGDisplayBounds(display: u32) -> CGRect;

    pub fn CGPreflightPostEventAccess() -> bool;
    pub fn CGPreflightListenEventAccess() -> bool;

    #[cfg(test)]
    pub fn CGEventGetType(ev: Ref) -> u32;
    #[cfg(test)]
    pub fn CGEventGetFlags(ev: Ref) -> u64;
    #[cfg(test)]
    pub fn CGEventKeyboardGetUnicodeString(ev: Ref, max: c_ulong, actual: *mut c_ulong, chars: *mut u16);
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub fn AXIsProcessTrusted() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub fn CFRelease(r: *const c_void);
    pub fn CFMachPortCreateRunLoopSource(alloc: *const c_void, port: Ref, order: isize) -> Ref;
    pub fn CFMachPortInvalidate(port: Ref);
    pub fn CFMachPortIsValid(port: Ref) -> u8;
    pub fn CFRunLoopGetCurrent() -> Ref;
    pub fn CFRunLoopAddSource(rl: Ref, source: Ref, mode: *const c_void);
    pub fn CFRunLoopRemoveSource(rl: Ref, source: Ref, mode: *const c_void);
    pub fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source_handled: u8) -> i32;
    pub static kCFRunLoopCommonModes: *const c_void;
    pub static kCFRunLoopDefaultMode: *const c_void;
}

// CGEventSourceStateID
pub const SOURCE_HID_SYSTEM_STATE: i32 = 1;
// CGEventTapLocation
pub const HID_EVENT_TAP: u32 = 0;
pub const SESSION_EVENT_TAP: u32 = 1;
// CGEventTapPlacement / options
pub const HEAD_INSERT: u32 = 0;
pub const LISTEN_ONLY: u32 = 1;
// CFRunLoopRunResult
pub const RUN_FINISHED: i32 = 1;

// CGEventType
pub const EV_LEFT_DOWN: u32 = 1;
pub const EV_LEFT_UP: u32 = 2;
pub const EV_RIGHT_DOWN: u32 = 3;
pub const EV_RIGHT_UP: u32 = 4;
pub const EV_MOUSE_MOVED: u32 = 5;
pub const EV_LEFT_DRAGGED: u32 = 6;
pub const EV_RIGHT_DRAGGED: u32 = 7;
pub const EV_KEY_DOWN: u32 = 10;
pub const EV_FLAGS_CHANGED: u32 = 12;
pub const EV_SCROLL: u32 = 22;
pub const EV_OTHER_DOWN: u32 = 25;
pub const EV_OTHER_UP: u32 = 26;
pub const EV_OTHER_DRAGGED: u32 = 27;
pub const EV_TAP_DISABLED_TIMEOUT: u32 = 0xFFFF_FFFE;
pub const EV_TAP_DISABLED_USER: u32 = 0xFFFF_FFFF;

// CGEventField
pub const F_CLICK_STATE: u32 = 1;
pub const F_BUTTON_NUMBER: u32 = 3;
pub const F_DELTA_X: u32 = 4;
pub const F_DELTA_Y: u32 = 5;
pub const F_KEYCODE: u32 = 9;
pub const F_SCROLL_DELTA_1: u32 = 11;
pub const F_SCROLL_DELTA_2: u32 = 12;
pub const F_SCROLL_FIXED_1: u32 = 93;
pub const F_SCROLL_FIXED_2: u32 = 94;
pub const F_SCROLL_POINT_1: u32 = 96;
pub const F_SCROLL_POINT_2: u32 = 97;
pub const F_SCROLL_MOMENTUM_PHASE: u32 = 123;
pub const F_SOURCE_USER_DATA: u32 = 42;

// CGScrollEventUnit
pub const SCROLL_UNIT_LINE: u32 = 1;

/// An owned (+1) CoreFoundation reference, released exactly once on drop.
pub struct Cf(Ref);

impl Cf {
    /// Wrap a `*Create*` result. Returns `None` for NULL.
    pub fn new(r: Ref) -> Option<Self> {
        if r.is_null() { None } else { Some(Self(r)) }
    }
    pub fn get(&self) -> Ref {
        self.0
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a non-null +1 reference we own; it is released once here.
        unsafe { CFRelease(self.0) }
    }
}

// SAFETY: CGEvent / CGEventSource objects are plain CF objects; we only ever use a given `Cf`
// from one thread at a time (it is moved, never shared).
unsafe impl Send for Cf {}

/// Current global cursor location (CG coordinates, top-left origin), if readable.
pub fn cursor_location() -> Option<CGPoint> {
    // SAFETY: CGEventCreate(NULL) returns a +1 event or NULL; Cf releases it.
    let ev = Cf::new(unsafe { CGEventCreate(std::ptr::null_mut()) })?;
    let p = unsafe { CGEventGetLocation(ev.get()) };
    (p.x.is_finite() && p.y.is_finite()).then_some(p)
}

/// Bounds of all active displays in global points.
pub fn display_bounds() -> Vec<CGRect> {
    let mut ids = [0u32; 32];
    let mut n = 0u32;
    // SAFETY: the buffer holds 32 ids and we pass 32 as the max.
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    if err != 0 {
        return Vec::new();
    }
    ids[..(n as usize).min(ids.len())].iter().map(|&d| unsafe { CGDisplayBounds(d) }).collect()
}
