//! Raw C bindings (CoreFoundation, Accessibility, CoreGraphics events/windows, CoreAudio,
//! Carbon text input, libproc, dispatch) plus a tiny owned-CF wrapper.
//!
//! Memory rule used everywhere: anything returned by a `*Create*` / `*Copy*` function (and
//! CoreAudio CFString properties) is wrapped in [`Cf`] which releases it on drop. `*Get*`
//! results are borrowed and never released.

#![allow(non_upper_case_globals, non_snake_case, dead_code)]

use std::ffi::{c_char, c_int, c_void};

pub type CFTypeRef = *const c_void;
pub type CFIndex = isize;
pub type AXUIElementRef = *const c_void;
pub type AXError = i32;
pub type CGEventRef = *mut c_void;
pub type CGEventSourceRef = *mut c_void;
pub type OSStatus = i32;
pub type AudioObjectID = u32;

pub const kAXErrorSuccess: AXError = 0;
pub const kAXValueCFRangeType: u32 = 4;

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
pub const kCFNumberSInt64Type: CFIndex = 4;
pub const kCFNumberDoubleType: CFIndex = 13;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CFRange {
    pub location: CFIndex,
    pub length: CFIndex,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub fn CFRelease(r: CFTypeRef);
    pub fn CFRetain(r: CFTypeRef) -> CFTypeRef;
    pub fn CFGetTypeID(r: CFTypeRef) -> usize;
    pub fn CFStringGetTypeID() -> usize;
    pub fn CFNumberGetTypeID() -> usize;
    pub fn CFBooleanGetTypeID() -> usize;
    pub fn CFDictionaryGetTypeID() -> usize;
    pub fn CFArrayGetTypeID() -> usize;
    pub fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        len: CFIndex,
        enc: u32,
        external: u8,
    ) -> CFTypeRef;
    pub fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
    pub fn CFStringGetMaximumSizeForEncoding(len: CFIndex, enc: u32) -> CFIndex;
    pub fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, len: CFIndex, enc: u32) -> u8;
    pub fn CFNumberGetValue(n: CFTypeRef, ty: CFIndex, out: *mut c_void) -> u8;
    pub fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    pub fn CFArrayGetCount(a: CFTypeRef) -> CFIndex;
    pub fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    pub fn CFArrayGetValueAtIndex(a: CFTypeRef, i: CFIndex) -> CFTypeRef;
    pub fn CFDictionaryGetValue(d: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFDataGetBytePtr(d: CFTypeRef) -> *const u8;
    pub fn CFDataGetLength(d: CFTypeRef) -> CFIndex;
    pub fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        vals: *const CFTypeRef,
        n: CFIndex,
        kcb: *const c_void,
        vcb: *const c_void,
    ) -> CFTypeRef;
    pub static kCFTypeDictionaryKeyCallBacks: [u8; 48];
    pub static kCFTypeDictionaryValueCallBacks: [u8; 40];
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub fn AXIsProcessTrusted() -> u8;
    pub fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    pub fn AXUIElementCopyAttributeValue(el: AXUIElementRef, attr: CFTypeRef, out: *mut CFTypeRef) -> AXError;
    pub fn AXUIElementSetAttributeValue(el: AXUIElementRef, attr: CFTypeRef, value: CFTypeRef) -> AXError;
    pub fn AXUIElementIsAttributeSettable(el: AXUIElementRef, attr: CFTypeRef, out: *mut u8) -> AXError;
    pub fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, secs: f32) -> AXError;
    pub fn AXUIElementGetPid(el: AXUIElementRef, pid: *mut i32) -> AXError;
    pub fn AXValueGetValue(v: CFTypeRef, ty: u32, out: *mut c_void) -> u8;
    pub fn AXValueGetTypeID() -> usize;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
    pub fn CGEventCreateKeyboardEvent(src: CGEventSourceRef, key: u16, down: bool) -> CGEventRef;
    pub fn CGEventSetFlags(ev: CGEventRef, flags: u64);
    pub fn CGEventSetIntegerValueField(ev: CGEventRef, field: u32, value: i64);
    pub fn CGEventPost(tap: u32, ev: CGEventRef);
    pub fn CGPreflightPostEventAccess() -> bool;
    pub fn CGPreflightScreenCaptureAccess() -> bool;
    pub fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFTypeRef;
    pub fn CGSessionCopyCurrentDictionary() -> CFTypeRef;
    pub static kCGWindowOwnerName: CFTypeRef;
    pub static kCGWindowName: CFTypeRef;
    pub static kCGWindowOwnerPID: CFTypeRef;
    pub static kCGWindowLayer: CFTypeRef;
    pub static kCGWindowBounds: CFTypeRef;
    pub static kCGWindowAlpha: CFTypeRef;
}

