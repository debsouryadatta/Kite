//! Kite: hold Control+Option, ask out loud, and a buddy answers by talking and drawing
//! on your screen. Route A uses your ChatGPT sign-in through the local Codex CLI.

mod agency;
mod cmds;
mod connect;
mod context;
mod core;
mod debug;
mod drivemode;
mod extras;
mod mac;
mod mem;
mod neural;
mod overlay;
mod photos;
mod settings;
mod handsfree;
mod talk;
mod voice;

use std::sync::Arc;

use serde_json::{Value, json};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{ActivationPolicy, Manager, State};

use crate::core::Core;
use crate::mac::{capture, hotkey, native, stt};
use crate::settings::Settings;

type CoreState<'a> = State<'a, Arc<Core>>;

#[tauri::command]
fn get_settings(core: CoreState) -> Value {
    let mut v = core.settings().for_ui();
    v["model_choices"] = json!(brain::MODEL_CHOICES.iter().map(|(id, label)| json!({"id": id, "label": label})).collect::<Vec<_>>());
    v["voice_choices"] = json!(codex_rpc::realtime::SAFE_V3_VOICES);
    // Which settings pages have a working backend (the others show a "coming" note).
    v["features"] = json!({"memory": core.mem.store().is_some(), "actions": true, "jobs": true, "routines": true, "connectors": true, "browser": true});
    v["login_item_status"] = json!(extras::login_status());
    // Route B (API key): jobs still need Codex; say so on the Jobs and Routines pages.
    if core.settings().route == settings::Route::ApiKey {
        let note = if codex_rpc::find_codex().is_ok() {
            "Background jobs run on Codex with your ChatGPT sign-in, even while answers use your API key. Sign in on the Connection page if a job can't start."
        } else {
            "Background jobs run on Codex with your ChatGPT sign-in. Install the Codex CLI (npm i -g @openai/codex) and sign in on the Connection page to use them."
        };
        v["features"]["jobs_note"] = json!(note);
        v["features"]["routines_note"] = json!(note);
    }
    v
}

#[tauri::command]
fn save_settings(core: CoreState, patch: Value) -> Result<Value, String> {
    let mut cur = serde_json::to_value(core.settings()).map_err(|e| e.to_string())?;
    if let (Some(obj), Some(p)) = (cur.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            if k == "openai_api_key" && v.as_str().is_some_and(|s| s.starts_with('•')) {
                continue; // masked value: keep the stored key
            }
            obj.insert(k.clone(), v.clone());
        }
    }
    let mut next: Settings = serde_json::from_value(cur).map_err(|e| e.to_string())?;
    if codex_rpc::sanitize_voice(Some(&next.live_voice)).is_none() {
        next.live_voice = "neer".into();
    }
    if !["right_option", "right_command", "fn", "off"].contains(&next.dictation_key.as_str()) {
        next.dictation_key = "right_option".into();
    }
    next.drive_max_steps = next.drive_max_steps.clamp(5, 200);
    // F4: "Open at login" registers the bundled app with macOS (SMAppService) before saving.
    if next.open_at_login != core.settings().open_at_login {
        if let Err(e) = mac_extras::set_login_item(next.open_at_login) {
            let m = format!("{e:#}");
            tracing::warn!("login item: {m}");
            return Err(if m.contains("not running from Kite.app") { "Open at login only works from the installed Kite app.".into() } else { format!("macOS didn't allow it: {m}") });
        }
        tracing::info!("login item: {} → {}", next.open_at_login, extras::login_status());
    }
    next.save().map_err(|e| e.to_string())?;
    hotkey::set_hotkey(next.hotkey);
    hotkey::set_dictation_key(hotkey::DictKey::from_setting(&next.dictation_key));
    let agents_changed = {
        let cur = core.settings();
        (cur.agents_max_running, cur.agents_keep_days, &cur.agents_model, &cur.routing.deep) != (next.agents_max_running, next.agents_keep_days, &next.agents_model, &next.routing.deep)
    };
    *core.settings.write().unwrap() = next;
    if agents_changed {
        let c = core.inner().clone();
        tauri::async_runtime::spawn(async move { connect::refresh_agent_cfg(&c).await });
    }
    let c = core.inner().clone();
    tauri::async_runtime::spawn(async move { neural::Neural::preload(&c) });
    let ui = get_settings(core.clone());
    // Every window: the overlay and the Settings pages (Actions listens for it, #18).
    core.broadcast(json!({"type": "settings", "settings": ui.clone()}));
    Ok(ui)
}

