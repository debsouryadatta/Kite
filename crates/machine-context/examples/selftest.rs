//! Live AX self-test that needs no Accessibility permission: a process may always read its
//! own accessibility tree. Opens one window (title, represented file → AXDocument) with a text
//! view (selected text) and a secure text field, then from a background thread checks
//! gather_for_pid()/elements_in_rect() on itself and the secure-field path. Exits by itself.
//!
//!   cargo run -p machine-context --example selftest
//!
//! (Browser pages can't be self-tested: WebKit only exposes web content to an external,
//! trusted AX client. Use examples/probe.rs with Safari/Chrome from a trusted terminal.)

use std::ffi::c_void;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSScreen, NSSecureTextField, NSTextView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSObjectNSThreadPerformAdditions, NSPoint, NSRange, NSRect, NSSize, NSString, NSURL, ns_string};

use machine_context::{GatherOpts, MachineContext, elements_in_rect_allow_self, gather_for_pid, render_for_prompt};

unsafe extern "C" {
    static _dispatch_main_q: u8;
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
}

extern "C" fn block_main_thread(_: *mut c_void) {
    std::thread::sleep(Duration::from_secs(3));
}

fn check(name: &str, ok: bool, failures: &mut u32) {
    println!("  [{}] {name}", if ok { "ok" } else { "FAIL" });
    if !ok {
        *failures += 1;
    }
}

