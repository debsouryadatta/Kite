//! Small native helpers: overlay window setup, accessibility snapping, front app, permissions.

use std::ffi::{CString, c_void};

use objc2::rc::Retained;
use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior, NSWindowSharingType, NSWorkspace};

/// Configure the overlay NSWindow: above everything, on every Space and over full-screen apps,
/// click-through, no shadow, never captured in screenshots. Must run on the main thread.
pub unsafe fn configure_overlay(ns_window: *mut c_void) {
    let win: &NSWindow = unsafe { &*(ns_window as *const NSWindow) };
    {
        win.setLevel(1000); // NSScreenSaverWindowLevel
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        win.setIgnoresMouseEvents(true);
        win.setHasShadow(false);
        win.setSharingType(NSWindowSharingType::None);
        win.setHidesOnDeactivate(false);
    }
}

/// Debug only: let screenshots include the overlay (normally hidden from capture), so a
/// test can check where marks land. Must run on the main thread.
pub unsafe fn set_overlay_capturable(ns_window: *mut c_void, on: bool) {
    let win: &NSWindow = unsafe { &*(ns_window as *const NSWindow) };
    win.setSharingType(if on { NSWindowSharingType::ReadOnly } else { NSWindowSharingType::None });
}

/// Name and bundle id of the frontmost app.
pub fn front_app() -> (Option<String>, Option<String>) {
    let ws: Retained<NSWorkspace> = NSWorkspace::sharedWorkspace();
    match ws.frontmostApplication() {
        Some(app) => (app.localizedName().map(|n| n.to_string()), app.bundleIdentifier().map(|b| b.to_string())),
        None => (None, None),
    }
}

// ---- Accessibility (raw C API) -------------------------------------------------------------

type CFTypeRef = *const c_void;
type AXUIElementRef = *const c_void;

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
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
    static kAXTrustedCheckOptionPrompt: CFTypeRef;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyElementAtPosition(app: AXUIElementRef, x: f32, y: f32, out: *mut AXUIElementRef) -> i32;
    fn AXUIElementCopyAttributeValue(el: AXUIElementRef, attr: CFTypeRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, secs: f32) -> i32;
    fn AXValueGetValue(v: CFTypeRef, ty: u32, out: *mut c_void) -> bool;
    fn AXUIElementCopyActionNames(el: AXUIElementRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementGetPid(el: AXUIElementRef, pid: *mut i32) -> i32;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(r: CFTypeRef);
    fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const i8, enc: u32) -> CFTypeRef;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut i8, len: isize, enc: u32) -> bool;
    fn CFGetTypeID(r: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryCreate(alloc: CFTypeRef, keys: *const CFTypeRef, vals: *const CFTypeRef, n: isize, kcb: CFTypeRef, vcb: CFTypeRef) -> CFTypeRef;
    static kCFBooleanTrue: CFTypeRef;
    fn CFArrayGetCount(a: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    fn CFStringCompare(a: CFTypeRef, b: CFTypeRef, flags: usize) -> isize;
    static kCFTypeDictionaryKeyCallBacks: [u8; 48];
    static kCFTypeDictionaryValueCallBacks: [u8; 40];
}

const UTF8: u32 = 0x0800_0100;
const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;

pub fn ax_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Ask macOS to add Kite to Accessibility and show its "allow" prompt. This registers the exact
/// running build, so a stale entry from an older build gets replaced. Then open the pane.
pub fn request_ax() {
    if ax_trusted() {
        return;
    }
    request_ax_prompt_only();
    open_privacy_pane("accessibility");
}

/// Just the system "Kite would like to control this computer" prompt (adds Kite to the list).
pub fn request_ax_prompt_only() {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let vals = [kCFBooleanTrue];
        let dict = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const _ as CFTypeRef,
            &kCFTypeDictionaryValueCallBacks as *const _ as CFTypeRef,
        );
        AXIsProcessTrustedWithOptions(dict);
        if !dict.is_null() {
            CFRelease(dict);
        }
    }
}

