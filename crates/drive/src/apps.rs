//! Opening URLs and apps, app control, AppleScript and music playback.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::NSString;

const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_OUTPUT: usize = 1 << 20;
/// Music scripts can trigger the one-time Automation prompt; give the user time to answer it.
const MUSIC_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppCmd {
    Activate,
    Hide,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicApp {
    Spotify,
    /// Apple Music (Music.app).
    Music,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MusicCmd {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    PlaySearch(String),
}

// ---- processes with a timeout ----------------------------------------------------------------

struct Output {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn spawn_reader(mut r: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut keep = Vec::new();
        let mut buf = [0u8; 8192];
        // Read to EOF so the child never blocks on a full pipe; keep at most MAX_OUTPUT bytes.
        while let Ok(n) = r.read(&mut buf) {
            if n == 0 {
                break;
            }
            let room = MAX_OUTPUT.saturating_sub(keep.len());
            keep.extend_from_slice(&buf[..n.min(room)]);
        }
        let _ = tx.send(keep);
    });
    rx
}

/// Run a program with arguments (no shell), killing it after `timeout`.
fn run_capture(prog: &str, args: &[&str], timeout: Duration) -> Result<Output> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("could not launch {prog}: {e}"))?;
    let out_rx = child.stdout.take().map(spawn_reader);
    let err_rx = child.stderr.take().map(spawn_reader);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("waiting for {prog} failed: {e}");
            }
        }
    };
    // A grandchild could keep a pipe open; don't wait on it forever.
    let collect = |rx: Option<mpsc::Receiver<Vec<u8>>>| {
        rx.and_then(|rx| rx.recv_timeout(Duration::from_millis(500)).ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    };
    let (stdout, stderr) = (collect(out_rx), collect(err_rx));
    match status {
        None => bail!("{prog} timed out after {} ms and was stopped", timeout.as_millis()),
        Some(s) => Ok(Output { code: s.code(), stdout, stderr }),
    }
}

// ---- URLs ------------------------------------------------------------------------------------

/// App URL schemes `open_url` accepts besides http(s) and mailto. Deliberately excludes
/// `file:`, `javascript:`, `data:`, `shortcuts:` (runs shortcuts), `ssh:`, `smb:`, `afp:`, `vnc:`,
/// and IDE handlers that can install extensions.
const APP_SCHEMES: &[&str] = &[
    "spotify",
    "music",
    "itms-apps",
    "macappstore",
    "maps",
    "facetime",
    "facetime-audio",
    "tel",
    "sms",
    "x-apple.systempreferences",
    "zoommtg",
    "zoomus",
    "slack",
    "notion",
    "obsidian",
    "linear",
    "figma",
    "discord",
    "msteams",
    "tg",
    "whatsapp",
    "things",
    "raycast",
];

/// Check a URL for `open_url`. Returns the lowercase scheme.
pub(crate) fn check_url(url: &str) -> Result<String> {
    if url.is_empty() {
        bail!("empty URL");
    }
    if url.len() > 8_192 {
        bail!("URL is too long");
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("URL must not contain spaces or control characters (percent-encode them)");
    }
    let (scheme, rest) = url.split_once(':').ok_or_else(|| anyhow!("URL has no scheme (use https://...)"))?;
    let valid_scheme = scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !valid_scheme {
        bail!("URL has an invalid scheme");
    }
    let scheme = scheme.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" => {
            let host = rest.strip_prefix("//").ok_or_else(|| anyhow!("{scheme} URL must start with {scheme}://"))?;
            let host = host.split(['/', '?', '#']).next().unwrap_or("");
            let host = host.rsplit('@').next().unwrap_or("");
            if host.is_empty() || host.starts_with(':') {
                bail!("{scheme} URL has no host");
            }
        }
        "mailto" => {
            if rest.is_empty() {
                bail!("mailto URL has no address");
            }
        }
        s if APP_SCHEMES.contains(&s) => {
            if rest.is_empty() {
                bail!("{s}: URL is empty");
            }
        }
        s => bail!("{s}: URLs are not allowed (only http, https, mailto and known app schemes)"),
    }
    Ok(scheme)
}

