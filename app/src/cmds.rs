//! Tauri commands for the agency pages (I2): Jobs, Routines, Connectors, Browser and the
//! daily ideas on Home. The overlay's job chips and cards use the same commands.

use std::sync::Arc;

use agents::{Answer, JobSpec, Routine};
use serde_json::{Value, json};
use tauri::State;

use crate::core::Core;

type CoreState<'a> = State<'a, Arc<Core>>;

fn err(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    s.strip_prefix("Error: ").unwrap_or(&s).to_owned()
}

// ---- jobs -----------------------------------------------------------------------------------

#[tauri::command]
pub fn jobs_list(core: CoreState) -> Value {
    json!(core.agency.mgr.list())
}

#[tauri::command]
pub fn job_get(core: CoreState, id: String) -> Result<Value, String> {
    core.agency.mgr.get(&id).map(|d| json!(d)).ok_or_else(|| "That job isn't in the list anymore.".to_string())
}

/// From the Jobs page ("New job") and "Do it" on an idea: the click is the user's go-ahead, so
/// there is no launch window. The job gets the user's memory as background.
#[tauri::command]
pub async fn job_spawn(core: CoreState<'_>, title: Option<String>, task: String) -> Result<String, String> {
    let core = core.inner().clone();
    let s = core.settings();
    let store = core.mem.store();
    let block = tokio::task::spawn_blocking(move || crate::mem::block(store.as_deref(), s.memory_enabled, &s.user_name)).await.unwrap_or_default();
    let title = title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| crate::agency::job_title(&task));
    let spec = JobSpec { title, task, context: (!block.is_empty()).then_some(block), ..Default::default() };
    core.agency.mgr.spawn(spec).await.map_err(err)
}

#[tauri::command]
pub async fn job_cancel(core: CoreState<'_>, id: String) -> Result<(), String> {
    if id.starts_with("launch-") {
        core.agency.cancel_launch(Some(&id));
        return Ok(());
    }
    core.agency.mgr.cancel(&id).await;
    Ok(())
}

#[tauri::command]
pub async fn job_delete(core: CoreState<'_>, id: String) -> Result<(), String> {
    core.agency.mgr.delete(&id).await;
    // Its on-screen step, tab approvals and browser tabs go with it.
    core.agency.forget_job(core.inner(), &id);
    Ok(())
}

#[tauri::command]
pub async fn job_follow_up(core: CoreState<'_>, id: String, text: String) -> Result<(), String> {
    core.agency.mgr.follow_up(&id, text).await.map_err(err)
}

/// `answer`: "approve" | "approve_always" | "deny" | {"text"} | {"choice"} (also "yes"/"no"/
/// "always"); `Answer::from_json` maps "approve_always" to `ApproveAlways`.
#[tauri::command]
pub async fn job_answer(core: CoreState<'_>, id: String, request: String, answer: Value) -> Result<(), String> {
    let a = Answer::from_json(&answer);
    // The kind only: typed answers can be addresses, keys or other private text.
    tracing::info!("agents: answer for {id} / {request}: {}", a.kind_str());
    core.agency.mgr.answer(&id, &request, a).await;
    Ok(())
}

#[tauri::command]
pub async fn job_resume(core: CoreState<'_>, id: String) -> Result<(), String> {
    core.agency.mgr.resume(&id).await.map_err(err)
}

/// Open the job folder or a document in it, or reveal a file in Finder. Apps, scripts and
/// other launchers (even inside the folder) and the job's listed files outside its folder are
/// only shown in Finder; nothing else outside the job is touched.
#[tauri::command]
pub async fn job_open(core: CoreState<'_>, id: String, path: Option<String>, reveal: Option<bool>) -> Result<(), String> {
    let d = core.agency.mgr.get(&id).ok_or_else(|| "That job isn't in the list anymore.".to_string())?;
    let artifacts = d.summary.result.as_ref().map(|r| r.artifacts.clone()).unwrap_or_default();
    if let Some(u) = path.as_deref().filter(|p| p.starts_with("https://") || p.starts_with("http://")) {
        if !artifacts.iter().any(|a| a == u) {
            return Err("Kite only opens links the job listed.".into());
        }
        std::process::Command::new("/usr/bin/open").arg(u).spawn().map_err(err)?;
        return Ok(());
    }
    let folder = std::path::PathBuf::from(&d.summary.folder);
    let want_reveal = reveal.unwrap_or(false);
    let action = tokio::task::spawn_blocking(move || crate::agency::open_target(&folder, &artifacts, path.as_deref(), want_reveal)).await.map_err(err)?.map_err(err)?;
    let mut cmd = std::process::Command::new("/usr/bin/open");
    match &action {
        agents::folder::OpenAction::Open(p) => {
            cmd.arg(p);
        }
        agents::folder::OpenAction::Reveal(p) => {
            if !want_reveal {
                core.emit(json!({"type": "toast", "message": "Shown in Finder: Kite doesn't open apps, scripts or files outside the job folder for you."}));
            }
            cmd.arg("-R").arg(p);
        }
    }
    cmd.spawn().map_err(err)?;
    Ok(())
}

// ---- routines -------------------------------------------------------------------------------

#[tauri::command]
pub fn routines_list(core: CoreState) -> Value {
    json!(core.agency.mgr.routines().list())
}