struct CfStr(CFTypeRef);
impl CfStr {
    fn new(s: &str) -> Self {
        let c = CString::new(s).unwrap();
        Self(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
    }
}
impl Drop for CfStr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

unsafe fn attr(el: AXUIElementRef, name: &str) -> Option<CFTypeRef> {
    let key = CfStr::new(name);
    let mut out: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, key.0, &mut out) };
    if err == 0 && !out.is_null() { Some(out) } else { None }
}

unsafe fn attr_string(el: AXUIElementRef, name: &str) -> Option<String> {
    let v = unsafe { attr(el, name)? };
    let mut s = None;
    if unsafe { CFGetTypeID(v) == CFStringGetTypeID() } {
        let mut buf = vec![0i8; 512];
        if unsafe { CFStringGetCString(v, buf.as_mut_ptr(), buf.len() as isize, UTF8) } {
            s = Some(unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned());
        }
    }
    unsafe { CFRelease(v) };
    s
}

unsafe fn frame(el: AXUIElementRef) -> Option<(f64, f64, f64, f64)> {
    let pv = unsafe { attr(el, "AXPosition")? };
    let mut p = CGPoint::default();
    let okp = unsafe { AXValueGetValue(pv, AX_VALUE_CGPOINT, &mut p as *mut _ as *mut c_void) };
    unsafe { CFRelease(pv) };
    let sv = unsafe { attr(el, "AXSize")? };
    let mut s = CGSize::default();
    let oks = unsafe { AXValueGetValue(sv, AX_VALUE_CGSIZE, &mut s as *mut _ as *mut c_void) };
    unsafe { CFRelease(sv) };
    (okp && oks).then_some((p.x, p.y, s.w, s.h))
}

// Snapping rules: accept real controls (or anything with a press action), stop at big containers, and only
// snap when the control is small and actually overlaps what the model pointed at.
const CONTROL_ROLES: &[&str] = &[
    "AXButton", "AXLink", "AXMenuItem", "AXMenuBarItem", "AXMenuButton", "AXPopUpButton", "AXCheckBox",
    "AXRadioButton", "AXTextField", "AXTextArea", "AXSearchField", "AXComboBox", "AXDisclosureTriangle",
    "AXSlider", "AXIncrementor", "AXColorWell", "AXDockItem", "AXTab", "AXCell",
];
const STOP_ROLES: &[&str] = &[
    "AXWindow", "AXWebArea", "AXScrollArea", "AXSplitGroup", "AXApplication", "AXLayoutArea", "AXList",
    "AXTable", "AXOutline",
];

#[derive(Debug, Clone, serde::Serialize)]
pub struct Snapped {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub role: String,
    pub title: Option<String>,
}

unsafe fn has_press(el: AXUIElementRef) -> bool {
    let mut names: CFTypeRef = std::ptr::null();
    if unsafe { AXUIElementCopyActionNames(el, &mut names) } != 0 || names.is_null() {
        return false;
    }
    let press = CfStr::new("AXPress");
    let n = unsafe { CFArrayGetCount(names) };
    let found = (0..n).any(|i| unsafe { CFStringCompare(CFArrayGetValueAtIndex(names, i), press.0, 0) == 0 });
    unsafe { CFRelease(names) };
    found
}

/// Top-most element at a global point, skipping Kite's own (click-through) overlay: if the
/// system-wide hit lands on us, hit-test inside the frontmost app instead.
unsafe fn element_at(x: f64, y: f64) -> Option<AXUIElementRef> {
    unsafe {
        let sys = AXUIElementCreateSystemWide();
        AXUIElementSetMessagingTimeout(sys, 0.25);
        let mut el: AXUIElementRef = std::ptr::null();
        let err = AXUIElementCopyElementAtPosition(sys, x as f32, y as f32, &mut el);
        CFRelease(sys);
        if err == 0 && !el.is_null() {
            let mut pid = 0;
            AXUIElementGetPid(el, &mut pid);
            if pid != std::process::id() as i32 {
                return Some(el);
            }
            CFRelease(el);
        }
        let ws: Retained<NSWorkspace> = NSWorkspace::sharedWorkspace();
        let pid = ws.frontmostApplication().map(|a| a.processIdentifier())?;
        if pid == std::process::id() as i32 {
            return None;
        }
        let app = AXUIElementCreateApplication(pid);
        AXUIElementSetMessagingTimeout(app, 0.25);
        let mut el: AXUIElementRef = std::ptr::null();
        let err = AXUIElementCopyElementAtPosition(app, x as f32, y as f32, &mut el);
        CFRelease(app);
        (err == 0 && !el.is_null()).then_some(el)
    }
}