/// Open an http(s), mailto or known app-scheme URL with its default handler (`/usr/bin/open`).
pub fn open_url(url: &str) -> Result<()> {
    let url = url.trim();
    check_url(url)?;
    let out = run_capture("/usr/bin/open", &[url], OPEN_TIMEOUT)?;
    if out.code != Some(0) {
        bail!("could not open the URL: {}", first_line(&out.stderr, "no app can open it"));
    }
    Ok(())
}

fn first_line(s: &str, fallback: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(fallback).to_string()
}

// ---- apps ------------------------------------------------------------------------------------

fn looks_like_bundle_id(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|p| !p.is_empty())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        && !s.to_ascii_lowercase().ends_with(".app")
}

fn check_app_name(s: &str) -> Result<()> {
    if s.is_empty() {
        bail!("app name is empty");
    }
    if s.chars().count() > 200 || s.chars().any(char::is_control) {
        bail!("invalid app name");
    }
    Ok(())
}

/// Folders Kite may launch apps from (after resolving symlinks). Anything else (Downloads, a
/// mounted disk image, a temp folder) is refused: a downloaded app is the user's call to open.
fn allowed_app_roots() -> Vec<std::path::PathBuf> {
    let mut v: Vec<std::path::PathBuf> = [
        "/Applications",
        "/System/Applications",
        "/System/Library/CoreServices",
        // Safari and friends live in the system cryptex (/Applications/Safari.app links here).
        "/System/Cryptexes/App/System/Applications",
        "/System/Volumes/Preboot/Cryptexes/App/System/Applications",
    ]
    .iter()
    .map(std::path::PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        v.push(std::path::Path::new(&home).join("Applications"));
    }
    v
}

/// Is this (already canonical) `.app` path inside one of the allowed app folders?
pub fn app_path_allowed(path: &std::path::Path) -> bool {
    let is_app = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"));
    is_app
        && path.is_absolute()
        && !path.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir))
        && allowed_app_roots().iter().any(|r| path.starts_with(r) && path != r)
}

fn expand_home(s: &str) -> std::path::PathBuf {
    match s.strip_prefix("~/") {
        Some(rest) => std::path::Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None => std::path::PathBuf::from(s),
    }
}

/// Canonicalize and check an app bundle path.
fn checked_app_path(p: &std::path::Path) -> Result<std::path::PathBuf> {
    let real = std::fs::canonicalize(p).map_err(|_| anyhow!("{} is not an app bundle", p.display()))?;
    if !real.is_dir() || !real.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) {
        bail!("{} is not an app bundle", p.display());
    }
    if !app_path_allowed(&real) {
        bail!("{} isn't in Applications, so Kite won't open it (open it yourself if you trust it)", real.display());
    }
    Ok(real)
}

/// Find `<name>.app` (case-insensitive) in the allowed folders and their Utilities folders.
fn find_in_roots(name: &str) -> Option<std::path::PathBuf> {
    let want = format!("{}.app", name.to_lowercase());
    for root in allowed_app_roots() {
        for dir in [root.clone(), root.join("Utilities")] {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().to_lowercase() == want {
                    return Some(e.path());
                }
            }
        }
    }
    None
}

/// Which app bundle `open_app` would launch for a name ("Safari", "TextEdit.app"), bundle id
/// ("com.apple.TextEdit") or path ("/Applications/Safari.app", "~/Applications/X.app"). The
/// result is canonical and always inside an allowed app folder (see [`app_path_allowed`]).
pub fn resolve_app(name_or_bundle: &str) -> Result<std::path::PathBuf> {
    let s = name_or_bundle.trim();
    check_app_name(s)?;
    if s.starts_with('/') || s.starts_with("~/") {
        return checked_app_path(&expand_home(s.trim_end_matches('/')));
    }
    if s.contains('/') {
        bail!("{s:?} is not an app name");
    }
    let found: Option<std::path::PathBuf> = if looks_like_bundle_id(s) {
        objc2::rc::autoreleasepool(|_| {
            NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&NSString::from_str(s)).and_then(|u| u.path()).map(|p| p.to_string().into())
        })
    } else {
        let name = s.strip_suffix(".app").unwrap_or(s);
        find_in_roots(name).or_else(|| {
            // Localized and renamed apps ("Rechner", "Visual Studio Code"): ask LaunchServices,
            // then check where its answer lives.
            objc2::rc::autoreleasepool(|_| {
                #[allow(deprecated)]
                let p = NSWorkspace::sharedWorkspace().fullPathForApplication(&NSString::from_str(name));
                p.map(|p| p.to_string().into())
            })
        })
    };
    match found {
        Some(p) => checked_app_path(&p),
        None => bail!("couldn't find an app called {s:?}"),
    }
}