#[tauri::command]
async fn status(core: CoreState<'_>) -> Result<Value, String> {
    let core = core.inner().clone();
    let s = core.settings();
    let codex = if s.route == settings::Route::Codex {
        match core.ensure_codex().await {
            Ok(c) => {
                let acct = c.client.account().await.ok();
                let limits = c.client.rate_limits().await.ok();
                json!({"ok": true, "path": c.binary.path, "version": c.binary.version_string(), "account": acct,
                       "rate_limits": limits.and_then(|l| l.get("rateLimits").cloned()), "warm_spare": c.pool.has_spare().await})
            }
            Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
        }
    } else {
        json!({"ok": false, "skipped": true})
    };
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "talk_on": core.talk.is_on().await,
        "hotkey_running": hotkey::has_permission(),
        "neural": core.neural.status(),
        "codex": codex,
        "route": s.route,
        "permissions": {
            "screen": capture::has_permission(),
            "accessibility": native::ax_trusted(),
            "input": hotkey::has_permission(),
            "speech": stt::authorization(),
            "microphone": native::mic_authorization(),
        }
    }))
}

/// The overlay finished presenting a turn (every line spoken, drawings done).
#[tauri::command]
fn turn_finished(core: CoreState<'_>, turn: u64) {
    core.finished.send_if_modified(|v| {
        if turn > *v {
            *v = turn;
            true
        } else {
            false
        }
    });
}

#[tauri::command]
fn open_pane(kind: String) {
    native::open_privacy_pane(&kind);
}

#[tauri::command]
fn request_permission(kind: String) {
    match kind.as_str() {
        "screen" => {
            capture::request_permission();
        }
        "input" => {
            hotkey::request_permission();
        }
        "speech" => stt::request_authorization(),
        "microphone" => native::request_mic(),
        "accessibility" => native::request_ax(),
        _ => native::open_privacy_pane(&kind),
    }
}

/// Ask for every missing permission in one go: the microphone and speech dialogs pop up right
/// away, Accessibility shows its prompt, and System Settings opens on the first pane that still
/// needs a toggle. Grants stick across rebuilds because the app is signed with "Kite dev".
#[tauri::command]
fn request_all_permissions() {
    if native::mic_authorization() == "not_determined" {
        native::request_mic();
    }
    if stt::authorization() == "not_determined" {
        stt::request_authorization();
    }
    let mut pane = None;
    if !native::ax_trusted() {
        native::request_ax_prompt_only();
        pane.get_or_insert("accessibility");
    }
    if !capture::has_permission() {
        capture::request_permission();
        pane.get_or_insert("screen");
    }
    if !hotkey::has_permission() {
        hotkey::request_permission();
        pane.get_or_insert("input");
    }
    if let Some(p) = pane {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            native::open_privacy_pane(p);
        });
    }
}