/// The bundle id of the app that owns the element at a global point (AX hit test; skips Kite's
/// overlay). Drive uses it to keep away from macOS permission and password prompts.
pub fn bundle_at(x: f64, y: f64) -> Option<String> {
    if !ax_trusted() {
        return None;
    }
    unsafe {
        let el = element_at(x, y)?;
        let mut pid = 0;
        AXUIElementGetPid(el, &mut pid);
        CFRelease(el);
        if pid <= 0 {
            return None;
        }
        objc2::rc::autoreleasepool(|_| {
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid).and_then(|a| a.bundleIdentifier()).map(|b| b.to_string())
        })
    }
}

/// Snap a point to the actionable control under it (global points, top-left origin).
pub fn snap(x: f64, y: f64) -> Option<Snapped> {
    snap_box(x, y, 0.0, 0.0, None)
}

/// Snap what the model pointed at — a box (cx, cy, w, h; w = h = 0 for a bare point), global
/// points — to the real control under it. `display_area` caps the control's size (≤ 25 %).
pub fn snap_box(cx: f64, cy: f64, w: f64, h: f64, display_area: Option<f64>) -> Option<Snapped> {
    if !ax_trusted() {
        return None;
    }
    let point_like = w < 2.0 || h < 2.0;
    let reference = display_area.unwrap_or(1440.0 * 900.0).max(w * h * 4.0);
    let (bx, by) = (cx - w / 2.0, cy - h / 2.0);
    unsafe {
        let mut cur = element_at(cx, cy)?;
        let mut result = None;
        for _ in 0..6 {
            let role = attr_string(cur, "AXRole").unwrap_or_default();
            if STOP_ROLES.contains(&role.as_str()) {
                break;
            }
            if CONTROL_ROLES.contains(&role.as_str()) || has_press(cur) {
                if let Some((fx, fy, fw, fh)) = frame(cur) {
                    let small = fw >= 8.0 && fh >= 8.0 && fw * fh <= 0.25 * reference && fw <= 600.0 && fh <= 200.0;
                    let fits = if point_like {
                        // The point must sit inside the control grown by 12 pt.
                        cx >= fx - 12.0 && cx <= fx + fw + 12.0 && cy >= fy - 12.0 && cy <= fy + fh + 12.0
                    } else {
                        let ix = (bx + w).min(fx + fw) - bx.max(fx);
                        let iy = (by + h).min(fy + fh) - by.max(fy);
                        let inter = ix.max(0.0) * iy.max(0.0);
                        inter / (w * h).min(fw * fh).max(1.0) >= 0.1
                    };
                    if small && fits {
                        let title = attr_string(cur, "AXTitle").or_else(|| attr_string(cur, "AXDescription"));
                        result = Some(Snapped { x: fx, y: fy, w: fw, h: fh, role, title });
                        break;
                    }
                }
            }
            let Some(parent) = attr(cur, "AXParent") else { break };
            CFRelease(cur);
            cur = parent;
        }
        CFRelease(cur);
        result
    }
}

pub fn open_privacy_pane(kind: &str) {
    let anchor = match kind {
        "screen" => "Privacy_ScreenCapture",
        "accessibility" => "Privacy_Accessibility",
        "input" => "Privacy_ListenEvent",
        "microphone" => "Privacy_Microphone",
        "speech" => "Privacy_SpeechRecognition",
        "automation" => "Privacy_Automation",
        _ => "Privacy",
    };
    let _ = std::process::Command::new("open")
        .arg(format!("x-apple.systempreferences:com.apple.preference.security?{anchor}"))
        .spawn();
}