/// Launch (or bring forward) an app by name ("Safari", "TextEdit.app"), bundle id
/// ("com.apple.TextEdit") or path ("/Applications/Safari.app"). Only apps in the Applications
/// folders (and macOS's own) open; see [`resolve_app`]. Errors if it can't be found.
pub fn open_app(name_or_bundle: &str) -> Result<()> {
    let path = resolve_app(name_or_bundle)?;
    let p = path.to_string_lossy().into_owned();
    let out = run_capture("/usr/bin/open", &[p.as_str()], OPEN_TIMEOUT)?;
    if out.code == Some(0) {
        return Ok(());
    }
    bail!("couldn't open {} ({})", name_or_bundle.trim(), first_line(&out.stderr, "not found"))
}

/// Apps Kite must never hide or quit through `app_control`.
const PROTECTED: &[&str] = &[
    "com.apple.loginwindow",
    "com.apple.dock",
    "com.apple.systemuiserver",
    "com.apple.windowmanager",
    "com.apple.controlcenter",
    "com.apple.notificationcenterui",
    "com.apple.windowserver",
];

fn find_running(id_or_name: &str) -> Vec<objc2::rc::Retained<NSRunningApplication>> {
    let by_id = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(id_or_name));
    let mut out: Vec<_> = by_id.iter().filter(|a| !a.isTerminated()).collect();
    if out.is_empty() {
        let want = id_or_name.trim_end_matches(".app").to_lowercase();
        let all = NSWorkspace::sharedWorkspace().runningApplications();
        out = all
            .iter()
            .filter(|a| !a.isTerminated() && a.localizedName().is_some_and(|n| n.to_string().to_lowercase() == want))
            .collect();
    }
    out
}

/// Activate, hide or quit a running app, by bundle id (or, failing that, its name).
/// `Activate` launches the app if it isn't running. `Quit` asks politely (like ⌘Q; the app may
/// show a save prompt) and succeeds if the app isn't running.
pub fn app_control(bundle: &str, cmd: AppCmd) -> Result<()> {
    let id = bundle.trim();
    check_app_name(id)?;
    objc2::rc::autoreleasepool(|_| {
        let apps = find_running(id);
        let own = NSRunningApplication::currentApplication();
        let own_pid = own.processIdentifier();
        match cmd {
            AppCmd::Activate => {
                if apps.is_empty() {
                    return open_app(id);
                }
                for a in &apps {
                    a.unhide();
                }
                // LaunchServices activation works from a background app (cooperative
                // activation on macOS 14+ may ignore -activate from a non-frontmost process).
                let bid = apps[0].bundleIdentifier().map(|b| b.to_string());
                let path = apps[0].bundleURL().and_then(|u| u.path()).map(|p| p.to_string());
                let target = bid.as_deref().map(|b| vec!["-b", b]).or_else(|| path.as_deref().map(|p| vec![p]));
                if let Some(args) = target {
                    let out = run_capture("/usr/bin/open", &args, OPEN_TIMEOUT)?;
                    if out.code == Some(0) {
                        return Ok(());
                    }
                }
                #[allow(deprecated)]
                let ok = apps[0].activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::ActivateAllWindows);
                if ok { Ok(()) } else { bail!("macOS refused to activate {id}") }
            }
            AppCmd::Hide | AppCmd::Quit => {
                if apps.is_empty() {
                    return if cmd == AppCmd::Quit { Ok(()) } else { bail!("{id} is not running") };
                }
                let mut done = false;
                for a in &apps {
                    let bid = a.bundleIdentifier().map(|b| b.to_string().to_lowercase()).unwrap_or_default();
                    if a.processIdentifier() == own_pid || PROTECTED.contains(&bid.as_str()) {
                        bail!("Kite won't {} {id}", if cmd == AppCmd::Quit { "quit" } else { "hide" });
                    }
                    done |= if cmd == AppCmd::Quit { a.terminate() } else { a.hide() };
                }
                if done { Ok(()) } else { bail!("macOS refused to {} {id}", if cmd == AppCmd::Quit { "quit" } else { "hide" }) }
            }
        }
    })
}

