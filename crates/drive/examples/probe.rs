//! Safe manual check for `drive`.
//!
//!   cargo run -p drive --example probe            # TextEdit typing test
//!   cargo run -p drive --example probe -- --watch # print handback events for 10 s
//!
//! The TextEdit test opens a new blank TextEdit document, checks (through Accessibility) that
//! the focused element really is that document's text area, glides the cursor over the window
//! (no clicks), types a line, presses cmd+a, reads the text back, closes the document without
//! saving and puts the cursor back. It never clicks, and never types anywhere but TextEdit.

use std::ffi::{CStr, CString, c_void};
use std::time::{Duration, Instant};

use drive::{Action, Handback, Opts, WatchCfg, Watcher, applescript_quote, perform, run_applescript};

type CFTypeRef = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(el: CFTypeRef, attr: CFTypeRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementGetPid(el: CFTypeRef, pid: *mut i32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(r: CFTypeRef);
    fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const i8, enc: u32) -> CFTypeRef;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut i8, len: isize, enc: u32) -> bool;
    fn CFGetTypeID(r: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
}

const UTF8: u32 = 0x0800_0100;
const TEXTEDIT: &str = "com.apple.TextEdit";

/// Owned CF reference.
struct Cf(CFTypeRef);
impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn cfstr(s: &str) -> Cf {
    let c = CString::new(s).expect("no NUL");
    Cf(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
}

fn ax_attr(el: CFTypeRef, name: &str) -> Option<Cf> {
    let key = cfstr(name);
    let mut out: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, key.0, &mut out) };
    (err == 0 && !out.is_null()).then_some(Cf(out))
}

fn ax_string(el: CFTypeRef, name: &str) -> Option<String> {
    let v = ax_attr(el, name)?;
    if unsafe { CFGetTypeID(v.0) } != unsafe { CFStringGetTypeID() } {
        return None;
    }
    let mut buf = vec![0i8; 256];
    unsafe { CFStringGetCString(v.0, buf.as_mut_ptr(), buf.len() as isize, UTF8) }
        .then(|| unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned())
}

/// (pid of the focused app, role of the focused element).
fn focused() -> Option<(i32, String)> {
    let sys = Cf(unsafe { AXUIElementCreateSystemWide() });
    let app = ax_attr(sys.0, "AXFocusedApplication")?;
    let mut pid = 0;
    if unsafe { AXUIElementGetPid(app.0, &mut pid) } != 0 {
        return None;
    }
    let el = ax_attr(app.0, "AXFocusedUIElement")?;
    Some((pid, ax_string(el.0, "AXRole").unwrap_or_default()))
}

/// Selected text of the focused element (short strings only).
fn focused_selection() -> Option<String> {
    let sys = Cf(unsafe { AXUIElementCreateSystemWide() });
    let el = ax_attr(sys.0, "AXFocusedUIElement")?;
    ax_string(el.0, "AXSelectedText")
}

fn ensure_textedit_focus(pid: i32) -> anyhow::Result<()> {
    match focused() {
        Some((p, role)) if p == pid && role == "AXTextArea" => Ok(()),
        other => anyhow::bail!("focus is not a TextEdit text area ({other:?}); refusing to type"),
    }
}