#[tauri::command]
async fn sign_in(core: CoreState<'_>) -> Result<Value, String> {
    let core = core.inner().clone();
    let c = core.ensure_codex().await.map_err(|e| format!("{e:#}"))?;
    let r = c.client.login_chatgpt().await.map_err(|e| e.to_string())?;
    if let Some(url) = r.get("authUrl").and_then(Value::as_str) {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    Ok(r)
}

#[tauri::command]
async fn ask(core: CoreState<'_>, text: String) -> Result<(), String> {
    let core = core.inner().clone();
    tokio::spawn(async move {
        if let Err(e) = core.ask_text(text, None).await {
            core.emit(json!({"type": "error", "message": core::friendly_error(&format!("{e:#}"))}));
        }
    });
    Ok(())
}

#[tauri::command]
async fn new_conversation(core: CoreState<'_>) -> Result<(), String> {
    core.inner().new_conversation().await;
    Ok(())
}

/// Overlay reports its clickable rects (overlay-local points) so we can let clicks through
/// everywhere else.
#[tauri::command]
fn overlay_hit_rects(core: CoreState, app: tauri::AppHandle, rects: Vec<[f64; 4]>) {
    let (ox, oy) = app
        .get_webview_window("overlay")
        .and_then(|w| {
            let s = w.scale_factor().ok()?;
            w.outer_position().ok().map(|p| (p.x as f64 / s, p.y as f64 / s))
        })
        .unwrap_or((0.0, 0.0));
    *core.hit_rects.lock().unwrap() = rects.into_iter().map(|r| (r[0] + ox, r[1] + oy, r[2], r[3])).collect();
}

#[tauri::command]
async fn toggle_talk(core: CoreState<'_>) -> Result<bool, String> {
    let core = core.inner().clone();
    if core.talk.is_on().await {
        talk::Talk::stop(&core).await;
        Ok(false)
    } else {
        talk::Talk::start(&core, None).await.map_err(|e| format!("{e:#}"))?;
        Ok(true)
    }
}

/// Walkthrough pills: "Next step" (didn't need a click) or "Stop".
#[tauri::command]
fn walk(core: CoreState, next: bool) {
    core.walk_signal(if next { core::WalkSignal::Next } else { core::WalkSignal::Stop });
}

#[tauri::command]
fn neural_download(core: CoreState) {
    let c = core.inner().clone();
    tauri::async_runtime::spawn(async move { neural::Neural::download(&c) });
}

/// Speak a sample with the natural voice (Settings → Test).
#[tauri::command]
async fn test_neural_voice(core: CoreState<'_>) -> Result<u64, String> {
    let core = core.inner().clone();
    let t = std::time::Instant::now();
    let v = neural::Neural::ensure(&core).await.map_err(|e| format!("{e:#}"))?;
    v.interrupt();
    v.speak(0, 0, "Hi! I'm your screen buddy. Hold the keys and ask me anything.", &neural::Neural::opts(&core));
    Ok(t.elapsed().as_millis() as u64)
}

#[tauri::command]
fn overlay_log(core: CoreState, msg: Value) {
    tracing::info!("overlay: {msg}");
    let mut log = core.log.lock().unwrap();
    log.push_back(json!({"type": "overlay_log", "msg": msg}));
}

// ---- memory (Settings → Memory) -------------------------------------------------------------

fn memory_store(core: &Core) -> Result<Arc<memory::Memory>, String> {
    core.mem.store().ok_or_else(|| "Kite couldn't open its memory folder.".to_string())
}

/// Tell every window (Memory page, overlay) that a memory file changed.
pub fn memory_changed(app: &tauri::AppHandle, file: &str) {
    let _ = tauri::Emitter::emit(app, "ra", json!({"type": "memory_changed", "file": file}));
}

#[tauri::command]
async fn memory_files(core: CoreState<'_>) -> Result<Value, String> {
    let m = memory_store(&core)?;
    let files = tokio::task::spawn_blocking(move || m.files()).await.map_err(|e| e.to_string())?;
    Ok(json!(files
        .into_iter()
        .map(|f| json!({"name": f.name, "title": f.title, "kind": f.kind, "size": f.size, "modified": f.modified_ms}))
        .collect::<Vec<_>>()))
}

#[tauri::command]
async fn memory_read(core: CoreState<'_>, name: String) -> Result<String, String> {
    let m = memory_store(&core)?;
    tokio::task::spawn_blocking(move || m.read_file(&name)).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn memory_write(core: CoreState<'_>, app: tauri::AppHandle, name: String, text: String) -> Result<(), String> {
    let m = memory_store(&core)?;
    let n = name.clone();
    tokio::task::spawn_blocking(move || m.write_file(&n, &text)).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))?;
    core.mem.refresh_dictionary();
    memory_changed(&app, &name);
    Ok(())
}