pub const kCGEventSourceStateCombinedSessionState: i32 = 0;
pub const kCGEventSourceStateHIDSystemState: i32 = 1;
pub const kCGHIDEventTap: u32 = 0;
pub const kCGEventSourceUserData: u32 = 42;
pub const kCGEventFlagMaskCommand: u64 = 0x0010_0000;
/// NX_DEVICELCMDKEYMASK: "the left command key", some apps look at the device bits.
pub const NX_DEVICELCMDKEYMASK: u64 = 0x0000_0008;
pub const kVK_Command: u16 = 0x37;
pub const kVK_ANSI_V: u16 = 0x09;
pub const kCGWindowListOptionOnScreenOnly: u32 = 1 << 0;
pub const kCGWindowListExcludeDesktopElements: u32 = 1 << 4;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    pub fn IsSecureEventInputEnabled() -> u8;
    pub fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
    pub fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> CFTypeRef;
    pub fn TISGetInputSourceProperty(src: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    pub static kTISPropertyUnicodeKeyLayoutData: CFTypeRef;
    pub static kTISPropertyInputSourceID: CFTypeRef;
    pub fn TISCreateInputSourceList(filter: CFTypeRef, include_all_installed: u8) -> CFTypeRef;
    pub fn LMGetKbdType() -> u8;
    pub fn UCKeyTranslate(
        layout: *const c_void,
        key: u16,
        action: u16,
        modifiers: u32,
        kbd_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_len: usize,
        actual_len: *mut usize,
        out: *mut u16,
    ) -> OSStatus;
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    pub fn AudioObjectHasProperty(obj: AudioObjectID, addr: *const AudioObjectPropertyAddress) -> u8;
    pub fn AudioObjectGetPropertyDataSize(
        obj: AudioObjectID,
        addr: *const AudioObjectPropertyAddress,
        qual_size: u32,
        qual: *const c_void,
        out_size: *mut u32,
    ) -> OSStatus;
    pub fn AudioObjectGetPropertyData(
        obj: AudioObjectID,
        addr: *const AudioObjectPropertyAddress,
        qual_size: u32,
        qual: *const c_void,
        io_size: *mut u32,
        out: *mut c_void,
    ) -> OSStatus;
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AudioObjectPropertyAddress {
    pub selector: u32,
    pub scope: u32,
    pub element: u32,
}

pub const kAudioObjectSystemObject: AudioObjectID = 1;
pub const kAudioObjectUnknown: AudioObjectID = 0;
pub const kAudioObjectPropertyScopeGlobal: u32 = 0x676c_6f62; // 'glob'
pub const kAudioObjectPropertyElementMain: u32 = 0;
pub const kAudioHardwarePropertyDefaultInputDevice: u32 = 0x6449_6e20; // 'dIn '
pub const kAudioDevicePropertyDeviceIsRunningSomewhere: u32 = 0x676f_6e65; // 'gone'
pub const kAudioHardwarePropertyProcessObjectList: u32 = 0x7072_7323; // 'prs#'
pub const kAudioProcessPropertyPID: u32 = 0x7070_6964; // 'ppid'
pub const kAudioProcessPropertyBundleID: u32 = 0x7062_6964; // 'pbid'
pub const kAudioProcessPropertyIsRunningInput: u32 = 0x7069_7269; // 'piri'

unsafe extern "C" {
    // libSystem
    pub fn proc_listallpids(buf: *mut c_void, size: c_int) -> c_int;
    pub fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buf: *mut c_void, size: c_int) -> c_int;
    pub fn pthread_main_np() -> c_int;
    pub fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    pub static _dispatch_main_q: c_void;
    pub fn dispatch_async_f(queue: *const c_void, ctx: *mut c_void, work: extern "C" fn(*mut c_void));
}