// ---- Microphone permission (AVCaptureDevice) -----------------------------------------------

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static objc2_foundation::NSString;
}

/// "granted" | "denied" | "restricted" | "not_determined"
pub fn mic_authorization() -> &'static str {
    let Some(cls) = objc2::runtime::AnyClass::get(c"AVCaptureDevice") else { return "unknown" };
    let st: isize = unsafe { objc2::msg_send![cls, authorizationStatusForMediaType: AVMediaTypeAudio] };
    match st {
        0 => "not_determined",
        1 => "restricted",
        2 => "denied",
        3 => "granted",
        _ => "unknown",
    }
}

/// Show the system microphone prompt (or open the pane if it was already answered).
pub fn request_mic() {
    if mic_authorization() != "not_determined" {
        open_privacy_pane("microphone");
        return;
    }
    let Some(cls) = objc2::runtime::AnyClass::get(c"AVCaptureDevice") else { return };
    let block = block2::RcBlock::new(|granted: objc2::runtime::Bool| tracing::info!("microphone access: {}", granted.as_bool()));
    unsafe {
        let _: () = objc2::msg_send![cls, requestAccessForMediaType: AVMediaTypeAudio, completionHandler: &*block];
    }
}

/// Watch app activations (NSWorkspace didActivateApplication) and hand each (bundle id, name)
/// to `on_activate` on a background thread. The observer lives for the whole app run.
pub fn watch_app_activations(on_activate: impl Fn(String, String) + Send + 'static) {
    use std::ptr::NonNull;

    use objc2_app_kit::{NSRunningApplication, NSWorkspaceApplicationKey, NSWorkspaceDidActivateApplicationNotification};
    use objc2_foundation::NSNotification;

    let (tx, rx) = std::sync::mpsc::channel::<(String, String)>();
    std::thread::Builder::new()
        .name("kite-recent-apps".into())
        .spawn(move || {
            while let Ok((bundle, name)) = rx.recv() {
                on_activate(bundle, name);
            }
        })
        .ok();
    let tx = std::sync::Mutex::new(tx);
    let block = block2::RcBlock::new(move |n: NonNull<NSNotification>| {
        // SAFETY: AppKit hands us a valid notification for the duration of the call.
        let n = unsafe { n.as_ref() };
        let Some(info) = n.userInfo() else { return };
        let Some(obj) = (unsafe { info.objectForKey(NSWorkspaceApplicationKey) }) else { return };
        let Ok(app) = obj.downcast::<NSRunningApplication>() else { return };
        let me = std::process::id() as i32;
        // Only regular (Dock) apps, never Kite itself or system agents (SecurityAgent, …).
        if app.processIdentifier() == me || app.activationPolicy() != objc2_app_kit::NSApplicationActivationPolicy::Regular {
            return;
        }
        let bundle = app.bundleIdentifier().map(|b| b.to_string()).unwrap_or_default();
        let name = app.localizedName().map(|b| b.to_string()).unwrap_or_default();
        if !bundle.is_empty() {
            let _ = tx.lock().unwrap().send((bundle, name));
        }
    });
    let ws = NSWorkspace::sharedWorkspace();
    let center = ws.notificationCenter();
    // SAFETY: the block is 'static and only sends on a channel; a nil queue runs it on the
    // posting (main) thread.
    let token = unsafe { center.addObserverForName_object_queue_usingBlock(Some(NSWorkspaceDidActivateApplicationNotification), None, None, &block) };
    std::mem::forget(token);
}

/// Process id of the frontmost app.
pub fn frontmost_pid() -> Option<i32> {
    NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier())
}

/// Bring the app with this pid back to the front (after the overlay borrowed key focus).
pub fn activate_pid(pid: i32) {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        #[allow(deprecated)]
        app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
    }
}

/// The NSWindow number (for `screencapture -l` in tests).
pub unsafe fn window_number(ns_window: *mut c_void) -> isize {
    let win: &NSWindow = unsafe { &*(ns_window as *const NSWindow) };
    win.windowNumber()
}