// ---- AppleScript -----------------------------------------------------------------------------

/// Quote a string as an AppleScript string literal (`"..."`, with `\` `"` and line breaks
/// escaped; other control characters dropped).
pub fn applescript_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Run AppleScript through `/usr/bin/osascript -e`, killing it after `timeout_ms`
/// (0 = 10 s; capped at 5 min). Returns trimmed stdout; a script error returns stderr as the
/// error. Blocking: call from a blocking thread.
pub fn run_applescript(src: &str, timeout_ms: u64) -> Result<String> {
    if src.trim().is_empty() {
        bail!("empty AppleScript");
    }
    if src.len() > 200_000 {
        bail!("AppleScript is too long");
    }
    if src.contains('\0') {
        bail!("AppleScript must not contain NUL characters");
    }
    let ms = if timeout_ms == 0 { 10_000 } else { timeout_ms.clamp(100, 300_000) };
    let out = run_capture("/usr/bin/osascript", &["-e", src], Duration::from_millis(ms))
        .map_err(|e| if e.to_string().contains("timed out") { anyhow!("AppleScript timed out after {ms} ms") } else { e })?;
    if out.code != Some(0) {
        let msg = out.stderr.trim();
        bail!("{}", if msg.is_empty() { format!("osascript failed (exit {:?})", out.code) } else { msg.to_string() });
    }
    Ok(out.stdout.trim().to_string())
}

// ---- music -----------------------------------------------------------------------------------

fn bundle(app: MusicApp) -> &'static str {
    match app {
        MusicApp::Spotify => "com.spotify.client",
        MusicApp::Music => "com.apple.Music",
    }
}

fn app_label(app: MusicApp) -> &'static str {
    match app {
        MusicApp::Spotify => "Spotify",
        MusicApp::Music => "Music",
    }
}

/// What `music` will do: run a script, or open a Spotify search URL.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MusicPlan {
    Script(String),
    OpenSearch { url: String, query: String },
}

/// `spotify:track:…` from a Spotify URI or an open.spotify.com link.
pub(crate) fn spotify_uri(q: &str) -> Option<String> {
    let q = q.trim();
    let ok_id = |id: &str| !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric());
    let kinds = ["track", "album", "playlist", "artist", "episode", "show"];
    if let Some(rest) = q.strip_prefix("spotify:") {
        let mut it = rest.split(':');
        let (kind, id) = (it.next()?, it.next()?);
        return (it.next().is_none() && kinds.contains(&kind) && ok_id(id)).then(|| format!("spotify:{kind}:{id}"));
    }
    let rest = q.strip_prefix("https://open.spotify.com/").or_else(|| q.strip_prefix("http://open.spotify.com/"))?;
    let path = rest.split(['?', '#']).next()?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // optional locale prefix: /intl-de/track/ID
    let segs = if segs.first().is_some_and(|s| s.starts_with("intl-")) { &segs[1..] } else { &segs[..] };
    match segs {
        [kind, id] if kinds.contains(kind) && ok_id(id) => Some(format!("spotify:{kind}:{id}")),
        _ => None,
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// AppleScript tail that reports `state|track — artist`.
fn status_tail() -> &'static str {
    "\tdelay 0.4\n\
     \tset s to (player state as text)\n\
     \tset t to \"\"\n\
     \ttry\n\
     \t\tset t to (name of current track) & \" — \" & (artist of current track)\n\
     \tend try\n\
     \treturn s & \"|\" & t\n"
}