pub const RTLD_LAZY: c_int = 0x1;
pub const PROC_PIDT_SHORTBSDINFO: c_int = 13;

/// `struct proc_bsdshortinfo` (works for other users' processes, unlike `proc_name`).
#[repr(C)]
#[derive(Default)]
pub struct ProcBsdShortInfo {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub status: u32,
    pub comm: [u8; 16],
    pub flags: u32,
    pub uid: u32,
    pub gid: u32,
    pub ruid: u32,
    pub rgid: u32,
    pub svuid: u32,
    pub svgid: u32,
    pub rfu: u32,
}

// ---- Owned CF reference -------------------------------------------------------------------

/// An owned (+1) CoreFoundation reference, released on drop. Never null.
pub struct Cf(CFTypeRef);

impl Cf {
    /// Take ownership of a +1 reference (Create/Copy rule). `None` for null.
    pub fn owned(r: CFTypeRef) -> Option<Cf> {
        if r.is_null() { None } else { Some(Cf(r)) }
    }
    /// Retain a borrowed (Get rule) reference. `None` for null.
    pub fn retained(r: CFTypeRef) -> Option<Cf> {
        if r.is_null() { None } else { Some(Cf(unsafe { CFRetain(r) })) }
    }
    pub fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
    pub fn str(s: &str) -> Option<Cf> {
        Cf::owned(unsafe {
            CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as CFIndex, kCFStringEncodingUTF8, 0)
        })
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

// SAFETY: CF objects we hold (strings, numbers, AX element refs) are immutable or thread-safe
// to retain/release from any thread.
unsafe impl Send for Cf {}

pub fn is_type(r: CFTypeRef, id: usize) -> bool {
    !r.is_null() && unsafe { CFGetTypeID(r) } == id
}

/// Borrowed CFString → Rust String. `None` if not a string.
pub fn cfstring_to_string(r: CFTypeRef) -> Option<String> {
    if !is_type(r, unsafe { CFStringGetTypeID() }) {
        return None;
    }
    unsafe {
        let len = CFStringGetLength(r);
        let cap = CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) + 1;
        if cap <= 0 {
            return None;
        }
        let mut buf = vec![0u8; cap as usize];
        if CFStringGetCString(r, buf.as_mut_ptr() as *mut c_char, cap, kCFStringEncodingUTF8) == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        buf.truncate(end);
        String::from_utf8(buf).ok()
    }
}

/// Borrowed CFNumber/CFBoolean → i64.
pub fn cfnumber_to_i64(r: CFTypeRef) -> Option<i64> {
    unsafe {
        if is_type(r, CFNumberGetTypeID()) {
            let mut v: i64 = 0;
            if CFNumberGetValue(r, kCFNumberSInt64Type, &mut v as *mut i64 as *mut c_void) != 0 {
                return Some(v);
            }
            let mut d: f64 = 0.0;
            if CFNumberGetValue(r, kCFNumberDoubleType, &mut d as *mut f64 as *mut c_void) != 0 {
                return Some(d as i64);
            }
            None
        } else if is_type(r, CFBooleanGetTypeID()) {
            Some(CFBooleanGetValue(r) as i64)
        } else {
            None
        }
    }
}

/// Borrowed CFNumber → f64.
pub fn cfnumber_to_f64(r: CFTypeRef) -> Option<f64> {
    if !is_type(r, unsafe { CFNumberGetTypeID() }) {
        return None;
    }
    let mut d: f64 = 0.0;
    (unsafe { CFNumberGetValue(r, kCFNumberDoubleType, &mut d as *mut f64 as *mut c_void) } != 0).then_some(d)
}

/// Borrowed dictionary value for a borrowed key; `None` when missing or the dict is invalid.
pub fn dict_get(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef {
    if !is_type(dict, unsafe { CFDictionaryGetTypeID() }) || key.is_null() {
        return std::ptr::null();
    }
    unsafe { CFDictionaryGetValue(dict, key) }
}
