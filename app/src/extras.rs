//! I3 glue for the smaller actions and extras: quick opens and music (A6/A7), dictation (F1),
//! quiet mode (F2) and the login item (F4). Everything blocking runs on blocking threads; the
//! push-to-talk path only reads cached state ([`Core::quiet_now`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::core::Core;
use crate::settings::Settings;

// ---- quiet mode (F2) -------------------------------------------------------------------------

/// The cached quiet state (polled every 2 s off the main thread).
#[derive(Debug, Default, Clone)]
pub struct QuietNow {
    pub on: bool,
    /// "call" | "share" | "focus" (the overlay chip maps these), or free text.
    pub reason: Option<String>,
    /// Debug socket: force quiet on or off ("call", "share", …) regardless of detection.
    pub forced: Option<(bool, String)>,
    pub detected: Option<mac_extras::Quiet>,
    pub checked: Option<Instant>,
}

/// Which detected reason applies under the user's settings.
pub fn quiet_reason(s: &Settings, q: &mac_extras::Quiet) -> Option<&'static str> {
    if q.on_call && s.quiet_on_calls {
        Some("call")
    } else if q.screen_sharing && s.quiet_on_share {
        Some("share")
    } else if q.focus_mode && s.quiet_on_focus {
        Some("focus")
    } else {
        None
    }
}

