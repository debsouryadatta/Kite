//! One-shot screen capture with ScreenCaptureKit.
//!
//! Captures the display under the cursor at a bounded size (long edge ≤ `max_edge` px),
//! excluding Kite's own windows and any excluded apps (password managers…), and writes
//! a JPEG (quality 0.8) to a private temp file. Coordinates the model returns are in this
//! image's pixel space; [`Shot::to_screen`] maps them back to global screen points.

use std::path::PathBuf;
use std::time::Instant;

use screencapturekit::prelude::*;
use screencapturekit::screenshot_manager::{CGImageExt, ImageFormat, SCScreenshotManager};

#[derive(Debug, Clone, serde::Serialize)]
pub struct Shot {
    pub path: PathBuf,
    /// Image size in pixels.
    pub width: u32,
    pub height: u32,
    /// The captured display's frame in global points (top-left origin).
    pub display_x: f64,
    pub display_y: f64,
    pub display_w: f64,
    pub display_h: f64,
    pub display_id: u32,
    pub took_ms: u128,
    /// Smaller captures of the user's other displays (context only; marks never go there).
    pub others: Vec<OtherShot>,
}

/// A context-only capture of a display without the cursor.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OtherShot {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub display_x: f64,
    pub display_y: f64,
    pub display_w: f64,
    pub display_h: f64,
    pub display_id: u32,
}

impl OtherShot {
    /// Where this display sits relative to `main` (for the model: "to the left of the main one").
    pub fn place(&self, main: &Shot) -> &'static str {
        let (cx, cy) = (self.display_x + self.display_w / 2.0, self.display_y + self.display_h / 2.0);
        let (mx, my) = (main.display_x + main.display_w / 2.0, main.display_y + main.display_h / 2.0);
        let (dx, dy) = (cx - mx, cy - my);
        if dx.abs() >= dy.abs() {
            if dx < 0.0 { "left of" } else { "right of" }
        } else if dy < 0.0 {
            "above"
        } else {
            "below"
        }
    }
}

/// Number of active displays (CoreGraphics, microseconds; no ScreenCaptureKit round trip).
pub fn display_count() -> u32 {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    }
    let mut n = 0u32;
    // SAFETY: a NULL list with max 0 only asks for the count.
    if unsafe { CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut n) } == 0 { n } else { 1 }
}

impl Shot {
    /// Image pixel → global screen point.
    pub fn to_screen(&self, x: f64, y: f64) -> (f64, f64) {
        (self.display_x + x * self.display_w / self.width as f64, self.display_y + y * self.display_h / self.height as f64)
    }

    /// Image pixel → point relative to the captured display (what the overlay uses).
    pub fn scale(&self) -> f64 {
        self.display_w / self.width as f64
    }
}

