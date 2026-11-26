//! A private local control socket for testing turns without a microphone:
//! `~/Library/Application Support/Kite/debug.sock` (owner-only), JSON lines:
//!   {"cmd":"ask","text":"…","image":"/path/optional.png"}
//!   {"cmd":"events","since":0}     → recent overlay events
//!   {"cmd":"status"}
//! Enabled only when settings.dev_tools is true or KITE_DEBUG=1.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use tauri::Manager;

use crate::core::Core;

pub fn start(core: Arc<Core>) {
    let enabled = core.settings().dev_tools || std::env::var("KITE_DEBUG").is_ok_and(|v| v == "1");
    if !enabled {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let path = crate::settings::dir().join("debug.sock");
        let _ = std::fs::create_dir_all(crate::settings::dir());
        let _ = std::fs::remove_file(&path);
        let Ok(listener) = UnixListener::bind(&path) else { return };
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        tracing::info!("debug socket at {}", path.display());
        while let Ok((stream, _)) = listener.accept().await {
            let core = core.clone();
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply = handle(&core, &line).await;
                    let _ = w.write_all(format!("{reply}\n").as_bytes()).await;
                }
            });
        }
    });
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Pt {
    x: f64,
    y: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(src: *const std::ffi::c_void) -> *mut std::ffi::c_void;
    fn CGEventGetLocation(ev: *mut std::ffi::c_void) -> Pt;
    fn CGEventCreateMouseEvent(src: *const std::ffi::c_void, ty: u32, p: Pt, button: u32) -> *mut std::ffi::c_void;
    fn CGEventCreateKeyboardEvent(src: *const std::ffi::c_void, key: u16, down: bool) -> *mut std::ffi::c_void;
    fn CGEventSetIntegerValueField(ev: *mut std::ffi::c_void, field: u32, v: i64);
    fn CGEventPost(tap: u32, ev: *mut std::ffi::c_void);
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(r: *const std::ffi::c_void);
}

/// Test-only "user" input: untagged CGEvents posted at the HID tap (debug socket only).
fn user_input(kind: &str, dx: f64, steps: u64) -> Value {
    unsafe {
        let probe = CGEventCreate(std::ptr::null());
        if probe.is_null() {
            return json!({"error": "no event"});
        }
        let mut p = CGEventGetLocation(probe);
        CFRelease(probe);
        let post = |ev: *mut std::ffi::c_void| {
            if !ev.is_null() {
                CGEventPost(0, ev);
                CFRelease(ev);
            }
        };
        match kind {
            "move" => {
                for _ in 0..steps {
                    p.x += dx;
                    let ev = CGEventCreateMouseEvent(std::ptr::null(), 5, p, 0);
                    CGEventSetIntegerValueField(ev, 4, dx as i64); // kCGMouseEventDeltaX
                    CGEventSetIntegerValueField(ev, 5, 0);
                    post(ev);
                    std::thread::sleep(std::time::Duration::from_millis(16));
                }
            }
            "esc" | "key" => {
                let code = if kind == "esc" { 53 } else { 79 }; // Esc, F18 (does nothing)
                post(CGEventCreateKeyboardEvent(std::ptr::null(), code, true));
                post(CGEventCreateKeyboardEvent(std::ptr::null(), code, false));
            }
            "click" => {
                post(CGEventCreateMouseEvent(std::ptr::null(), 1, p, 0));
                post(CGEventCreateMouseEvent(std::ptr::null(), 2, p, 0));
            }
            _ => return json!({"error": "kind is move|esc|key|click"}),
        }
        json!({"ok": true, "at": [p.x, p.y]})
    }
}

