//! The overlay window: one transparent, click-through web view that covers the display the
//! user is working on. It renders the buddy cursor, marks, cards and captions, and plays
//! the voice. It moves to whichever display the cursor is on at key-down.

use std::sync::Mutex;

use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder};

static CURRENT_FRAME: Mutex<Option<(i64, i64, i64, i64)>> = Mutex::new(None);

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let win = WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
        .title("Kite overlay")
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .focused(false)
        .accept_first_mouse(true)
        .visible(false)
        // Our own page asks for the mic (live voice / talk mode); macOS still asks the user once.
        .on_permission_request(|_, kind| match kind {
            tauri::webview::PermissionKind::Microphone => tauri::webview::PermissionResponse::Allow,
            _ => tauri::webview::PermissionResponse::Default,
        })
        .build()?;
    let ptr = win.ns_window()?;
    let ptr_addr = ptr as usize;
    app.run_on_main_thread(move || unsafe {
        crate::mac::native::configure_overlay(ptr_addr as *mut std::ffi::c_void);
    })?;
    let _ = win.set_ignore_cursor_events(true);
    follow_display(app, (0.0, 0.0));
    let _ = win.show();
    Ok(())
}

/// Cover the monitor that contains `cursor` (global points).
pub fn follow_display(app: &AppHandle, cursor: (f64, f64)) {
    let Some(win) = app.get_webview_window("overlay") else { return };
    let monitors = app.available_monitors().unwrap_or_default();
    let pick = monitors
        .iter()
        .find(|m| {
            let s = m.scale_factor();
            let (x, y) = (m.position().x as f64 / s, m.position().y as f64 / s);
            let (w, h) = (m.size().width as f64 / s, m.size().height as f64 / s);
            cursor.0 >= x && cursor.0 < x + w && cursor.1 >= y && cursor.1 < y + h
        })
        .or_else(|| monitors.first());
    let Some(m) = pick else { return };
    let s = m.scale_factor();
    let frame = (
        (m.position().x as f64 / s) as i64,
        (m.position().y as f64 / s) as i64,
        (m.size().width as f64 / s) as i64,
        (m.size().height as f64 / s) as i64,
    );
    // Size first, then position: macOS keeps a window's bottom-left corner when it resizes, so
    // positioning first and growing after pushed the overlay up off the screen (Y = -600).
    let place = |win: &tauri::WebviewWindow| {
        let _ = win.set_size(LogicalSize::new(frame.2 as f64, frame.3 as f64));
        let _ = win.set_position(LogicalPosition::new(frame.0 as f64, frame.1 as f64));
    };
    let mut cur = CURRENT_FRAME.lock().unwrap();
    let off = win.outer_position().ok().map(|p| {
        let s = win.scale_factor().unwrap_or(1.0);
        ((p.x as f64 / s).round() as i64, (p.y as f64 / s).round() as i64) != (frame.0, frame.1)
    });
    if *cur == Some(frame) && off != Some(true) {
        return;
    }
    *cur = Some(frame);
    place(&win);
    let _ = tauri::Emitter::emit_to(app, "overlay", "ra", serde_json::json!({"type": "frame", "x": frame.0, "y": frame.1, "w": frame.2, "h": frame.3}));
}

pub fn open_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("Kite")
        .inner_size(860.0, 640.0)
        .min_inner_size(640.0, 480.0)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .center()
        .build()
        .map(|w| {
            let _ = w.set_focus();
            // Closing hides the window (Kite keeps running in the menu bar and Dock).
            let w2 = w.clone();
            w.on_window_event(move |e| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                    api.prevent_close();
                    let _ = w2.hide();
                }
            });
        });
}