#[tauri::command]
async fn memory_forget(core: CoreState<'_>, app: tauri::AppHandle, query: String) -> Result<Vec<String>, String> {
    let m = memory_store(&core)?;
    let removed = tokio::task::spawn_blocking(move || m.forget(&query)).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))?;
    if !removed.is_empty() {
        core.mem.refresh_dictionary();
        memory_changed(&app, "");
    }
    Ok(removed)
}

// ---- folder access card (D7) --------------------------------------------------------------

#[tauri::command]
async fn folder_grant(folder: String) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || context::grant_folder(&folder)).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn folder_deny(core: CoreState, folder: String) {
    core.folder_denied(&folder);
}

// ---- overlay text boxes ---------------------------------------------------------------------

static KEYBOARD_PREV: std::sync::Mutex<Option<i32>> = std::sync::Mutex::new(None);

/// An overlay text box gained (`on`) or lost focus. The overlay normally never takes key
/// focus; while a box is focused it becomes key so typing reaches it, then the app the user
/// was in gets focus back.
#[tauri::command]
fn overlay_keyboard(app: tauri::AppHandle, on: bool) {
    let Some(w) = app.get_webview_window("overlay") else { return };
    let me = std::process::id() as i32;
    if on {
        let mut prev = KEYBOARD_PREV.lock().unwrap();
        if prev.is_none() {
            *prev = native::frontmost_pid().filter(|p| *p != me);
        }
        drop(prev);
        let _ = w.set_ignore_cursor_events(false);
        let _ = w.set_focus();
    } else if let Some(pid) = KEYBOARD_PREV.lock().unwrap().take() {
        // Only hand focus back while Kite is still in front: if the user clicked into another
        // app (that's why the box lost focus), leave that app in front (#10).
        if native::frontmost_pid() == Some(me) {
            let _ = app.run_on_main_thread(move || native::activate_pid(pid));
        }
    }
}

/// The overlay's expanded needs-you card: `job` and the request ids on it, or nothing when no
/// needs-you card is visible. A short spoken "yes" only answers a card that is visible.
#[tauri::command]
fn need_visible(core: CoreState, job: Option<String>, requests: Option<Vec<String>>) {
    let card = job.filter(|j| !j.is_empty() && j.len() < 200).map(|j| (j, requests.unwrap_or_default().into_iter().take(8).collect::<Vec<_>>()));
    core.need_visible(card);
}

#[tauri::command]
fn open_settings(app: tauri::AppHandle, page: Option<String>, job: Option<String>) {
    overlay::open_settings(&app);
    let page = page.filter(|p| !p.is_empty() && p.len() < 32 && p.chars().all(|c| c.is_ascii_lowercase()));
    if let (Some(p), Some(w)) = (page, app.get_webview_window("settings")) {
        let _ = w.eval(&format!("location.hash = '#{p}'"));
    }
    if let Some(id) = job {
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            let _ = tauri::Emitter::emit_to(&app2, "settings", "ra", json!({"type": "open_job", "id": id}));
        });
    }
}

/// Open a web link in the default browser (app install pages, OAuth, meeting links).
#[tauri::command]
fn connector_open(url: String) -> Result<(), String> {
    let u = url::Url::parse(&url).map_err(|_| "That isn't a web link.".to_string())?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err("Only web links can be opened.".into());
    }
    std::process::Command::new("/usr/bin/open").arg(u.as_str()).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

