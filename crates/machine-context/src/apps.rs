//! Front app and the list of open apps (NSWorkspace + the CG window order).

use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};

use crate::cf::window_order_pids;

#[derive(Debug, Clone)]
pub(crate) struct AppInfo {
    pub pid: i32,
    pub name: Option<String>,
    pub bundle: Option<String>,
}

fn info(app: &NSRunningApplication) -> AppInfo {
    AppInfo {
        pid: app.processIdentifier(),
        name: app.localizedName().map(|n| n.to_string()),
        bundle: app.bundleIdentifier().map(|b| b.to_string()),
    }
}

fn is_regular(app: &NSRunningApplication) -> bool {
    app.activationPolicy() == NSApplicationActivationPolicy::Regular && !app.isTerminated()
}

/// Name and bundle of a pid (both None if it isn't an NSRunningApplication).
pub(crate) fn app_info(pid: i32) -> AppInfo {
    autoreleasepool(|_| match NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        Some(app) => info(&app),
        None => AppInfo { pid, name: None, bundle: None },
    })
}

/// The frontmost app; if it is `skip` (or ourselves), the next regular app by window order.
pub(crate) fn front_app(skip: &[i32]) -> Option<AppInfo> {
    autoreleasepool(|_| {
        let ws: Retained<NSWorkspace> = NSWorkspace::sharedWorkspace();
        if let Some(app) = ws.frontmostApplication()
            && !skip.contains(&app.processIdentifier())
        {
            return Some(info(&app));
        }
        for pid in window_order_pids() {
            if skip.contains(&pid) {
                continue;
            }
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
                && is_regular(&app)
            {
                return Some(info(&app));
            }
        }
        None
    })
}

/// Regular (Dock) apps, newest first: the front app, then apps by on-screen window order
/// (a good proxy for activation order), then the rest by launch date, newest first.
pub(crate) fn apps_open(skip: &[i32], front_pid: Option<i32>) -> Vec<String> {
    autoreleasepool(|_| {
        let order = window_order_pids();
        let ws: Retained<NSWorkspace> = NSWorkspace::sharedWorkspace();
        let apps = ws.runningApplications();
        let mut rows: Vec<(u8, usize, f64, String)> = Vec::new();
        for app in apps.iter() {
            if !is_regular(&app) {
                continue;
            }
            let pid = app.processIdentifier();
            if skip.contains(&pid) {
                continue;
            }
            let Some(name) = app.localizedName().map(|n| n.to_string()) else { continue };
            let launched = app.launchDate().map(|d| d.timeIntervalSince1970()).unwrap_or(0.0);
            let (tier, idx) = if Some(pid) == front_pid {
                (0, 0)
            } else if let Some(i) = order.iter().position(|p| *p == pid) {
                (1, i)
            } else {
                (2, 0)
            };
            rows.push((tier, idx, -launched, name));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.total_cmp(&b.2)));
        let mut out: Vec<String> = Vec::new();
        for (_, _, _, name) in rows {
            if !out.contains(&name) {
                out.push(name);
            }
        }
        out
    })
}