#[tauri::command]
pub fn routine_save(core: CoreState, routine: Value) -> Result<Value, String> {
    let r: Routine = serde_json::from_value(routine).map_err(|e| format!("That routine isn't complete: {e}"))?;
    core.agency.mgr.routines().save(r).map(|r| json!(r)).map_err(err)
}

#[tauri::command]
pub fn routine_delete(core: CoreState, id: String) -> Result<(), String> {
    core.agency.mgr.routines().remove(&id);
    Ok(())
}

#[tauri::command]
pub async fn routine_run(core: CoreState<'_>, id: String) -> Result<String, String> {
    core.agency.mgr.routines().run_now(&id).await.map_err(err)
}

// ---- daily ideas (B11) ------------------------------------------------------------------------

#[tauri::command]
pub fn suggestions_get(core: CoreState) -> Value {
    json!(core.agency.suggestions())
}

// ---- connectors -------------------------------------------------------------------------------

#[tauri::command]
pub async fn connectors_state(core: CoreState<'_>) -> Result<Value, String> {
    let core = core.inner().clone();
    Ok(crate::connect::Connect::state(&core).await)
}

/// The "use in Kite" switch for a linked app: Kite-side only (job threads get
/// `apps.<id>.enabled = false`); Codex's config is never written.
#[tauri::command]
pub async fn app_set_enabled(core: CoreState<'_>, id: String, enabled: bool) -> Result<(), String> {
    let core = core.inner().clone();
    if id.trim().is_empty() || id.len() > 200 {
        return Err("bad app id".into());
    }
    let next = {
        let mut s = core.settings.write().unwrap();
        s.apps_disabled.retain(|x| x != &id);
        if !enabled {
            s.apps_disabled.push(id.clone());
        }
        s.clone()
    };
    next.save().map_err(err)?;
    crate::connect::refresh_agent_cfg(&core).await;
    core.broadcast(json!({"type": "connectors_changed"}));
    Ok(())
}

#[tauri::command]
pub async fn plugin_install(core: CoreState<'_>, id: String) -> Result<Value, String> {
    let core = core.inner().clone();
    let r = crate::connect::Connect::plugin_install(&core, &id).await.map_err(err)?;
    core.broadcast(json!({"type": "connectors_changed"}));
    Ok(r)
}

#[tauri::command]
pub async fn mcp_add(core: CoreState<'_>, entry: Value) -> Result<(), String> {
    let core = core.inner().clone();
    crate::connect::Connect::mcp_add(&core, entry).await.map_err(err)?;
    core.broadcast(json!({"type": "connectors_changed"}));
    Ok(())
}

#[tauri::command]
pub async fn mcp_remove(core: CoreState<'_>, name: String) -> Result<(), String> {
    let core = core.inner().clone();
    crate::connect::Connect::mcp_remove(&core, &name).await.map_err(err)?;
    core.broadcast(json!({"type": "connectors_changed"}));
    Ok(())
}

#[tauri::command]
pub async fn mcp_login(core: CoreState<'_>, name: String) -> Result<Value, String> {
    let core = core.inner().clone();
    let url = crate::connect::Connect::mcp_login(&core, &name).await.map_err(err)?;
    Ok(json!({"url": url}))
}

#[tauri::command]
pub async fn suggest_answer(core: CoreState<'_>, key: String, answer: String) -> Result<(), String> {
    let core = core.inner().clone();
    crate::connect::Connect::suggest_answer(&core, &key, &answer).await.map_err(err)
}

// ---- browser ----------------------------------------------------------------------------------

#[tauri::command]
pub fn browser_status(core: CoreState) -> Value {
    core.connect.browser_status()
}

#[tauri::command]
pub async fn browser_test(core: CoreState<'_>) -> Result<Value, String> {
    core.connect.browser_test().await.map_err(err)
}

// ---- drive, consent and the Actions page (I3) -------------------------------------------------

/// A consent card's buttons: "yes" | "always" | "no".
#[tauri::command]
pub fn consent_answer(core: CoreState, id: String, answer: String) -> Result<(), String> {
    let a = crate::drivemode::Answer::parse(&answer).ok_or_else(|| "Unknown answer.".to_string())?;
    if core.drive.answer(Some(&id), a) { Ok(()) } else { Err("That question has already closed.".into()) }
}

/// The ■ on the drive pill.
#[tauri::command]
pub fn drive_stop(core: CoreState) {
    core.drive.stop(crate::drivemode::StopWhy::Button);
}

/// The walkthrough pill's "Do it for me". Async so it runs on the Tokio runtime: the drive it
/// starts spawns tasks, and a sync command runs on the main thread outside the runtime, where
/// `tokio::spawn` panics inside the WebKit IPC callback and aborts Kite (REVIEW-core #1).
#[tauri::command]
pub async fn walk_do(core: CoreState<'_>) -> Result<(), String> {
    let core = core.inner().clone();
    let line = core.walk_do()?;
    core.emit(json!({"type": "toast", "message": line}));
    Ok(())
}

/// Live status for Settings → Actions: permissions, login item, quiet mode.
#[tauri::command]
pub fn actions_status(core: CoreState) -> Value {
    crate::extras::actions_status(&core)
}