fn main() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let dir = std::env::temp_dir().join(format!("mc-selftest-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let doc_path = dir.join("selftest notes.txt");
    let _ = std::fs::write(&doc_path, "Selftest document body: the represented file of the window.");

    let frame = NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(600.0, 220.0));
    let win = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { win.setReleasedWhenClosed(false) };
    win.setTitle(ns_string!("Kite selftest"));
    win.setRepresentedURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(&doc_path.to_string_lossy()))));
    let Some(content) = win.contentView() else { return };

    let tv = NSTextView::initWithFrame(NSTextView::alloc(mtm), NSRect::new(NSPoint::new(0.0, 100.0), NSSize::new(600.0, 120.0)));
    tv.setString(ns_string!("The quick brown fox jumps over the lazy dog. Kite selection test, with some text after."));
    content.addSubview(&tv);

    let secure = NSSecureTextField::initWithFrame(
        NSSecureTextField::alloc(mtm),
        NSRect::new(NSPoint::new(20.0, 40.0), NSSize::new(300.0, 24.0)),
    );
    secure.setStringValue(ns_string!("pw-in-native-field"));
    content.addSubview(&secure);

    win.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    win.makeFirstResponder(Some(&tv));
    tv.setSelectedRange(NSRange::new(4, 15)); // "quick brown fox"

    // AX rect of the text view: global top-left coordinates.
    let screen_h = NSScreen::mainScreen(mtm).map(|s| s.frame().size.height).unwrap_or(900.0);
    let cf = win.contentRectForFrameRect(win.frame());
    let tv_rect = (cf.origin.x, screen_h - (cf.origin.y + cf.size.height), 600.0, 120.0);

    let win_ptr = Retained::as_ptr(&win) as usize;
    let secure_ptr = Retained::as_ptr(&secure) as usize;
    let pid = std::process::id() as i32;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        let mut failures = 0;
        let o = GatherOpts::default();

        let mut times = Vec::new();
        let mut c = MachineContext::default();
        for _ in 0..3 {
            let t = Instant::now();
            c = gather_for_pid(&o, pid);
            times.push(t.elapsed());
        }
        println!("gather_for_pid (cold, warm, warm): {times:?}");
        println!("  window={:?} secure={}", c.window_title, c.secure_field_focused);
        println!("  document={:?}", c.document.as_ref().map(|d| (d.kind, d.chars_total)));
        println!("  selection={:?}", c.selection);
        check("window title", c.window_title.as_deref() == Some("Kite selftest"), &mut failures);
        check(
            "document via AXDocument",
            c.document.as_ref().is_some_and(|d| d.text.starts_with("Selftest document body")),
            &mut failures,
        );
        check("selected text", c.selection.as_ref().is_some_and(|s| s.text == "quick brown fox"), &mut failures);
        check(
            "text before/after",
            c.selection.as_ref().is_some_and(|s| s.before == "The " && s.after.starts_with(" jumps over")),
            &mut failures,
        );
        check("not secure", !c.secure_field_focused, &mut failures);
        check("budget", times.iter().all(|t| *t < Duration::from_millis(250)), &mut failures);
        for l in render_for_prompt(&c, 1500) {
            println!("  > {}", l.chars().take(140).collect::<String>());
        }

        let t = Instant::now();
        let els = elements_in_rect_allow_self(tv_rect, 20);
        println!("elements_in_rect(text view) {:?}: {}", t.elapsed(), els.len());
        for e in &els {
            println!("  {} {:?} value={:?}", e.role, e.label, e.value.as_deref().map(|v| v.chars().take(50).collect::<String>()));
        }
        check(
            "region finds the text view",
            els.iter().any(|e| e.value.as_deref().is_some_and(|v| v.contains("quick brown fox"))),
            &mut failures,
        );

        // Focus the native secure field (on the main thread), then gather again.
        unsafe {
            let win = &*(win_ptr as *const NSWindow);
            let secure = &*(secure_ptr as *const AnyObject);
            win.performSelectorOnMainThread_withObject_waitUntilDone(sel!(makeFirstResponder:), Some(secure), true);
        }
        std::thread::sleep(Duration::from_millis(200));
        let c2 = gather_for_pid(&o, pid);
        println!("after focusing the secure field: secure={} selection={:?}", c2.secure_field_focused, c2.selection);
        check("secure field detected", c2.secure_field_focused, &mut failures);
        check("secure selection empty", c2.selection.as_ref().is_some_and(|s| s.secure && s.text.is_empty()), &mut failures);
        check("render hides secure", !render_for_prompt(&c2, 5000).join("\n").contains("pw-in-native-field"), &mut failures);
        let t = Instant::now();
        let els = elements_in_rect_allow_self((tv_rect.0, tv_rect.1, 600.0, 220.0), 40);
        println!("elements_in_rect(whole window) {:?}: {}", t.elapsed(), els.len());
        for e in &els {
            println!("  {} {:?} value={:?}", e.role, e.label, e.value.as_deref().map(|v| v.chars().take(50).collect::<String>()));
        }
        check(
            "region never shows the password",
            !els.iter().any(|e| e.value.as_deref().is_some_and(|v| v.contains("pw-in")) || e.label.contains("pw-in")),
            &mut failures,
        );

        // Keep our main thread busy and gather again. (In-process AX doesn't need the main
        // thread, so this is only a smoke test; a truly hung *other* app is bounded by the
        // per-element messaging timeouts, which need a trusted client to exercise.)
        unsafe { dispatch_async_f(&raw const _dispatch_main_q as *const c_void, std::ptr::null_mut(), block_main_thread) };
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        let c3 = gather_for_pid(&GatherOpts::default(), pid);
        let hung = t.elapsed();
        println!("gather while our main thread is busy: {hung:?} window={:?}", c3.window_title);
        check("busy main thread: gather returns within budget", hung < Duration::from_millis(330), &mut failures);
        let t = Instant::now();
        let _ = elements_in_rect_allow_self(tv_rect, 20);
        let hung_rect = t.elapsed();
        println!("elements_in_rect while busy: {hung_rect:?}");
        check("busy main thread: region returns on time", hung_rect < Duration::from_millis(400), &mut failures);

        println!("{}", if failures == 0 { "SELFTEST PASSED".to_string() } else { format!("SELFTEST: {failures} FAILED") });
        let _ = std::fs::remove_dir_all(&dir);
        std::process::exit(if failures == 0 { 0 } else { 1 });
    });
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        println!("selftest timed out");
        std::process::exit(2);
    });
    app.run();
}