/// Show the bundled Chrome extension folder in Finder (Browser page → "Load unpacked").
#[tauri::command]
fn browser_reveal_extension() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().and_then(|p| p.parent()).map(|c| c.join("Resources/browser-extension")).filter(|d| d.is_dir());
    let Some(dir) = dir else { return Err("The extension folder isn't in this build of Kite.".into()) };
    std::process::Command::new("/usr/bin/open").arg(&dir).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

fn init_logging() {
    let dir = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default().join("Library/Logs");
    let _ = std::fs::create_dir_all(&dir);
    let file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("Kite.log"));
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tao=warn,wry=warn".into());
    match file {
        Ok(f) => tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(Arc::new(f)).init(),
        Err(_) => tracing_subscriber::fmt().with_env_filter(filter).init(),
    }
}

fn main() {
    init_logging();
    tracing::info!("Kite starting");
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            status,
            open_pane,
            request_permission,
            sign_in,
            ask,
            new_conversation,
            overlay_hit_rects,
            toggle_talk,
            request_all_permissions,
            turn_finished,
            neural_download,
            walk,
            test_neural_voice,
            overlay_log,
            memory_files,
            memory_read,
            memory_write,
            memory_forget,
            folder_grant,
            folder_deny,
            overlay_keyboard,
            need_visible,
            open_settings,
            connector_open,
            browser_reveal_extension,
            cmds::jobs_list,
            cmds::job_get,
            cmds::job_spawn,
            cmds::job_cancel,
            cmds::job_delete,
            cmds::job_follow_up,
            cmds::job_answer,
            cmds::job_resume,
            cmds::job_open,
            cmds::routines_list,
            cmds::routine_save,
            cmds::routine_delete,
            cmds::routine_run,
            cmds::suggestions_get,
            cmds::connectors_state,
            cmds::app_set_enabled,
            cmds::plugin_install,
            cmds::mcp_add,
            cmds::mcp_remove,
            cmds::mcp_login,
            cmds::suggest_answer,
            cmds::browser_status,
            cmds::browser_test,
            cmds::consent_answer,
            cmds::drive_stop,
            cmds::walk_do,
            cmds::actions_status
        ])
        .setup(|app| {
            app.set_activation_policy(ActivationPolicy::Regular); // Dock icon + app menu, plus the menu-bar icon
            let handle = app.handle().clone();

            let (stt_tx, mut stt_rx) = tokio::sync::mpsc::unbounded_channel();
            let core = Core::new(handle.clone(), stt::Stt::spawn(stt_tx));
            app.manage(core.clone());

            overlay::create(&handle)?;
            build_tray(app)?;

            // Hotkey and mouse.
            let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel();
            hotkey::start(in_tx, core.settings().hotkey, hotkey::DictKey::from_setting(&core.settings().dictation_key));
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(ev) = in_rx.recv().await {
                    let c = c.clone();
                    // Chord/escape handling must not block mouse updates.
                    match ev {
                        hotkey::InputEvent::MouseMove { .. } | hotkey::InputEvent::MouseDown { .. } | hotkey::InputEvent::DictKey(_) | hotkey::InputEvent::DictAbort => c.on_input(ev).await,
                        _ => {
                            tokio::spawn(async move { c.on_input(ev).await });
                        }
                    }
                }
            });

            // Speech partials and mic level → overlay.
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(ev) = stt_rx.recv().await {
                    match ev {
                        stt::SttEvent::Partial(t) => {
                            c.partial.send_replace(t.clone());
                            c.emit(json!({"type": "partial", "text": t}));
                        }
                        stt::SttEvent::Level(l) => {
                            c.level.send_replace(l);
                            let _ = tauri::Emitter::emit_to(&c.app, "overlay", "ra", json!({"type": "level", "v": l}));
                        }
                    }
                }
            });

            // Start Codex and warm a thread right away (first turn would otherwise pay ~3-6 s).
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                if c.settings().route == settings::Route::Codex {
                    if let Err(e) = c.ensure_codex().await {
                        tracing::warn!("codex startup: {e:#}");
                        *c.codex_error.lock().unwrap() = Some(format!("{e:#}"));
                    }
                }
            });

            debug::start(core.clone());
            // F2: quiet mode (calls, screen sharing, Focus), polled off the main thread.
            let c = core.clone();
            tauri::async_runtime::spawn(async move { extras::start_quiet_poller(&c) });
            std::thread::spawn(photos::prune);

            // Agents, connectors, the browser bridge and the meeting chip: all in the background,
            // after a short pause so the launch and the first push-to-talk go first.
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                c.after_startup().await;
                c.agency.restore().await;
                connect::Connect::start(&c).await;
                // B11: ideas for today at app start (after 9:00); later, the first turn does it.
                tokio::time::sleep(std::time::Duration::from_secs(25)).await;
                c.agency.maybe_daily(&c, false);
            });

            // D4: remember which apps the user works in (30 days, local JSON); C8: maybe
            // suggest connecting the app that just came to the front.
            let recent = core.recent_apps.clone();
            let c = core.clone();
            native::watch_app_activations(move |bundle, name| {
                recent.record(&bundle, &name);
                let c = c.clone();
                tauri::async_runtime::spawn(async move { connect::Connect::consider(&c, Some(&bundle), None) });
            });
            if let (Some(name), Some(b)) = native::front_app() {
                if !b.starts_with("dev.kite.") {
                    let recent = core.recent_apps.clone();
                    std::thread::spawn(move || recent.record(&b, &name));
                }
            }
            let c = core.clone();
            tauri::async_runtime::spawn(async move { neural::Neural::preload(&c) });

            // Opening the app shows its window (first run: grant permissions there).
            if !Settings::path().exists() {
                let _ = core.settings().save();
            }
            if std::env::var("KITE_HIDDEN").is_err() {
                overlay::open_settings(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Kite")
        .run(|app, event| {
            // Clicking the Dock icon (or opening the app again) brings the window back.
            // Closing the window only hides it; Cmd+Q quits.
            match event {
                tauri::RunEvent::Reopen { .. } => overlay::open_settings(app),
                // Save job state (written 250 ms after each change) before quitting.
                tauri::RunEvent::Exit => {
                    let core = app.state::<Arc<Core>>().inner().clone();
                    tauri::async_runtime::block_on(async move {
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), core.agency.mgr.flush()).await;
                    });
                    tracing::info!("Kite quit; job state saved");
                }
                _ => {}
            }
        });
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let settings_i = MenuItem::with_id(app, "settings", "Open Kite", true, None::<&str>)?;
    let new_i = MenuItem::with_id(app, "new", "New conversation", true, None::<&str>)?;
    let talk_i = MenuItem::with_id(app, "talk", "Start talk mode (hands-free)", true, None::<&str>)?;
    let quit_i = MenuItem::with_id(app, "quit", "Quit Kite", true, None::<&str>)?;
    let hint = MenuItem::with_id(app, "hint", "Hold ⌃⌥ and talk", false, None::<&str>)?;
    let menu = Menu::with_items(app, &[&settings_i, &hint, &PredefinedMenuItem::separator(app)?, &talk_i, &new_i, &PredefinedMenuItem::separator(app)?, &quit_i])?;
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    TrayIconBuilder::with_id("main")
        .icon(icon)
        .icon_as_template(true)
        .tooltip("Kite")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "settings" => overlay::open_settings(app),
            "new" => {
                let core = app.state::<Arc<Core>>().inner().clone();
                tauri::async_runtime::spawn(async move { core.new_conversation().await });
            }
            "talk" => {
                let core = app.state::<Arc<Core>>().inner().clone();
                tauri::async_runtime::spawn(async move {
                    if core.talk.is_on().await {
                        talk::Talk::stop(&core).await;
                    } else if let Err(e) = talk::Talk::start(&core, None).await {
                        core.emit(json!({"type": "error", "message": format!("Talk mode: {e:#}")}));
                    }
                });
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .build(app)?;
    Ok(())
}
