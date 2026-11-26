//! Thin, owned wrappers over CoreFoundation and the Accessibility C API.
//!
//! Memory rules: every `Cf` holds exactly one +1 reference and releases it on drop.
//! `Cf::owned` adopts a Create/Copy result; `Cf::retained` retains a Get result.
//! AX calls go through `Ctx`, which sets a per-element messaging timeout from the remaining
//! budget before every IPC, so an unresponsive app can never hang the caller.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

pub(crate) type CFTypeRef = *const c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CFRange {
    pub location: isize,
    pub length: isize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    w: f64,
    h: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(el: CFTypeRef, attr: CFTypeRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(el: CFTypeRef, attrs: CFTypeRef, options: u32, out: *mut CFTypeRef) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(el: CFTypeRef, attr: CFTypeRef, param: CFTypeRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(el: CFTypeRef, attr: CFTypeRef, value: CFTypeRef) -> i32;
    fn AXUIElementCopyElementAtPosition(el: CFTypeRef, x: f32, y: f32, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetMessagingTimeout(el: CFTypeRef, secs: f32) -> i32;
    fn AXUIElementGetPid(el: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementGetTypeID() -> usize;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetType(v: CFTypeRef) -> u32;
    fn AXValueGetValue(v: CFTypeRef, ty: u32, out: *mut c_void) -> u8;
    fn AXValueCreate(ty: u32, ptr: *const c_void) -> CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(r: CFTypeRef) -> CFTypeRef;
    fn CFRelease(r: CFTypeRef);
    fn CFGetTypeID(r: CFTypeRef) -> usize;
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    fn CFHash(a: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithBytes(alloc: CFTypeRef, bytes: *const u8, len: isize, enc: u32, ext: u8) -> CFTypeRef;
    fn CFStringGetLength(s: CFTypeRef) -> isize;
    fn CFStringGetCharacters(s: CFTypeRef, range: CFRange, buf: *mut u16);
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(a: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    fn CFArrayCreate(alloc: CFTypeRef, values: *const CFTypeRef, n: isize, cb: *const c_void) -> CFTypeRef;
    fn CFURLGetTypeID() -> usize;
    fn CFURLGetString(url: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(n: CFTypeRef, ty: isize, out: *mut c_void) -> u8;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(d: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    static kCFTypeArrayCallBacks: [usize; 5];
    static kCFBooleanTrue: CFTypeRef;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

const UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64: isize = 4;
const K_CF_NUMBER_FLOAT64: isize = 6;
pub(crate) const AX_VALUE_CGPOINT: u32 = 1;
pub(crate) const AX_VALUE_CGSIZE: u32 = 2;
pub(crate) const AX_VALUE_CFRANGE: u32 = 4;
const AX_ERR_CANNOT_COMPLETE: i32 = -25204;

pub(crate) fn ax_trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

pub(crate) fn secure_event_input() -> bool {
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// One owned (+1) CoreFoundation reference.
pub(crate) struct Cf(NonNull<c_void>);

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.ptr()) }
    }
}

impl Clone for Cf {
    fn clone(&self) -> Self {
        unsafe { CFRetain(self.ptr()) };
        Cf(self.0)
    }
}

impl Cf {
    /// Adopt a +1 reference (Create/Copy rule). Null → None.
    pub unsafe fn owned(p: CFTypeRef) -> Option<Cf> {
        NonNull::new(p as *mut c_void).map(Cf)
    }

    /// Retain a +0 reference (Get rule). Null → None.
    pub unsafe fn retained(p: CFTypeRef) -> Option<Cf> {
        let nn = NonNull::new(p as *mut c_void)?;
        unsafe { CFRetain(p) };
        Some(Cf(nn))
    }

    pub fn ptr(&self) -> CFTypeRef {
        self.0.as_ptr()
    }

    fn tid(&self) -> usize {
        unsafe { CFGetTypeID(self.ptr()) }
    }

    pub fn is_string(&self) -> bool {
        self.tid() == unsafe { CFStringGetTypeID() }
    }
    pub fn is_url(&self) -> bool {
        self.tid() == unsafe { CFURLGetTypeID() }
    }
    pub fn is_array(&self) -> bool {
        self.tid() == unsafe { CFArrayGetTypeID() }
    }
    pub fn is_ax_element(&self) -> bool {
        self.tid() == unsafe { AXUIElementGetTypeID() }
    }
    fn is_ax_value(&self) -> bool {
        self.tid() == unsafe { AXValueGetTypeID() }
    }

    /// UTF-16 length of a CFString.
    pub fn str_len(&self) -> Option<usize> {
        self.is_string().then(|| unsafe { CFStringGetLength(self.ptr()) }.max(0) as usize)
    }

    /// The whole CFString (or URL string) as Rust text.
    pub fn string(&self) -> Option<String> {
        self.string_slice(0, usize::MAX)
    }

    /// A slice of a CFString in UTF-16 units, clamped to its length. Never splits a
    /// surrogate pair at the edges.
    pub fn string_slice(&self, start: usize, len: usize) -> Option<String> {
        if self.is_url() {
            let s = unsafe { Cf::retained(CFURLGetString(self.ptr())) }?;
            return s.string_slice(start, len);
        }
        let total = self.str_len()?;
        let start = start.min(total);
        let end = start.saturating_add(len).min(total);
        if end <= start {
            return Some(String::new());
        }
        let mut buf = vec![0u16; end - start];
        unsafe {
            CFStringGetCharacters(
                self.ptr(),
                CFRange { location: start as isize, length: (end - start) as isize },
                buf.as_mut_ptr(),
            )
        };
        if buf.first().is_some_and(|u| (0xDC00..0xE000).contains(u)) {
            buf.remove(0);
        }
        if buf.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
            buf.pop();
        }
        Some(String::from_utf16_lossy(&buf))
    }

    pub fn as_i64(&self) -> Option<i64> {
        if self.tid() != unsafe { CFNumberGetTypeID() } {
            return None;
        }
        let mut v: i64 = 0;
        if unsafe { CFNumberGetValue(self.ptr(), K_CF_NUMBER_SINT64, &mut v as *mut i64 as *mut c_void) } != 0 {
            return Some(v);
        }
        let mut f: f64 = 0.0;
        (unsafe { CFNumberGetValue(self.ptr(), K_CF_NUMBER_FLOAT64, &mut f as *mut f64 as *mut c_void) } != 0)
            .then_some(f as i64)
    }

    /// Items of a CFArray, each retained; at most `max`.
    pub fn array_items(&self, max: usize) -> Vec<Cf> {
        if !self.is_array() {
            return Vec::new();
        }
        let n = (unsafe { CFArrayGetCount(self.ptr()) }.max(0) as usize).min(max);
        (0..n).filter_map(|i| unsafe { Cf::retained(CFArrayGetValueAtIndex(self.ptr(), i as isize)) }).collect()
    }

    /// Borrowed lookup in a CFDictionary, retained.
    pub fn dict_get(&self, key: CFTypeRef) -> Option<Cf> {
        if self.tid() != unsafe { CFDictionaryGetTypeID() } || key.is_null() {
            return None;
        }
        unsafe { Cf::retained(CFDictionaryGetValue(self.ptr(), key)) }
    }

    fn ax_value<T: Default>(&self, ty: u32) -> Option<T> {
        if !self.is_ax_value() || unsafe { AXValueGetType(self.ptr()) } != ty {
            return None;
        }
        let mut out = T::default();
        (unsafe { AXValueGetValue(self.ptr(), ty, &mut out as *mut T as *mut c_void) } != 0).then_some(out)
    }

    pub fn ax_point(&self) -> Option<(f64, f64)> {
        self.ax_value::<CGPoint>(AX_VALUE_CGPOINT).map(|p| (p.x, p.y))
    }
    pub fn ax_size(&self) -> Option<(f64, f64)> {
        self.ax_value::<CGSize>(AX_VALUE_CGSIZE).map(|s| (s.w, s.h))
    }
    pub fn ax_range(&self) -> Option<CFRange> {
        self.ax_value::<CFRange>(AX_VALUE_CFRANGE)
    }
    /// An AXValue of the AXError type, which CopyMultipleAttributeValues puts in place of a missing value.
    fn is_ax_error(&self) -> bool {
        self.is_ax_value() && unsafe { AXValueGetType(self.ptr()) } == 5
    }

    pub fn equal(&self, other: &Cf) -> bool {
        unsafe { CFEqual(self.ptr(), other.ptr()) != 0 }
    }
    pub fn hash(&self) -> usize {
        unsafe { CFHash(self.ptr()) }
    }
}

pub(crate) fn cfstr(s: &str) -> Option<Cf> {
    unsafe { Cf::owned(CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0)) }
}

pub(crate) fn cfarray(items: &[&Cf]) -> Option<Cf> {
    let ptrs: Vec<CFTypeRef> = items.iter().map(|c| c.ptr()).collect();
    unsafe {
        Cf::owned(CFArrayCreate(
            std::ptr::null(),
            ptrs.as_ptr(),
            ptrs.len() as isize,
            &kCFTypeArrayCallBacks as *const _ as *const c_void,
        ))
    }
}

pub(crate) fn ax_range_value(r: CFRange) -> Option<Cf> {
    unsafe { Cf::owned(AXValueCreate(AX_VALUE_CFRANGE, &r as *const CFRange as *const c_void)) }
}

pub(crate) fn cf_true() -> CFTypeRef {
    unsafe { kCFBooleanTrue }
}

// ---- Budget ---------------------------------------------------------------------------------

/// Deadline plus a per-call cap. Counts timeouts so we give up on a hung app quickly.
pub(crate) struct Ctx {
    deadline: Instant,
    max_call: f32,
    timeouts: Cell<u32>,
}

impl Ctx {
    pub fn new(budget: Duration, max_call_secs: f32) -> Ctx {
        Ctx { deadline: Instant::now() + budget, max_call: max_call_secs, timeouts: Cell::new(0) }
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// True while there is budget left and the app has not timed out repeatedly.
    pub fn alive(&self) -> bool {
        self.timeouts.get() < 2 && self.remaining() > Duration::from_millis(3)
    }

    /// A child context whose deadline is at most `max` from now (and never past ours).
    pub fn sub(&self, max: Duration) -> Ctx {
        let d = self.remaining().min(max);
        Ctx { deadline: Instant::now() + d, max_call: self.max_call, timeouts: Cell::new(self.timeouts.get()) }
    }

    pub fn absorb(&self, child: &Ctx) {
        self.timeouts.set(self.timeouts.get().max(child.timeouts.get()));
    }

    fn prepare(&self, el: CFTypeRef) -> bool {
        if !self.alive() {
            return false;
        }
        let t = self.remaining().as_secs_f32().min(self.max_call).max(0.01);
        unsafe { AXUIElementSetMessagingTimeout(el, t) };
        true
    }

    fn note(&self, err: i32) {
        if err == AX_ERR_CANNOT_COMPLETE {
            self.timeouts.set(self.timeouts.get() + 1);
        }
    }
}

// ---- AX elements ----------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct El(pub Cf);

impl El {
    pub fn system_wide() -> Option<El> {
        unsafe { Cf::owned(AXUIElementCreateSystemWide()) }.map(El)
    }

    pub fn application(pid: i32) -> Option<El> {
        unsafe { Cf::owned(AXUIElementCreateApplication(pid)) }.map(El)
    }

    pub fn from_cf(cf: Cf) -> Option<El> {
        cf.is_ax_element().then_some(El(cf))
    }

    pub fn pid(&self) -> Option<i32> {
        let mut pid = 0;
        (unsafe { AXUIElementGetPid(self.0.ptr(), &mut pid) } == 0).then_some(pid)
    }

    pub fn attr(&self, ctx: &Ctx, key: &Cf) -> Option<Cf> {
        if !ctx.prepare(self.0.ptr()) {
            return None;
        }
        let mut out: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(self.0.ptr(), key.ptr(), &mut out) };
        ctx.note(err);
        // Adopt whatever came back, even on error, so nothing leaks.
        let v = unsafe { Cf::owned(out) };
        if err == 0 { v } else { None }
    }

    /// Several attributes in one IPC. Missing ones come back as None.
    pub fn attrs(&self, ctx: &Ctx, keys: &Cf, n: usize) -> Option<Vec<Option<Cf>>> {
        if !ctx.prepare(self.0.ptr()) {
            return None;
        }
        let mut out: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyMultipleAttributeValues(self.0.ptr(), keys.ptr(), 0, &mut out) };
        ctx.note(err);
        let arr = unsafe { Cf::owned(out) };
        if err != 0 {
            return None;
        }
        let items = arr?.array_items(n);
        let mut v: Vec<Option<Cf>> = items.into_iter().map(|c| (!c.is_ax_error()).then_some(c)).collect();
        v.resize_with(n, || None);
        Some(v)
    }

    pub fn str(&self, ctx: &Ctx, key: &Cf) -> Option<String> {
        self.attr(ctx, key)?.string()
    }

    pub fn el(&self, ctx: &Ctx, key: &Cf) -> Option<El> {
        El::from_cf(self.attr(ctx, key)?)
    }

    pub fn param(&self, ctx: &Ctx, key: &Cf, param: &Cf) -> Option<Cf> {
        if !ctx.prepare(self.0.ptr()) {
            return None;
        }
        let mut out: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyParameterizedAttributeValue(self.0.ptr(), key.ptr(), param.ptr(), &mut out) };
        ctx.note(err);
        let v = unsafe { Cf::owned(out) };
        if err == 0 { v } else { None }
    }

    pub fn set(&self, ctx: &Ctx, key: &Cf, value: CFTypeRef) -> bool {
        if !ctx.prepare(self.0.ptr()) {
            return false;
        }
        let err = unsafe { AXUIElementSetAttributeValue(self.0.ptr(), key.ptr(), value) };
        ctx.note(err);
        err == 0
    }

    pub fn element_at(&self, ctx: &Ctx, x: f64, y: f64) -> Option<El> {
        if !ctx.prepare(self.0.ptr()) {
            return None;
        }
        let mut out: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyElementAtPosition(self.0.ptr(), x as f32, y as f32, &mut out) };
        ctx.note(err);
        let v = unsafe { Cf::owned(out) };
        if err == 0 { v.and_then(El::from_cf) } else { None }
    }
}

/// Frame from AXPosition/AXSize values.
pub(crate) fn frame_of(pos: Option<&Cf>, size: Option<&Cf>) -> Option<(f64, f64, f64, f64)> {
    let (x, y) = pos?.ax_point()?;
    let (w, h) = size?.ax_size()?;
    Some((x, y, w, h))
}

/// Attribute-name CFStrings and pre-built name arrays, made once per call.
pub(crate) struct Keys {
    pub title: Cf,
    pub desc: Cf,
    pub value: Cf,
    pub parent: Cf,
    pub focused_window: Cf,
    pub main_window: Cf,
    pub focused_ui: Cf,
    pub document: Cf,
    pub url: Cf,
    pub selected_text: Cf,
    pub selected_range: Cf,
    pub n_chars: Cf,
    pub string_for_range: Cf,
    pub position: Cf,
    pub size: Cf,
    pub manual_ax: Cf,
    pub marker_range_for_el: Cf,
    pub string_for_marker_range: Cf,
    pub selected_marker_range: Cf,
    /// [role, subrole]
    pub role_sub: Cf,
    /// [role, parent]
    pub role_parent: Cf,
    /// [role, subrole, value, children] for the page-text walk.
    pub walk: Cf,
    /// [role, subrole, identifier, description, children] for the browser BFS.
    pub bfs: Cf,
    /// [role, subrole, roledesc, title, description, value, url, position, size] for regions.
    pub info: Cf,
    /// [role, subrole, position, size, children] for region descent.
    pub frame_walk: Cf,
}

impl Keys {
    pub fn new() -> Option<Keys> {
        let s = cfstr;
        let role = s("AXRole")?;
        let subrole = s("AXSubrole")?;
        let title = s("AXTitle")?;
        let desc = s("AXDescription")?;
        let value = s("AXValue")?;
        let children = s("AXChildren")?;
        let ident = s("AXIdentifier")?;
        let roledesc = s("AXRoleDescription")?;
        let url = s("AXURL")?;
        let position = s("AXPosition")?;
        let size = s("AXSize")?;
        let role_sub = cfarray(&[&role, &subrole])?;
        let parent = s("AXParent")?;
        let role_parent = cfarray(&[&role, &parent])?;
        let walk = cfarray(&[&role, &subrole, &value, &children])?;
        let bfs = cfarray(&[&role, &subrole, &ident, &desc, &children])?;
        let info = cfarray(&[&role, &subrole, &roledesc, &title, &desc, &value, &url, &position, &size])?;
        let frame_walk = cfarray(&[&role, &subrole, &position, &size, &children])?;
        Some(Keys {
            focused_window: s("AXFocusedWindow")?,
            main_window: s("AXMainWindow")?,
            focused_ui: s("AXFocusedUIElement")?,
            document: s("AXDocument")?,
            selected_text: s("AXSelectedText")?,
            selected_range: s("AXSelectedTextRange")?,
            n_chars: s("AXNumberOfCharacters")?,
            string_for_range: s("AXStringForRange")?,
            manual_ax: s("AXManualAccessibility")?,
            marker_range_for_el: s("AXTextMarkerRangeForUIElement")?,
            string_for_marker_range: s("AXStringForTextMarkerRange")?,
            selected_marker_range: s("AXSelectedTextMarkerRange")?,
            title,
            desc,
            value,
            url,
            position,
            size,
            role_sub,
            role_parent,
            parent,
            walk,
            bfs,
            info,
            frame_walk,
        })
    }
}

pub(crate) fn is_secure_role(role: Option<&str>, subrole: Option<&str>) -> bool {
    role == Some("AXSecureTextField") || subrole == Some("AXSecureTextField")
}

// ---- CoreGraphics window list ----------------------------------------------------------------

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFTypeRef;
    static kCGWindowOwnerPID: CFTypeRef;
    static kCGWindowLayer: CFTypeRef;
}

/// Owner pids of on-screen, normal-layer windows, front to back, deduplicated.
/// Works without Screen Recording permission (only names need it).
pub(crate) fn window_order_pids() -> Vec<i32> {
    const ON_SCREEN_ONLY: u32 = 1 << 0;
    const EXCLUDE_DESKTOP: u32 = 1 << 4;
    let Some(list) = (unsafe { Cf::owned(CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0)) }) else {
        return Vec::new();
    };
    let (kpid, klayer) = unsafe { (kCGWindowOwnerPID, kCGWindowLayer) };
    let mut out: Vec<i32> = Vec::new();
    for w in list.array_items(2000) {
        let layer = w.dict_get(klayer).and_then(|n| n.as_i64()).unwrap_or(-1);
        let Some(pid) = w.dict_get(kpid).and_then(|n| n.as_i64()) else { continue };
        let pid = pid as i32;
        if layer == 0 && !out.contains(&pid) {
            out.push(pid);
        }
    }
    out
}
