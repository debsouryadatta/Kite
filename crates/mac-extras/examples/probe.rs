//! Manual check for mac-extras. Safe by default (read-only).
//!
//!   cargo run -p mac-extras --example probe                       # status report
//!   cargo run -p mac-extras --example probe -- --insert "hello"   # insert into the focused field after 3 s
//!       [--paste]            force the clipboard path
//!       [--delay-ms N]       wait N ms instead of 3000
//!       [--check-clipboard]  verify the clipboard text is restored exactly (never printed)
//!   cargo run -p mac-extras --example probe -- --secure-input-test # EnableSecureEventInput in this process
//!   cargo run -p mac-extras --example probe -- --clipboard-roundtrip # real NSPasteboard save/write/restore, no keys
//!   cargo run -p mac-extras --example probe -- --login-test        # register (refused: not an .app) then unregister
//!   cargo run -p mac-extras --example probe -- --watch             # quiet_state every second (Ctrl-C)

use std::time::{Duration, Instant};

use mac_extras::*;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let val = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let me = std::process::id() as i32;

    if let Some(text) = val("--insert") {
        let delay = val("--delay-ms").and_then(|d| d.parse().ok()).unwrap_or(3000u64);
        let check = has("--check-clipboard");
        let before = if check { testing::clipboard_text() } else { None };
        eprintln!("focus the target field; inserting in {delay} ms…");
        std::thread::sleep(Duration::from_millis(delay));
        println!("focused_is_secure: {}", focused_is_secure());
        let opts = InsertOpts { force_paste: has("--paste"), ..Default::default() };
        let t = Instant::now();
        let res = insert_text_with(&text, opts);
        println!("insert_text: {res:?} in {} ms", t.elapsed().as_millis());
        if check {
            let after = testing::clipboard_text();
            println!(
                "clipboard text restored exactly: {} (had text before: {})",
                before == after,
                before.is_some()
            );
        }
        return;
    }

    if has("--secure-input-test") {
        println!("before: enabled={} owner={:?}", testing::secure_input_enabled(), testing::secure_input_owner_pid());
        unsafe { EnableSecureEventInput() };
        println!(
            "enabled in pid {me}: enabled={} owner={:?} focused_is_secure={}",
            testing::secure_input_enabled(),
            testing::secure_input_owner_pid(),
            focused_is_secure()
        );
        unsafe { DisableSecureEventInput() };
        println!("after: enabled={} owner={:?}", testing::secure_input_enabled(), testing::secure_input_owner_pid());
        return;
    }

    if has("--clipboard-roundtrip") {
        println!("pasteboard accessBehavior: {:?}", testing::pasteboard_access_behavior());
        match testing::clipboard_roundtrip("kite clipboard round trip") {
            Ok((items, types, seen, same, readable)) => println!(
                "saved {items} item(s) / {types} type(s), readable={readable}; our text visible={seen}; restored identical={same}"
            ),
            Err(e) => println!("round trip failed: {e:#}"),
        }
        return;
    }

    if has("--layout-test") {
        for id in ["com.apple.keylayout.ABC", "com.apple.keylayout.US", "com.apple.keylayout.Dvorak", "com.apple.keylayout.DVORAK-QWERTYCMD", "com.apple.keylayout.French", "com.apple.keylayout.Colemak"] {
            println!("{id}: {:?}", testing::paste_keycode_for_layout(id));
        }
        return;
    }

    if has("--login-test") {
        println!("status before: {:?}", login_item_status());
        let r = set_login_item(true);
        println!("set_login_item(true): {r:?}");
        println!("status after register: {:?}", login_item_status());
        // Always try to undo, whatever happened above.
        let r = set_login_item(false);
        println!("set_login_item(false): {r:?}");
        println!("status after unregister: {:?} (enabled={})", login_item_status(), login_item_enabled());
        return;
    }

    if has("--watch") {
        loop {
            let r = quiet_report(me, false);
            println!("{:?} reason={:?} {} us", r.quiet, r.quiet.reason(), r.elapsed_us);
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    let t = Instant::now();
    println!("focused_is_secure: {} ({} ms)", focused_is_secure(), t.elapsed().as_millis());
    let first = quiet_report(me, false);
    let r = quiet_report(me, false);
    println!("quiet_state: {:?} reason={:?}", r.quiet, r.quiet.reason());
    println!("  first call {} us (CoreAudio HAL init), warm call {} us", first.elapsed_us, r.elapsed_us);
    println!("  mic users: {:?}", r.mic_users);
    println!("  default input running: {}", r.default_input_running);
    println!("  share windows: {:?}, remote session: {}", r.share_windows, r.remote_screen_session);
    println!("  window titles visible (Screen Recording): {}", r.window_titles_visible);
    println!("  focus: {:?}", r.focus);
    println!("login item: status={:?} enabled={}", login_item_status(), login_item_enabled());
    println!("secure input: enabled={} owner={:?}", testing::secure_input_enabled(), testing::secure_input_owner_pid());
    let t = Instant::now();
    let main_kc = testing::paste_keycode();
    let bg = std::thread::spawn(|| {
        let t = Instant::now();
        (testing::paste_keycode(), t.elapsed().as_millis())
    })
    .join()
    .unwrap_or((0, 0));
    println!(
        "paste key code: main thread {main_kc} ({} ms); background thread {} ({} ms, no main run loop here so expect the 250 ms fallback)",
        t.elapsed().as_millis(),
        bg.0,
        bg.1
    );
    println!("permissions: ax_trusted={} can_post_events={}", testing::ax_trusted(), testing::can_post_events());
}