pub(crate) fn music_plan(app: MusicApp, cmd: &MusicCmd) -> Result<MusicPlan> {
    let id = applescript_quote(bundle(app));
    let verb = match cmd {
        MusicCmd::Play => "play".to_string(),
        MusicCmd::Pause => "pause".to_string(),
        MusicCmd::Toggle => "playpause".to_string(),
        MusicCmd::Next => "next track".to_string(),
        MusicCmd::Previous => "previous track".to_string(),
        MusicCmd::PlaySearch(q) => {
            let q = q.trim();
            if q.is_empty() {
                bail!("play-search needs something to search for");
            }
            if q.chars().count() > 300 {
                bail!("search is too long");
            }
            match app {
                MusicApp::Spotify => match spotify_uri(q) {
                    Some(uri) => format!("play track {}", applescript_quote(&uri)),
                    None => {
                        return Ok(MusicPlan::OpenSearch {
                            url: format!("spotify:search:{}", percent_encode(q)),
                            query: q.to_string(),
                        });
                    }
                },
                MusicApp::Music => {
                    let body = format!(
                        "tell application id {id}\n\
                         \tset r to (search library playlist 1 for {q})\n\
                         \tif r is {{}} then return \"notfound|\"\n\
                         \tplay item 1 of r\n{tail}end tell",
                        q = applescript_quote(q),
                        tail = status_tail()
                    );
                    return Ok(MusicPlan::Script(body));
                }
            }
        }
    };
    // Only Play / PlaySearch may launch the app; the others report "not running" instead.
    let launch = matches!(cmd, MusicCmd::Play | MusicCmd::PlaySearch(_));
    let guard = if launch { String::new() } else { format!("if not (application id {id} is running) then return \"notrunning|\"\n") };
    Ok(MusicPlan::Script(format!("{guard}tell application id {id}\n\t{verb}\n{}end tell", status_tail())))
}

fn describe_status(app: MusicApp, raw: &str) -> String {
    let (state, track) = raw.split_once('|').unwrap_or((raw, ""));
    let label = app_label(app);
    match state.trim() {
        "notrunning" => format!("{label} is not running"),
        "notfound" => format!("nothing in your {label} library matches that"),
        s => {
            let s = if s.is_empty() { "unknown" } else { s };
            if track.trim().is_empty() { format!("{label}: {s}") } else { format!("{label}: {s} · {}", track.trim()) }
        }
    }
}

