//! On-screen windows with their owner, layer and frame (front to back), for "what is really
//! under this point" and "is a system prompt showing" checks. Owner pids and frames need no
//! permission; titles aren't read here.

use crate::ffi::*;

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenWindow {
    pub pid: i32,
    /// The owner's bundle id when it has one (`NSRunningApplication`).
    pub bundle: Option<String>,
    /// The owner's process name (e.g. "SecurityAgent", "UserNotificationCenter").
    pub owner: String,
    pub layer: i64,
    /// x, y, w, h in global points (top-left origin).
    pub frame: (f64, f64, f64, f64),
    pub alpha: f64,
}

impl ScreenWindow {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (fx, fy, fw, fh) = self.frame;
        x >= fx && x < fx + fw && y >= fy && y < fy + fh
    }

    /// Big enough and opaque enough to be something the user sees (not a 1×1 helper window).
    pub fn visible(&self) -> bool {
        self.alpha > 0.05 && self.frame.2 >= 24.0 && self.frame.3 >= 24.0
    }
}

fn bundle_of(pid: i32) -> Option<String> {
    use objc2_app_kit::NSRunningApplication;
    if pid <= 0 {
        return None;
    }
    objc2::rc::autoreleasepool(|_| NSRunningApplication::runningApplicationWithProcessIdentifier(pid).and_then(|a| a.bundleIdentifier()).map(|b| b.to_string()))
}

fn frame_of(d: CFTypeRef) -> Option<(f64, f64, f64, f64)> {
    let b = dict_get(d, unsafe { kCGWindowBounds });
    let get = |k: &str| -> Option<f64> {
        let key = Cf::str(k)?;
        cfnumber_to_f64(dict_get(b, key.as_ptr()))
    };
    Some((get("X")?, get("Y")?, get("Width")?, get("Height")?))
}

/// Every on-screen window, front to back (desktop elements excluded). A few ms.
pub fn screen_windows() -> Vec<ScreenWindow> {
    let mut out = Vec::new();
    let Some(list) = Cf::owned(unsafe {
        CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, 0)
    }) else {
        return out;
    };
    let mut bundles: std::collections::HashMap<i32, Option<String>> = std::collections::HashMap::new();
    unsafe {
        let n = CFArrayGetCount(list.as_ptr());
        for i in 0..n {
            let d = CFArrayGetValueAtIndex(list.as_ptr(), i);
            let pid = cfnumber_to_i64(dict_get(d, kCGWindowOwnerPID)).unwrap_or(-1) as i32;
            let Some(frame) = frame_of(d) else { continue };
            let bundle = bundles.entry(pid).or_insert_with(|| bundle_of(pid)).clone();
            out.push(ScreenWindow {
                pid,
                bundle,
                owner: cfstring_to_string(dict_get(d, kCGWindowOwnerName)).unwrap_or_default(),
                layer: cfnumber_to_i64(dict_get(d, kCGWindowLayer)).unwrap_or(0),
                frame,
                alpha: cfnumber_to_f64(dict_get(d, kCGWindowAlpha)).unwrap_or(1.0),
            });
        }
    }
    out
}

/// The front-most visible window under a global point, skipping `skip_pid`'s windows (Kite's own
/// click-through overlay). `None` over the bare desktop.
pub fn window_at(x: f64, y: f64, skip_pid: i32) -> Option<ScreenWindow> {
    pick_at(screen_windows(), x, y, skip_pid)
}

pub(crate) fn pick_at(wins: Vec<ScreenWindow>, x: f64, y: f64, skip_pid: i32) -> Option<ScreenWindow> {
    wins.into_iter().find(|w| w.pid != skip_pid && w.visible() && w.contains(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(pid: i32, frame: (f64, f64, f64, f64), alpha: f64) -> ScreenWindow {
        ScreenWindow { pid, bundle: None, owner: format!("p{pid}"), layer: 0, frame, alpha }
    }

    #[test]
    fn picks_the_front_window_under_a_point() {
        let wins = vec![
            w(1, (0.0, 0.0, 2000.0, 1200.0), 1.0),  // Kite's overlay (skipped)
            w(2, (100.0, 100.0, 10.0, 10.0), 1.0),  // tiny helper window (not visible)
            w(3, (50.0, 50.0, 300.0, 300.0), 0.0),  // fully transparent
            w(4, (80.0, 80.0, 200.0, 200.0), 1.0),  // a password manager mini window
            w(5, (0.0, 0.0, 1000.0, 1000.0), 1.0),  // the browser underneath
        ];
        assert_eq!(pick_at(wins.clone(), 105.0, 105.0, 1).map(|w| w.pid), Some(4));
        assert_eq!(pick_at(wins.clone(), 500.0, 500.0, 1).map(|w| w.pid), Some(5));
        assert_eq!(pick_at(wins.clone(), 1500.0, 500.0, 1), None);
        assert_eq!(pick_at(wins, 1500.0, 500.0, 99).map(|w| w.pid), Some(1));
    }

    #[test]
    fn lists_windows_quickly() {
        let t = std::time::Instant::now();
        let wins = screen_windows();
        assert!(t.elapsed() < std::time::Duration::from_secs(2));
        for w in wins {
            assert!(w.frame.2 >= 0.0 && w.frame.3 >= 0.0, "{w:?}");
        }
    }
}