fn textedit_pid() -> Option<i32> {
    let out = std::process::Command::new("/usr/bin/pgrep").args(["-x", "TextEdit"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().next()?.trim().parse().ok()
}

fn as_te(body: &str) -> anyhow::Result<String> {
    run_applescript(&format!("tell application id \"{TEXTEDIT}\"\n{body}\nend tell"), 15_000)
}

fn watch_mode() -> anyhow::Result<()> {
    println!("listen-only watcher for 10 s: move the mouse a lot (pause), rest 1.2 s (resume), then click/press a key/scroll/Esc (stop)");
    println!("input monitoring allowed: {}", drive::can_listen_events());
    let (w, rx) = Watcher::start(WatchCfg::default())?;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(10) {
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(100)) {
            println!("{:>6} ms  {ev:?}", t0.elapsed().as_millis());
        }
    }
    let t = Instant::now();
    w.stop();
    println!("watcher stopped in {} ms", t.elapsed().as_millis());
    Ok(())
}

fn textedit_mode() -> anyhow::Result<()> {
    println!("post-event (Accessibility) allowed: {}", drive::can_post_events());
    println!("AX trusted: {}", unsafe { AXIsProcessTrusted() });
    if !drive::can_post_events() || !unsafe { AXIsProcessTrusted() } {
        anyhow::bail!("this terminal app needs Accessibility permission to post events; nothing was done");
    }
    let start_cursor = drive::cursor_position();
    println!("cursor at start: {start_cursor:?}");
    let was_running = textedit_pid().is_some();

    let doc = as_te("activate\nset d to make new document\nreturn name of d")?;
    println!("opened TextEdit document {doc:?} (TextEdit was running before: {was_running})");
    std::thread::sleep(Duration::from_millis(1200));

    let result = drive_textedit(&doc);

    // Always clean up: close our document without saving, restore the cursor.
    let close = as_te(&format!("close (every document whose name is {}) saving no", applescript_quote(&doc)));
    println!("closed document without saving: {}", close.map(|_| "ok".to_string()).unwrap_or_else(|e| format!("FAILED: {e}")));
    if !was_running {
        let left = as_te("count documents").unwrap_or_default();
        if left.trim() == "0" {
            let _ = as_te("quit");
            println!("quit TextEdit (it was not running before)");
        }
    }
    if let Some((x, y)) = start_cursor {
        perform(&Action::Move { x, y }, &Opts::default())?;
        println!("cursor restored to {:?}", drive::cursor_position());
    }
    result
}

fn drive_textedit(doc: &str) -> anyhow::Result<()> {
    let Some(pid) = textedit_pid() else { anyhow::bail!("TextEdit is not running") };
    ensure_textedit_focus(pid)?;
    println!("focus check: TextEdit text area (pid {pid})");

    // Watch our own events: none of them may count as the user's.
    let watcher = Watcher::start(WatchCfg::default());
    let (watcher, rx) = match watcher {
        Ok((w, rx)) => (Some(w), Some(rx)),
        Err(e) => {
            println!("watcher unavailable: {e}");
            (None, None)
        }
    };

    // Glide over the document window (no click).
    let bounds = as_te(&format!("get bounds of (first window whose name is {})", applescript_quote(doc)))?;
    let b: Vec<f64> = bounds.split(',').filter_map(|s| s.trim().parse().ok()).collect();
    if b.len() == 4 {
        let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
        let t = Instant::now();
        perform(&Action::Move { x: cx, y: cy }, &Opts::default())?;
        println!("glide to window centre {cx:.0},{cy:.0} took {} ms; cursor now {:?}", t.elapsed().as_millis(), drive::cursor_position());
    }

    let text = "Hello from Kite drive ✓\n";
    ensure_textedit_focus(pid)?;
    let t = Instant::now();
    perform(&Action::Type { text: text.into() }, &Opts::default())?;
    println!("typed {} chars in {} ms", text.chars().count(), t.elapsed().as_millis());
    std::thread::sleep(Duration::from_millis(300));

    perform(&Action::Key { combo: "cmd+a".into() }, &Opts::default())?;
    std::thread::sleep(Duration::from_millis(300));
    println!("pressed cmd+a; selected text now: {:?}", focused_selection());

    let got = as_te(&format!("get text of (first document whose name is {})", applescript_quote(doc)))?;
    println!("document text now: {got:?}");
    let ok = got.trim_end() == text.trim_end();
    println!("TYPING {}", if ok { "OK" } else { "MISMATCH" });

    if let (Some(w), Some(rx)) = (watcher, rx) {
        w.stop();
        let evs: Vec<Handback> = rx.try_iter().collect();
        println!("watcher events during Kite's own input (want none): {evs:?}");
    }
    if !ok {
        anyhow::bail!("typed text did not match");
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    if std::env::args().any(|a| a == "--watch") { watch_mode() } else { textedit_mode() }
}