pub fn has_permission() -> bool {
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn request_permission() -> bool {
    unsafe extern "C" {
        fn CGRequestScreenCaptureAccess() -> bool;
    }
    unsafe { CGRequestScreenCaptureAccess() }
}

/// Capture the display containing `cursor` (global points). Blocking; call from a blocking
/// task. ~30–80 ms on Apple Silicon.
pub fn capture(cursor: (f64, f64), max_edge: u32, excluded_bundles: &[String], out_dir: &std::path::Path) -> anyhow::Result<Shot> {
    let t0 = Instant::now();
    let content = SCShareableContent::get().map_err(|e| anyhow::anyhow!("screen capture unavailable: {e}"))?;
    let displays = content.displays();
    let display = displays.get(main_index(&displays, cursor)).ok_or_else(|| anyhow::anyhow!("no display found"))?;
    let frame = display.frame();
    let (path, image_w, image_h) = shoot(&content, display, max_edge, excluded_bundles, out_dir, "shot")?;
    Ok(Shot {
        path,
        width: image_w,
        height: image_h,
        display_x: frame.origin.x,
        display_y: frame.origin.y,
        display_w: frame.size.width,
        display_h: frame.size.height,
        display_id: display.display_id(),
        took_ms: t0.elapsed().as_millis(),
        others: Vec::new(),
    })
}

/// Capture every display except the one under `cursor`, long edge ≤ `max_edge` (D1). Blocking.
/// Call only when [`display_count`] > 1; runs in parallel with [`capture`].
pub fn capture_others(cursor: (f64, f64), max_edge: u32, excluded_bundles: &[String], out_dir: &std::path::Path) -> anyhow::Result<Vec<OtherShot>> {
    let content = SCShareableContent::get().map_err(|e| anyhow::anyhow!("screen capture unavailable: {e}"))?;
    let displays = content.displays();
    let main = main_index(&displays, cursor);
    let mut out = Vec::new();
    for (i, d) in displays.iter().enumerate() {
        if i == main {
            continue;
        }
        let f = d.frame();
        match shoot(&content, d, max_edge, excluded_bundles, out_dir, "other") {
            Ok((path, width, height)) => out.push(OtherShot {
                path,
                width,
                height,
                display_x: f.origin.x,
                display_y: f.origin.y,
                display_w: f.size.width,
                display_h: f.size.height,
                display_id: d.display_id(),
            }),
            Err(e) => tracing::debug!("capture other display: {e:#}"),
        }
    }
    Ok(out)
}

/// The display containing `cursor` (global points), else the first one.
fn main_index(displays: &[SCDisplay], cursor: (f64, f64)) -> usize {
    displays
        .iter()
        .position(|d| {
            let f = d.frame();
            cursor.0 >= f.origin.x && cursor.0 < f.origin.x + f.size.width && cursor.1 >= f.origin.y && cursor.1 < f.origin.y + f.size.height
        })
        .unwrap_or(0)
}

/// One display → a JPEG in `out_dir`. Returns (path, width, height).
fn shoot(content: &SCShareableContent, display: &SCDisplay, max_edge: u32, excluded_bundles: &[String], out_dir: &std::path::Path, prefix: &str) -> anyhow::Result<(PathBuf, u32, u32)> {
    let frame = display.frame();
    // Hide only Kite's own overlay (marks/cursor), never Kite's main window: the user may be
    // asking about Kite itself. Excluded apps (password managers…) are hidden entirely.
    let me = std::process::id() as i32;
    let apps = content.applications();
    let excluded: Vec<&SCRunningApplication> = apps.iter().filter(|a| excluded_bundles.iter().any(|b| b == &a.bundle_identifier())).collect();
    let windows = content.windows();
    let overlay: Vec<&SCWindow> = windows
        .iter()
        .filter(|w| w.owning_application().is_some_and(|a| a.process_id() == me) && w.title().is_some_and(|t| t == "Kite overlay"))
        .collect();

    let filter = SCContentFilter::create()
        .with_display(display)
        .with_excluding_windows(&overlay)
        .with_excluding_applications(&excluded, &[])
        .build()
        .map_err(|e| anyhow::anyhow!("filter: {e}"))?;

    let (w, h) = fit(frame.size.width, frame.size.height, max_edge);
    let config = SCStreamConfiguration::new().with_width(w as u32).with_height(h as u32);
    let image = SCScreenshotManager::capture_image(&filter, &config).map_err(|e| anyhow::anyhow!("capture failed: {e}"))?;

    std::fs::create_dir_all(out_dir)?;
    prune(out_dir, prefix, 30);
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    let path = out_dir.join(format!("{prefix}-{ms}-{}.jpg", display.display_id()));
    image
        .save(&path.to_string_lossy(), ImageFormat::Jpeg(0.8))
        .map_err(|e| anyhow::anyhow!("jpeg: {e}"))?;
    Ok((path, image.width() as u32, image.height() as u32))
}

/// Scale (w, h) points so the long edge is at most `max_edge`, keeping aspect ratio.
/// Retina displays are captured at point size (not 2×): it is what the model needs and it
/// keeps image tokens low.
/// Keep only the newest `keep` screenshots in `dir`.
fn prune(dir: &std::path::Path, prefix: &str, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let prefix = format!("{prefix}-");
    let mut files: Vec<_> = rd
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(p);
    }
}

pub fn fit(w: f64, h: f64, max_edge: u32) -> (usize, usize) {
    let long = w.max(h).max(1.0);
    let s = (max_edge as f64 / long).min(1.0);
    ((w * s).round().max(1.0) as usize, (h * s).round().max(1.0) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_long_edge() {
        assert_eq!(fit(1512.0, 982.0, 1280), (1280, 831));
        assert_eq!(fit(800.0, 600.0, 1280), (800, 600));
    }
}