/// Control Spotify or Apple Music through AppleScript and report the player state, e.g.
/// `"Spotify: playing · Song — Artist"`.
///
/// Limits (honest):
/// - The first call shows macOS's Automation prompt for the calling app; until it is allowed,
///   calls fail with "Not authorized to send Apple events".
/// - Spotify `PlaySearch` with plain text opens Spotify's search page (`spotify:search:…`) but
///   cannot start playback: Spotify's AppleScript only plays URIs. Pass a `spotify:track:…`
///   URI or an open.spotify.com link to play directly.
/// - Music `PlaySearch` searches only the user's library (not the Apple Music catalog).
pub fn music(app: MusicApp, cmd: MusicCmd) -> Result<String> {
    match music_plan(app, &cmd)? {
        MusicPlan::Script(src) => {
            let raw = run_applescript(&src, MUSIC_TIMEOUT_MS).map_err(|e| {
                let m = e.to_string();
                if m.contains("-1728") || m.contains("Can’t get application") || m.contains("Can't get application") {
                    anyhow!("{} doesn't seem to be installed", app_label(app))
                } else {
                    e
                }
            })?;
            Ok(describe_status(app, &raw))
        }
        MusicPlan::OpenSearch { url, query } => {
            open_url(&url)?;
            Ok(format!(
                "Opened Spotify search for {query:?}. Spotify can't start a search result from a script; pick a result (or press play on the top one)."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(applescript_quote("plain"), "\"plain\"");
        assert_eq!(applescript_quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(applescript_quote("l1\nl2\tx\r"), "\"l1\\nl2\\tx\\r\"");
        assert_eq!(applescript_quote("bell\u{7}"), "\"bell\"");
        assert_eq!(applescript_quote("✓ é"), "\"✓ é\"");
    }

    #[test]
    fn quoting_round_trips_through_osascript() {
        let nasty = "say \"hi\" \\ then\ttab ✓ & end tell";
        let out = run_applescript(&format!("return {}", applescript_quote(nasty)), 10_000).unwrap();
        assert_eq!(out, nasty);
    }

    #[test]
    fn applescript_errors_and_timeouts() {
        assert_eq!(run_applescript("return 6 * 7", 0).unwrap(), "42");
        assert_eq!(run_applescript("set x to 1\nreturn x + 1", 5_000).unwrap(), "2");
        let e = run_applescript("error \"boom\"", 5_000).unwrap_err().to_string();
        assert!(e.contains("boom"), "{e}");
        let t0 = Instant::now();
        let e = run_applescript("delay 5", 300).unwrap_err().to_string();
        assert!(e.contains("timed out"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(3));
        assert!(run_applescript("   ", 1000).is_err());
        assert!(run_applescript("return \"a\0b\"", 1000).is_err());
    }

    #[test]
    fn urls() {
        assert_eq!(check_url("https://example.com/a?b=c").unwrap(), "https");
        assert_eq!(check_url("HTTP://example.com").unwrap(), "http");
        assert!(check_url("mailto:me@example.com").is_ok());
        assert!(check_url("spotify:track:4uLU6hMCjMI75M1A2tKUQC").is_ok());
        assert!(check_url("x-apple.systempreferences:com.apple.preference.security").is_ok());
        assert!(check_url("file:///etc/passwd").is_err());
        assert!(check_url("javascript:alert(1)").is_err());
        assert!(check_url("data:text/html,hi").is_err());
        assert!(check_url("shortcuts://run-shortcut?name=x").is_err());
        assert!(check_url("ssh://host").is_err());
        assert!(check_url("https://").is_err());
        assert!(check_url("https:example.com").is_err());
        assert!(check_url("https://user@").is_err());
        assert!(check_url("https://exa mple.com").is_err());
        assert!(check_url("-a Calculator").is_err());
        assert!(check_url("example.com").is_err());
        assert!(check_url("").is_err());
        assert!(check_url("mailto:").is_err());
    }

    #[test]
    fn bundle_ids() {
        assert!(looks_like_bundle_id("com.apple.TextEdit"));
        assert!(looks_like_bundle_id("com.spotify.client"));
        assert!(!looks_like_bundle_id("TextEdit"));
        assert!(!looks_like_bundle_id("Visual Studio Code"));
        assert!(!looks_like_bundle_id("Safari.app"));
        assert!(!looks_like_bundle_id("a..b"));
    }

    #[test]
    fn apps_only_from_application_folders() {
        use std::path::Path;
        assert!(app_path_allowed(Path::new("/Applications/Safari.app")));
        assert!(app_path_allowed(Path::new("/Applications/Microsoft Office/Word.app")));
        assert!(app_path_allowed(Path::new("/System/Applications/Utilities/Terminal.app")));
        assert!(app_path_allowed(Path::new("/System/Library/CoreServices/Finder.app")));
        assert!(!app_path_allowed(Path::new("/Users/someone/Downloads/x.app")));
        assert!(!app_path_allowed(Path::new("/Volumes/Installer/x.app")));
        assert!(!app_path_allowed(Path::new("/private/tmp/x.app")));
        assert!(!app_path_allowed(Path::new("/Applications")));
        assert!(!app_path_allowed(Path::new("/Applications/../tmp/x.app")));
        assert!(!app_path_allowed(Path::new("/Applications/notes.txt")));
        if let Some(home) = std::env::var_os("HOME") {
            assert!(app_path_allowed(&Path::new(&home).join("Applications/Thing.app")));
            assert!(!app_path_allowed(&Path::new(&home).join("Downloads/Thing.app")));
        }
        // Names, bundle ids and paths resolve to the real bundle, inside the allowed folders.
        let te = resolve_app("TextEdit").unwrap();
        assert!(te.ends_with("TextEdit.app") && app_path_allowed(&te), "{te:?}");
        assert_eq!(resolve_app("textedit.app").unwrap(), te);
        assert_eq!(resolve_app("com.apple.TextEdit").unwrap(), te);
        assert_eq!(resolve_app("/System/Applications/TextEdit.app").unwrap(), te);
        assert!(resolve_app("Finder").is_ok());
        assert!(resolve_app("~/Downloads/x.app").is_err());
        assert!(resolve_app("../Downloads/x").is_err());
        assert!(resolve_app("Downloads/x.app").is_err());
        let tmp = std::env::temp_dir().join(format!("kite-test-{}.app", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let r = resolve_app(tmp.to_str().unwrap());
        std::fs::remove_dir_all(&tmp).ok();
        assert!(r.is_err_and(|e| e.to_string().contains("Applications")));
    }

    #[test]
    fn app_errors() {
        assert!(open_app("").is_err());
        assert!(open_app("/etc/passwd").is_err());
        assert!(open_app("Definitely Not An App 7f3a9").is_err());
        assert!(app_control("com.example.definitely-not-running-7f3a9", AppCmd::Hide).is_err());
        assert!(app_control("com.example.definitely-not-running-7f3a9", AppCmd::Quit).is_ok());
        assert!(app_control("com.apple.dock", AppCmd::Quit).is_err());
    }

    #[test]
    fn spotify_uris() {
        assert_eq!(spotify_uri("spotify:track:4uLU6hMCjMI75M1A2tKUQC").as_deref(), Some("spotify:track:4uLU6hMCjMI75M1A2tKUQC"));
        assert_eq!(
            spotify_uri("https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC?si=abc").as_deref(),
            Some("spotify:track:4uLU6hMCjMI75M1A2tKUQC")
        );
        assert_eq!(spotify_uri("https://open.spotify.com/intl-de/album/1A2B3c").as_deref(), Some("spotify:album:1A2B3c"));
        assert_eq!(spotify_uri("spotify:track:bad\"id"), None);
        assert_eq!(spotify_uri("bohemian rhapsody"), None);
        assert_eq!(spotify_uri("https://open.spotify.com/user/x/y"), None);
    }

    #[test]
    fn music_scripts() {
        let MusicPlan::Script(s) = music_plan(MusicApp::Spotify, &MusicCmd::Toggle).unwrap() else { panic!() };
        assert!(s.starts_with("if not (application id \"com.spotify.client\" is running) then return \"notrunning|\""));
        assert!(s.contains("\tplaypause\n"));
        let MusicPlan::Script(s) = music_plan(MusicApp::Music, &MusicCmd::Previous).unwrap() else { panic!() };
        assert!(s.contains("tell application id \"com.apple.Music\"") && s.contains("previous track"));
        let MusicPlan::Script(s) = music_plan(MusicApp::Spotify, &MusicCmd::Play).unwrap() else { panic!() };
        assert!(!s.contains("is running"), "Play may launch the app");
        let p = music_plan(MusicApp::Spotify, &MusicCmd::PlaySearch("daft punk \"one more\"".into())).unwrap();
        assert_eq!(
            p,
            MusicPlan::OpenSearch { url: "spotify:search:daft%20punk%20%22one%20more%22".into(), query: "daft punk \"one more\"".into() }
        );
        check_url(match &p {
            MusicPlan::OpenSearch { url, .. } => url,
            _ => unreachable!(),
        })
        .unwrap();
        let MusicPlan::Script(s) = music_plan(MusicApp::Spotify, &MusicCmd::PlaySearch("spotify:track:abc123".into())).unwrap()
        else {
            panic!()
        };
        assert!(s.contains("play track \"spotify:track:abc123\""));
        let MusicPlan::Script(s) = music_plan(MusicApp::Music, &MusicCmd::PlaySearch("a \"b\"".into())).unwrap() else { panic!() };
        assert!(s.contains("search library playlist 1 for \"a \\\"b\\\"\""));
        assert!(music_plan(MusicApp::Music, &MusicCmd::PlaySearch("  ".into())).is_err());
    }

    #[test]
    fn status_text() {
        assert_eq!(describe_status(MusicApp::Spotify, "playing|Song — Artist"), "Spotify: playing · Song — Artist");
        assert_eq!(describe_status(MusicApp::Music, "paused|"), "Music: paused");
        assert_eq!(describe_status(MusicApp::Music, "notrunning|"), "Music is not running");
        assert_eq!(describe_status(MusicApp::Music, "notfound|"), "nothing in your Music library matches that");
    }
}