async fn handle(core: &Arc<Core>, line: &str) -> Value {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return json!({"error": "bad json"}) };
    match v["cmd"].as_str().unwrap_or("") {
        "ask" => {
            let text = v["text"].as_str().unwrap_or("").to_owned();
            let image = v["image"].as_str().map(std::path::PathBuf::from);
            let c = core.clone();
            tokio::spawn(async move {
                if let Err(e) = c.ask_text(text, image).await {
                    c.emit(json!({"type": "error", "message": format!("{e:#}")}));
                }
            });
            json!({"ok": true})
        }
        "move" => {
            // Replay pointer moves: {"points": [[x, y], …], "ms": 16} (global points).
            let ms = v["ms"].as_u64().unwrap_or(16);
            for p in v["points"].as_array().cloned().unwrap_or_default() {
                let (x, y) = (p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0));
                core.on_input(crate::mac::hotkey::InputEvent::MouseMove { x, y }).await;
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            json!({"ok": true})
        }
        "escape" => {
            core.on_input(crate::mac::hotkey::InputEvent::Escape).await;
            json!({"ok": true})
        }
        "hold" => {
            // Press or release the push-to-talk keys: {"down": true|false}.
            let ev = if v["down"].as_bool().unwrap_or(true) { crate::mac::hotkey::InputEvent::ChordDown } else { crate::mac::hotkey::InputEvent::ChordUp };
            core.on_input(ev).await;
            json!({"ok": true})
        }
        "ptt" => {
            // Simulate holding the push-to-talk keys for `secs` seconds (real mic + real STT).
            let secs = v["secs"].as_f64().unwrap_or(4.0);
            core.on_input(crate::mac::hotkey::InputEvent::ChordDown).await;
            tokio::time::sleep(std::time::Duration::from_secs_f64(secs)).await;
            core.on_input(crate::mac::hotkey::InputEvent::ChordUp).await;
            json!({"ok": true})
        }
        "capturable" => {
            let on = v["on"].as_bool().unwrap_or(true);
            let Some(w) = core.app.get_webview_window("overlay") else { return json!({"error": "no overlay"}) };
            let Ok(ptr) = w.ns_window() else { return json!({"error": "no window"}) };
            let addr = ptr as usize;
            let _ = core.app.run_on_main_thread(move || unsafe { crate::mac::native::set_overlay_capturable(addr as *mut std::ffi::c_void, on) });
            json!({"ok": true, "capturable": on})
        }
        "events" => {
            let since = v["since"].as_u64().unwrap_or(0) as usize;
            let log = core.log.lock().unwrap();
            json!({"total": log.len(), "events": log.iter().skip(since).cloned().collect::<Vec<_>>()})
        }
        "clear_events" => {
            core.log.lock().unwrap().clear();
            json!({"ok": true})
        }
        "status" => {
            let codex = core.codex.lock().await.clone();
            json!({"codex_running": codex.as_ref().is_some_and(|c| c.client.is_alive()),
                   "warm_spare": match &codex { Some(c) => c.pool.has_spare().await, None => false },
                   "codex_error": core.codex_error.lock().unwrap().clone(),
                   "talk_on": core.talk.is_on().await,
                   "hit_rects": core.hit_rects.lock().unwrap().clone(),
                   "overlay_ignoring": *core.overlay_ignoring.lock().unwrap(),
                   "drive_performing": core.drive.is_performing(),
                   "displays": crate::mac::capture::display_count(),
                   "permissions": {
                       "screen": crate::mac::capture::has_permission(),
                       "accessibility": crate::mac::native::ax_trusted(),
                       "input": crate::mac::hotkey::has_permission(),
                       "speech": crate::mac::stt::authorization(),
                       "microphone": crate::mac::native::mic_authorization(),
                   },
                   "overlay": core.app.get_webview_window("overlay").and_then(|w| {
                       let s = w.scale_factor().ok()?;
                       let p = w.outer_position().ok()?; let z = w.outer_size().ok()?;
                       Some(json!([p.x as f64 / s, p.y as f64 / s, z.width as f64 / s, z.height as f64 / s]))
                   })})
        }
        "set" => {
            // Patch settings in memory (and on disk), same as the Settings window.
            let mut cur = serde_json::to_value(core.settings()).unwrap_or_default();
            if let (Some(o), Some(p)) = (cur.as_object_mut(), v["patch"].as_object()) {
                for (k, val) in p {
                    o.insert(k.clone(), val.clone());
                }
            }
            match serde_json::from_value::<crate::settings::Settings>(cur) {
                Ok(next) => {
                    let _ = next.save();
                    *core.settings.write().unwrap() = next.clone();
                    core.emit(json!({"type": "settings", "settings": next.for_ui()}));
                    crate::neural::Neural::preload(core);
                    json!({"ok": true})
                }
                Err(e) => json!({"error": e.to_string()}),
            }
        }
        "talk" => {
            if v["on"].as_bool().unwrap_or(true) {
                let wav = v["wav"].as_str().map(std::path::PathBuf::from);
                match crate::talk::Talk::start(core, wav).await {
                    Ok(()) => json!({"ok": true}),
                    Err(e) => json!({"error": format!("{e:#}")}),
                }
            } else {
                crate::talk::Talk::stop(core).await;
                json!({"ok": true})
            }
        }
        "walk" => {
            if let Some(img) = v["image"].as_str() {
                *core.test_image.lock().unwrap() = Some(std::path::PathBuf::from(img));
            }
            core.walk_signal(if v["next"].as_bool().unwrap_or(true) { crate::core::WalkSignal::Next } else { crate::core::WalkSignal::Stop });
            json!({"ok": true})
        }
        "neural" => core.neural.status(),
        "photo" => {
            let q = v["query"].as_str().unwrap_or("").to_owned();
            let t = std::time::Instant::now();
            match crate::photos::find_with(core, &q, v["web_only"].as_bool().unwrap_or(false)).await {
                Ok(f) => json!({"ok": true, "via": f.via, "source": f.source, "path": f.path, "ms": t.elapsed().as_millis() as u64}),
                Err(e) => json!({"error": format!("{e:#}"), "ms": t.elapsed().as_millis() as u64}),
            }
        }
        "say" => {
            // Speak text with the natural voice and report how long until audio starts.
            let text = v["text"].as_str().unwrap_or("Hello there.").to_owned();
            let t = std::time::Instant::now();
            match crate::neural::Neural::ensure(core).await {
                Ok(voice) => {
                    let load = t.elapsed().as_millis();
                    voice.speak(0, 0, &text, &crate::neural::Neural::opts(core));
                    json!({"ok": true, "load_ms": load})
                }
                Err(e) => json!({"error": format!("{e:#}")}),
            }
        }
        "memory" => {
            // {"action": "files"|"read"|"remember"|"forget"|"block"|"history", "name", "text", "kind", "query"}
            let Some(m) = core.mem.store() else { return json!({"error": "no memory store"}) };
            let s = core.settings();
            let a = v["action"].as_str().unwrap_or("files").to_owned();
            let v2 = v.clone();
            let r = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                Ok(match a.as_str() {
                    "files" => json!(m.files().into_iter().map(|f| json!({"name": f.name, "size": f.size})).collect::<Vec<_>>()),
                    "read" => json!(m.read_file(v2["name"].as_str().unwrap_or("notes.md"))?),
                    "remember" => json!(m.remember(crate::mem::kind_of(v2["kind"].as_str()), v2["text"].as_str().unwrap_or(""))?),
                    "forget" => json!(m.forget(v2["query"].as_str().unwrap_or(""))?),
                    "block" => json!(crate::mem::block(Some(&m), s.memory_enabled, &s.user_name)),
                    "history" => json!(m.recent_history(8, std::time::Duration::from_secs(s.conversation_idle_secs))),
                    "dictionary" => json!(m.dictionary()),
                    _ => json!({"error": "unknown action"}),
                })
            })
            .await;
            core.mem.refresh_dictionary();
            match r {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => json!({"error": format!("{e:#}")}),
                Err(e) => json!({"error": e.to_string()}),
            }
        }
        "hints" => json!(core.speech_hints(crate::mac::native::front_app().0.as_deref())),
        "context" => {
            // Gather now (as a turn would) and return a summary plus the prompt lines (clipped).
            let s = core.settings();
            let t = std::time::Instant::now();
            let c = crate::context::spawn_gather(&s).await.unwrap_or_default();
            let c = crate::context::filter(c, &s);
            let lines: Vec<String> = crate::context::lines(&c).into_iter().map(|l| l.chars().take(v["clip"].as_u64().unwrap_or(300) as usize).collect()).collect();
            json!({"ms": t.elapsed().as_millis() as u64, "summary": crate::context::summary(&c), "lines": lines})
        }
        "last_context" => json!(core.last_context.lock().unwrap().clone()),
        "region" => {
            let r = &v["rect"];
            let rect = (r[0].as_f64().unwrap_or(0.0), r[1].as_f64().unwrap_or(0.0), r[2].as_f64().unwrap_or(100.0), r[3].as_f64().unwrap_or(100.0));
            let els = crate::context::spawn_region(rect, core.settings().excluded_apps).await.unwrap_or_default();
            json!({"line": crate::context::region_line(&els), "n": els.len()})
        }
        "emit" => {
            // Send an overlay event as the backend would (e.g. {"type":"folder_access","folder":"~/Desktop"}).
            core.emit(v["event"].clone());
            json!({"ok": true})
        }
        "open_settings" => {
            crate::overlay::open_settings(&core.app);
            if let (Some(p), Some(w)) = (v["page"].as_str(), core.app.get_webview_window("settings")) {
                if p.chars().all(|c| c.is_ascii_lowercase()) {
                    let _ = w.eval(&format!("location.hash = '#{p}'"));
                }
            }
            json!({"ok": true})
        }
        "eval" => {
            // Run JS in a window (debug builds of the UI): {"window": "settings", "js": "…"}.
            let label = v["window"].as_str().unwrap_or("settings");
            match core.app.get_webview_window(label) {
                Some(w) => json!({"ok": w.eval(v["js"].as_str().unwrap_or("")).is_ok()}),
                None => json!({"error": "no such window"}),
            }
        }
        "window_id" => {
            let label = v["window"].as_str().unwrap_or("settings").to_owned();
            let Some(w) = core.app.get_webview_window(&label) else { return json!({"error": "no such window"}) };
            let Ok(ptr) = w.ns_window() else { return json!({"error": "no window"}) };
            let addr = ptr as usize;
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = core.app.run_on_main_thread(move || {
                let _ = tx.send(unsafe { crate::mac::native::window_number(addr as *mut std::ffi::c_void) });
            });
            match rx.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(n) => json!({"id": n}),
                Err(_) => json!({"error": "timeout"}),
            }
        }
        "new_conversation" => {
            core.new_conversation().await;
            json!({"ok": true})
        }
        // ---- agents, connectors, browser (I2) ----
        "jobs" => {
            let list: Vec<Value> = core
                .agency
                .mgr
                .list()
                .into_iter()
                .map(|j| json!({"id": j.id, "title": j.title, "status": j.status, "status_line": j.status_line, "plan": j.plan, "needs": j.needs, "folder": j.folder, "result": j.result, "error": j.error, "routine": j.routine, "created_at": j.created_at, "started_at": j.started_at, "finished_at": j.finished_at}))
                .collect();
            json!({"jobs": list, "launching": core.agency.has_launch(), "status_line": core.agency.status_line()})
        }
        "job" => match core.agency.mgr.get(v["id"].as_str().unwrap_or("")) {
            Some(d) => json!(d),
            None => json!({"error": "no such job"}),
        },
        "job_spawn" => {
            // {"task", "title"?, "window": true → through the 4 s launch window like a voice ask}
            let task = v["task"].as_str().unwrap_or("").to_owned();
            let title = v["title"].as_str().unwrap_or("").to_owned();
            let spec = agents::JobSpec { title, task, ..Default::default() };
            if v["window"].as_bool().unwrap_or(false) {
                json!({"launch": core.agency.prelaunch(core, spec)})
            } else {
                match core.agency.mgr.spawn(spec).await {
                    Ok(id) => json!({"id": id}),
                    Err(e) => json!({"error": format!("{e:#}")}),
                }
            }
        }
        "job_answer" => {
            // {"id"?, "request"?, "answer"}: without id/request, the first open need.
            let (mut id, mut req) = (v["id"].as_str().unwrap_or("").to_owned(), v["request"].as_str().unwrap_or("").to_owned());
            if id.is_empty() || req.is_empty() {
                if let Some((j, n)) = core.agency.mgr.list().into_iter().filter(|j| j.status == agents::JobStatus::NeedsYou).find_map(|j| j.needs.first().cloned().map(|n| (j.id.clone(), n))) {
                    id = j;
                    req = n.request;
                }
            }
            if id.is_empty() {
                return json!({"error": "no open need"});
            }
            core.agency.mgr.answer(&id, &req, agents::Answer::from_json(&v["answer"])).await;
            json!({"ok": true, "id": id, "request": req})
        }
        "job_cancel" => {
            let id = v["id"].as_str().unwrap_or("");
            if id.starts_with("launch-") || id.is_empty() {
                json!({"cancelled_launch": core.agency.cancel_launch(if id.is_empty() { None } else { Some(id) })})
            } else {
                core.agency.mgr.cancel(id).await;
                json!({"ok": true})
            }
        }
        "job_resume" => match core.agency.mgr.resume(v["id"].as_str().unwrap_or("")).await {
            Ok(()) => json!({"ok": true}),
            Err(e) => json!({"error": format!("{e:#}")}),
        },
        "job_follow_up" => match core.agency.mgr.follow_up(v["id"].as_str().unwrap_or(""), v["text"].as_str().unwrap_or("").to_owned()).await {
            Ok(()) => json!({"ok": true}),
            Err(e) => json!({"error": format!("{e:#}")}),
        },
        "job_delete" => {
            core.agency.mgr.delete_with_folder(v["id"].as_str().unwrap_or(""), v["folder"].as_bool().unwrap_or(false)).await;
            // Same as the Tauri `job_delete`: its on-screen step, tab approvals and tabs go too.
            core.agency.forget_job(core, v["id"].as_str().unwrap_or(""));
            json!({"ok": true})
        }
        // The same gate as a spoken reply: only the latest visible, recent card is answered.
        "voice_answer" => json!({"reply": core.answer_card(v["text"].as_str().unwrap_or("")).await}),
        "need_visible" => {
            let card = v["job"].as_str().map(|j| (j.to_owned(), v["requests"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()));
            core.need_visible(card);
            json!({"ok": true})
        }
        "routines" => json!(core.agency.mgr.routines().list()),
        "routine_save" => match serde_json::from_value::<agents::Routine>(v["routine"].clone()).map_err(anyhow::Error::from).and_then(|r| core.agency.mgr.routines().save(r)) {
            Ok(r) => json!(r),
            Err(e) => json!({"error": format!("{e:#}")}),
        },
        "routine_run" => match core.agency.mgr.routines().run_now(v["id"].as_str().unwrap_or("")).await {
            Ok(id) => json!({"job": id}),
            Err(e) => json!({"error": format!("{e:#}")}),
        },
        "routine_delete" => json!({"removed": core.agency.mgr.routines().remove(v["id"].as_str().unwrap_or(""))}),
        "suggestions" => {
            if v["force"].as_bool().unwrap_or(false) {
                core.agency.maybe_daily(core, true);
            }
            json!(core.agency.suggestions())
        }
        "connectors" => crate::connect::Connect::state(core).await,
        "catalog_refresh" => {
            let c = core.clone();
            tokio::spawn(async move { c.connect.refresh_catalog(&c).await });
            json!({"ok": true})
        }
        "mcp_add" => match crate::connect::Connect::mcp_add(core, v["entry"].clone()).await {
            Ok(()) => json!({"ok": true}),
            Err(e) => json!({"error": format!("{e:#}")}),
        },
        "mcp_remove" => match crate::connect::Connect::mcp_remove(core, v["name"].as_str().unwrap_or("")).await {
            Ok(()) => json!({"ok": true}),
            Err(e) => json!({"error": format!("{e:#}")}),
        },
        "agent_cfg" => {
            let c = core.agency.mgr.cfg();
            json!({"model": c.model, "effort": c.effort, "max_running": c.max_running, "mcp_servers": c.mcp_servers.keys().collect::<Vec<_>>(), "skills_roots": c.skills_roots, "apps_enabled": c.apps_enabled, "config_overrides": c.config_overrides, "keep_days": c.keep_days})
        }
        "browser" => {
            if v["test"].as_bool().unwrap_or(false) {
                match core.connect.browser_test().await {
                    Ok(r) => r,
                    Err(e) => json!({"error": format!("{e:#}")}),
                }
            } else {
                core.connect.browser_status()
            }
        }
        "meeting" => crate::connect::check_meeting(core).await,
        "announce" => {
            let c = core.clone();
            let t = v["text"].as_str().unwrap_or("Your background job is done.").to_owned();
            tokio::spawn(async move { c.announce(t).await });
            json!({"ok": true})
        }
        "suggest" => {
            crate::connect::Connect::consider(core, v["bundle"].as_str(), v["url"].as_str());
            json!({"ok": true})
        }
        // ---- drive, consent, dictation, quiet, login item (I3) ----
        "drive" => {
            // {"goal", "origin"?: "user"|"model"|"walk", "max_steps"?, "wait"?: true → reply with the outcome}
            let goal = v["goal"].as_str().unwrap_or("").to_owned();
            let origin = match v["origin"].as_str().unwrap_or("user") {
                "model" => crate::drivemode::Origin::Model,
                "walk" => crate::drivemode::Origin::Walk,
                _ => crate::drivemode::Origin::User,
            };
            let mut req = crate::drivemode::Request::new(goal.clone(), origin);
            req.max_steps = v["max_steps"].as_u64().unwrap_or(0) as u32;
            let (line, go) = crate::drivemode::opening_line(core, &goal, origin);
            if !go {
                return json!({"started": false, "line": line});
            }
            if v["wait"].as_bool().unwrap_or(false) {
                let out = crate::drivemode::run(core, req).await;
                json!({"started": true, "line": line, "outcome": out})
            } else {
                crate::drivemode::spawn(core, req);
                json!({"started": true, "line": line})
            }
        }
        "consent" => {
            // {"answer": "yes"|"always"|"no", "id"?}
            let Some(a) = crate::drivemode::Answer::parse(v["answer"].as_str().unwrap_or("")) else { return json!({"error": "answer is yes|always|no"}) };
            json!({"answered": core.drive.answer(v["id"].as_str(), a)})
        }
        "drive_stop" => {
            core.drive.stop(crate::drivemode::StopWhy::Button);
            json!({"ok": true})
        }
        "drive_state" => core.drive.answers_json(),
        "drive_forget" => {
            core.drive.forget_answers();
            json!({"ok": true})
        }
        "walk_do" => match core.walk_do() {
            Ok(line) => json!({"ok": true, "line": line}),
            Err(e) => json!({"error": e}),
        },
        "dictate" => {
            // Simulate the end of a dictation: insert `text` at the cursor (refuses password fields).
            let text = v["text"].as_str().unwrap_or("").to_owned();
            match crate::extras::insert(&text).await {
                Ok(m) => json!({"ok": true, "method": m}),
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "dict_key" => {
            // Simulate the dictation key: {"down": true|false} or {"abort": true}.
            if v["abort"].as_bool().unwrap_or(false) {
                core.on_input(crate::mac::hotkey::InputEvent::DictAbort).await;
            } else {
                core.on_input(crate::mac::hotkey::InputEvent::DictKey(v["down"].as_bool().unwrap_or(true))).await;
            }
            json!({"ok": true})
        }
        "secure" => json!({"focused_is_secure": tokio::task::spawn_blocking(mac_extras::focused_is_secure).await.unwrap_or(false), "front": crate::mac::native::front_app().0}),
        "inject_audio" => {
            // {"path": "/abs/q.wav"}: feed a mono float WAV to speech recognition in place of the mic.
            match v["path"].as_str().map(std::path::Path::new) {
                Some(p) => match crate::mac::stt::inject_test_audio(p) {
                    Ok(secs) => json!({"ok": true, "secs": secs}),
                    Err(e) => json!({"error": format!("{e:#}")}),
                },
                None => json!({"error": "path required"}),
            }
        }
        "miclevel" => {
            // {"secs": 4}: listen like push-to-talk and report the mic level Kite receives (max, mean).
            let secs = v["secs"].as_f64().unwrap_or(4.0).clamp(0.5, 15.0);
            core.stt.start(Vec::new());
            let (mut max, mut sum, mut n) = (0f32, 0f32, 0u32);
            let t0 = std::time::Instant::now();
            while t0.elapsed().as_secs_f64() < secs {
                let l = *core.level.borrow();
                max = max.max(l);
                sum += l;
                n += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            core.stt.cancel();
            json!({"max": max, "mean": if n > 0 { sum / n as f32 } else { 0.0 }, "samples": n})
        }
        "quiet" => {
            // {"force": {"on": true, "reason": "call"}} | {"force": null} to clear; always reports.
            if v.get("force").is_some() {
                let f = &v["force"];
                core.quiet.lock().unwrap().forced = f.is_object().then(|| (f["on"].as_bool().unwrap_or(true), f["reason"].as_str().unwrap_or("call").to_owned()));
            }
            let own = std::process::id() as i32;
            let report = tokio::task::spawn_blocking(move || mac_extras::quiet_report(own, false)).await.ok();
            let q = core.quiet.lock().unwrap().clone();
            json!({"on": q.on, "reason": q.reason, "forced": q.forced.map(|(on, r)| json!({"on": on, "reason": r})), "report": report})
        }
        "login" => {
            // {"on": true|false} registers / unregisters through save_settings' path; reports the status.
            if let Some(on) = v["on"].as_bool() {
                if let Err(e) = mac_extras::set_login_item(on) {
                    return json!({"error": format!("{e:#}"), "status": crate::extras::login_status()});
                }
                let mut s = core.settings();
                s.open_at_login = on;
                let _ = s.save();
                *core.settings.write().unwrap() = s;
            }
            json!({"status": crate::extras::login_status(), "setting": core.settings().open_at_login})
        }
        "actions_status" => crate::extras::actions_status(core),
        "perform" => {
            // One tagged drive action, no model and no consent (debug socket only): {"action": {...}}.
            let a = v["action"].clone();
            let r = tokio::task::spawn_blocking(move || drive::parse_action(&a).and_then(|x| drive::perform(&x, &drive::Opts::default()))).await;
            match r {
                Ok(Ok(())) => json!({"ok": true}),
                Ok(Err(e)) => json!({"error": format!("{e:#}")}),
                Err(e) => json!({"error": e.to_string()}),
            }
        }
        "user_input" => {
            // Post UNTAGGED events through Kite (Accessibility), which the taps see exactly like the
            // user's own input: {"kind": "move"|"esc"|"key"|"click", "dx"?, "steps"?}. Tests handback.
            let kind = v["kind"].as_str().unwrap_or("move").to_owned();
            let (dx, steps) = (v["dx"].as_f64().unwrap_or(12.0), v["steps"].as_u64().unwrap_or(20));
            tokio::task::spawn_blocking(move || user_input(&kind, dx, steps)).await.unwrap_or_else(|e| json!({"error": e.to_string()}))
        }
        "act" => {
            // Run one action op as the brain would ({"op": {"t": "open_app", "name": "TextEdit"}}).
            crate::extras::action_op(core, &v["op"]);
            json!({"ok": true})
        }
        _ => json!({"error": "unknown cmd"}),
    }
}