/// Poll `mac_extras::quiet_state` every 2 s (about 9 ms each, on a blocking thread) and emit
/// `quiet {on, reason}` whenever it changes. Skipped while every quiet switch is off.
pub fn start_quiet_poller(core: &Arc<Core>) {
    let c = core.clone();
    tokio::spawn(async move {
        let own = std::process::id() as i32;
        loop {
            let s = c.settings();
            let forced = c.quiet.lock().unwrap().forced.clone();
            let any = s.quiet_on_calls || s.quiet_on_share || s.quiet_on_focus;
            let detected = if any {
                let mine = c.is_holding() || c.dict.on.load(Ordering::SeqCst);
                tokio::task::spawn_blocking(move || mac_extras::quiet_state(own, mine)).await.ok()
            } else {
                None
            };
            let (on, reason) = match (&forced, &detected) {
                (Some((on, why)), _) => (*on, on.then(|| why.clone())),
                (None, Some(q)) => match quiet_reason(&s, q) {
                    Some(r) => (true, Some(r.to_string())),
                    None => (false, None),
                },
                (None, None) => (false, None),
            };
            let changed = {
                let mut g = c.quiet.lock().unwrap();
                let changed = g.on != on || (on && g.reason != reason);
                g.on = on;
                g.reason = reason.clone();
                g.detected = detected;
                g.checked = Some(Instant::now());
                changed
            };
            if changed {
                tracing::info!("quiet: {} ({})", if on { "on" } else { "off" }, reason.as_deref().unwrap_or("-"));
                c.broadcast(json!({"type": "quiet", "on": on, "reason": reason.unwrap_or_default()}));
                if on {
                    c.neural.interrupt();
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

// ---- dictation (F1) --------------------------------------------------------------------------

/// Hold the dictation key (alone, [`DictKey::hold`]), speak, let go: the words are typed at the
/// cursor of the field that had focus when dictation started.
#[derive(Default)]
pub struct Dictation {
    seq: AtomicU64,
    down: AtomicBool,
    /// Speech-to-text is running for dictation.
    pub on: AtomicBool,
    /// Serializes "start listening" against the key-up (L4): a release can't slip between the
    /// hold check and `on = true` and leave the mic open.
    gate: std::sync::Mutex<()>,
    /// Where the words go: the app and field focused when dictation started (L2).
    target: std::sync::Mutex<Option<mac_extras::FocusTarget>>,
    /// Logged once per layout change: Right ⌥ is AltGr here, so it doesn't dictate.
    altgr_noted: AtomicBool,
}

use crate::mac::hotkey::DictKey;

pub fn on_dict_key(core: &Arc<Core>, down: bool) {
    let d = &core.dict;
    let _g = d.gate.lock().unwrap();
    let g = d.seq.fetch_add(1, Ordering::SeqCst) + 1;
    d.down.store(down, Ordering::SeqCst);
    if down {
        let c = core.clone();
        let hold = DictKey::from_setting(&core.settings().dictation_key).hold();
        tokio::spawn(async move {
            tokio::time::sleep(hold).await;
            if c.dict.seq.load(Ordering::SeqCst) != g || !c.dict.down.load(Ordering::SeqCst) {
                return; // a tap, or another key joined in: the key works as usual
            }
            start_dictation(&c, g).await;
        });
    } else if d.on.swap(false, Ordering::SeqCst) {
        let c = core.clone();
        tokio::spawn(async move { finish_dictation(&c).await });
    }
}

/// Another key or modifier joined the dictation key: it's a shortcut, not dictation.
pub fn on_dict_abort(core: &Arc<Core>) {
    let d = &core.dict;
    let _g = d.gate.lock().unwrap();
    d.seq.fetch_add(1, Ordering::SeqCst);
    d.down.store(false, Ordering::SeqCst);
    if d.on.swap(false, Ordering::SeqCst) {
        core.stt.cancel();
        d.target.lock().unwrap().take();
        core.emit(json!({"type": "dictation", "state": "off"}));
        tracing::info!("dictation: cancelled (another key)");
    }
}

/// Right ⌥ on a layout that needs ⌥ for everyday symbols (German `@` = ⌥L …) is AltGr: holding
/// it is typing, so it never dictates there (M6). Unknown layout → treat it as AltGr (safe).
/// Blocking (a main-thread hop of up to 250 ms): call from a blocking thread. A layout that can't
/// be read in time uses the last answer.
pub fn right_option_is_altgr() -> bool {
    use std::sync::atomic::AtomicU8;
    static LAST: AtomicU8 = AtomicU8::new(0); // 0 unknown, 1 no, 2 yes
    match mac_extras::option_key_types_symbols() {
        Some(v) => {
            LAST.store(if v { 2 } else { 1 }, Ordering::SeqCst);
            v
        }
        None => LAST.load(Ordering::SeqCst) != 1,
    }
}

async fn start_dictation(c: &Arc<Core>, g: u64) {
    let key = DictKey::from_setting(&c.settings().dictation_key);
    if key == DictKey::Off || c.is_holding() || c.talk.is_on().await || c.drive.is_acting() {
        return;
    }
    if key == DictKey::RightOption {
        let altgr = tokio::task::spawn_blocking(right_option_is_altgr).await.unwrap_or(true);
        if altgr {
            if !c.dict.altgr_noted.swap(true, Ordering::SeqCst) {
                tracing::info!("dictation: Right ⌥ types characters on this keyboard layout, so it doesn't dictate (pick Right ⌘ or fn in Settings)");
            }
            return;
        }
        c.dict.altgr_noted.store(false, Ordering::SeqCst);
    }
    // F3: never type into a password field (checked before listening, and again before typing).
    let Ok((secure, target)) = tokio::task::spawn_blocking(|| (mac_extras::focused_is_secure(), mac_extras::FocusTarget::now())).await else { return };
    if secure {
        if c.dict.seq.load(Ordering::SeqCst) == g {
            c.emit(json!({"type": "dictation", "state": "refused"}));
            c.emit(json!({"type": "toast", "message": "That's a password field, so dictation won't type there."}));
        }
        return;
    }
    let app = crate::mac::native::front_app().0;
    let hints = c.speech_hints(app.as_deref());
    {
        // Check and start under the gate: a key-up now either came first (we don't start) or
        // comes after `on` is set (and finishes this dictation).
        let _g = c.dict.gate.lock().unwrap();
        if c.dict.seq.load(Ordering::SeqCst) != g || !c.dict.down.load(Ordering::SeqCst) {
            return;
        }
        *c.dict.target.lock().unwrap() = Some(target);
        c.dict.on.store(true, Ordering::SeqCst);
        c.partial.send_replace(String::new());
        c.stt.start(hints);
    }
    c.emit(json!({"type": "dictation", "state": "listening"}));
    tracing::info!("dictation: listening");
}

async fn finish_dictation(c: &Arc<Core>) {
    c.emit(json!({"type": "dictation", "state": "inserting"}));
    let stt = c.stt.clone();
    let text = tokio::task::spawn_blocking(move || stt.stop()).await.unwrap_or_default();
    let text = text.trim().to_owned();
    let target = c.dict.target.lock().unwrap().take();
    if text.is_empty() {
        c.emit(json!({"type": "dictation", "state": "off", "note": "Didn't catch that"}));
        return;
    }
    match insert_into(&text, target).await {
        Ok(method) => {
            let kept = method["clipboard"] == "kept_unconfirmed";
            c.emit(json!({"type": "dictation", "state": "done", "chars": text.chars().count(), "method": method}));
            if kept {
                c.emit(json!({"type": "toast", "message": "I couldn't see the text arrive, so it's on your clipboard: press ⌘V to paste it."}));
            }
        }
        Err(e) => {
            c.emit(json!({"type": "dictation", "state": "off"}));
            c.emit(json!({"type": "toast", "message": e}));
        }
    }
}

/// Type `text` at the cursor (AX insert, or paste with the clipboard restored). Refuses
/// password fields. Also the debug socket's `dictate` command.
pub async fn insert(text: &str) -> Result<Value, String> {
    insert_into(text, None).await
}

/// [`insert`], refused if focus moved away from `target` (another app or field) since it was read.
async fn insert_into(text: &str, target: Option<mac_extras::FocusTarget>) -> Result<Value, String> {
    let t = text.to_owned();
    let r = tokio::task::spawn_blocking(move || {
        if target.as_ref().is_some_and(|f| !f.still_focused()) {
            return Err("You switched to another app or field, so I didn't type it there.".to_string());
        }
        if mac_extras::focused_is_secure() {
            return Err("That's a password field, so Kite won't type there.".to_string());
        }
        mac_extras::insert_text(&t).map_err(|e| {
            let m = e.to_string();
            if m.contains("password") || m.contains("secure") { "That's a password field, so Kite won't type there.".to_string() } else { format!("Couldn't type it: {m}") }
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    let n = text.chars().count();
    match &r {
        Ok(m) => tracing::info!("dictation: inserted {n} chars ({m:?})"),
        Err(e) => tracing::info!("dictation: not inserted ({n} chars): {e}"),
    }
    r.map(|m| serde_json::to_value(m).unwrap_or(Value::Null))
}

// ---- quick opens and music (A6/A7) -----------------------------------------------------------

fn running(bundle: &str) -> bool {
    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::NSString;
    objc2::rc::autoreleasepool(|_| NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle)).count() > 0)
}

fn installed(bundle: &str) -> bool {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;
    objc2::rc::autoreleasepool(|_| NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle)).is_some())
}

const SPOTIFY: &str = "com.spotify.client";
const MUSIC: &str = "com.apple.Music";

/// Which player a music command goes to: the one asked for, else the one running (Spotify
/// first), else for play/search the installed one. `None`: nothing is playing to control.
fn pick_player(asked: &str, starts: bool) -> Option<drive::MusicApp> {
    match asked {
        "spotify" => return Some(drive::MusicApp::Spotify),
        "music" => return Some(drive::MusicApp::Music),
        _ => {}
    }
    if running(SPOTIFY) {
        return Some(drive::MusicApp::Spotify);
    }
    if running(MUSIC) {
        return Some(drive::MusicApp::Music);
    }
    if !starts {
        return None;
    }
    if installed(SPOTIFY) { Some(drive::MusicApp::Spotify) } else { Some(drive::MusicApp::Music) }
}

/// `open_url`, `open_app`, `quit_app`, `hide_app` and `music` ops: low risk, no consent; the model's line announces it
/// and a toast shows what happened (or the honest limit).
pub fn action_op(core: &Arc<Core>, op: &Value) {
    let op = op.clone();
    let c = core.clone();
    tokio::spawn(async move {
        let t = op["t"].as_str().unwrap_or("").to_owned();
        let res: Result<String, String> = match t.as_str() {
            "open_url" => {
                let raw = op["url"].as_str().unwrap_or("").trim().to_owned();
                let url = if raw.contains("://") || raw.starts_with("mailto:") { raw.clone() } else { format!("https://{raw}") };
                let ok = url::Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "mailto") && (u.scheme() == "mailto" || u.host_str().is_some_and(|h| h.contains('.') || h == "localhost")));
                if !ok {
                    Err(format!("That doesn't look like a web address: {raw}"))
                } else {
                    let u = url.clone();
                    tokio::task::spawn_blocking(move || drive::open_url(&u)).await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string())).map(|_| format!("Opened {}", url.trim_start_matches("https://")))
                }
            }
            "open_app" => {
                let name = op["name"].as_str().unwrap_or("").trim().to_owned();
                if name.is_empty() || name.to_lowercase() == "kite" {
                    Err("Which app should I open?".into())
                } else {
                    let n = name.clone();
                    tokio::task::spawn_blocking(move || drive::open_app(&n))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|_| format!("I couldn't find an app called {name}.")))
                        .map(|_| format!("Opened {name}"))
                }
            }
            "quit_app" | "hide_app" => {
                let name = op["name"].as_str().unwrap_or("").trim().to_owned();
                let quit = t == "quit_app";
                if name.is_empty() || name.to_lowercase() == "kite" {
                    Err(if quit { "Which app should I quit?" } else { "Which app should I hide?" }.into())
                } else {
                    let n = name.clone();
                    let cmd = if quit { drive::AppCmd::Quit } else { drive::AppCmd::Hide };
                    tokio::task::spawn_blocking(move || drive::app_control(&n, cmd))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                        .map(|_| format!("{} {name}", if quit { "Quit" } else { "Hid" }))
                }
            }
            "music" => {
                let cmd = op["cmd"].as_str().unwrap_or("play").to_owned();
                let q = op["query"].as_str().unwrap_or("").trim().to_owned();
                let asked = op["app"].as_str().unwrap_or("").to_owned();
                let mc = match cmd.as_str() {
                    "pause" => drive::MusicCmd::Pause,
                    "toggle" => drive::MusicCmd::Toggle,
                    "next" => drive::MusicCmd::Next,
                    "previous" => drive::MusicCmd::Previous,
                    "search" if !q.is_empty() => drive::MusicCmd::PlaySearch(q.clone()),
                    _ => drive::MusicCmd::Play,
                };
                let starts = matches!(mc, drive::MusicCmd::Play | drive::MusicCmd::PlaySearch(_));
                tokio::task::spawn_blocking(move || match pick_player(&asked, starts) {
                    None => Err("Nothing is playing in Spotify or Music right now.".to_string()),
                    Some(app) => drive::music(app, mc).map_err(|e| {
                        let m = e.to_string();
                        if m.contains("-1743") || m.to_lowercase().contains("not authorized") {
                            "Kite needs permission to control the music app: System Settings → Privacy & Security → Automation.".to_string()
                        } else if m.contains("timed out") {
                            "macOS is asking whether Kite may control the music app. Answer that prompt, then ask me again.".to_string()
                        } else {
                            m
                        }
                    }),
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            }
            _ => return,
        };
        match res {
            Ok(m) => {
                tracing::info!("{t}: {m}");
                c.emit(json!({"type": "toast", "message": m}));
            }
            Err(e) => {
                tracing::info!("{t}: {e}");
                c.emit(json!({"type": "toast", "message": e}));
            }
        }
    });
}

// ---- login item (F4) and permission status ---------------------------------------------------

pub fn login_status() -> &'static str {
    match mac_extras::login_item_status() {
        mac_extras::LoginItemStatus::Enabled => "enabled",
        mac_extras::LoginItemStatus::NotRegistered => "not_registered",
        mac_extras::LoginItemStatus::RequiresApproval => "requires_approval",
        mac_extras::LoginItemStatus::NotFound => "not_found",
        mac_extras::LoginItemStatus::Unavailable => "unavailable",
    }
}

/// The Actions page's live status block.
pub fn actions_status(core: &Core) -> Value {
    let q = core.quiet.lock().unwrap().clone();
    json!({
        "accessibility": crate::mac::native::ax_trusted(),
        "can_post_events": drive::can_post_events(),
        "input_monitoring": crate::mac::hotkey::has_permission(),
        "screen": crate::mac::capture::has_permission(),
        "login_item": login_status(),
        "quiet": {"on": q.on, "reason": q.reason, "detected": q.detected, "forced": q.forced.map(|(on, r)| json!({"on": on, "reason": r}))},
        "driving": core.drive.is_active(),
        "dictation_note": core.dict.altgr_noted.load(Ordering::SeqCst).then_some("Right ⌥ types characters on your keyboard layout, so it doesn't start dictation. Pick Right ⌘ or fn."),
        "consent_open": core.drive.has_consent(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_follows_settings() {
        let s = Settings::default();
        let call = mac_extras::Quiet { on_call: true, ..Default::default() };
        let focus = mac_extras::Quiet { focus_mode: true, ..Default::default() };
        assert_eq!(quiet_reason(&s, &call), Some("call"));
        assert_eq!(quiet_reason(&s, &focus), None); // quiet_on_focus is off by default
        let s2 = Settings { quiet_on_calls: false, quiet_on_focus: true, ..Default::default() };
        assert_eq!(quiet_reason(&s2, &call), None);
        assert_eq!(quiet_reason(&s2, &focus), Some("focus"));
    }
}
