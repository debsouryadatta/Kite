//! Handback watcher: a listen-only CGEventTap on its own thread and run loop that watches the
//! user's own input while Kite drives. Tagged (Kite) events are ignored. It never blocks input.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};

use crate::KITE_EVENT_TAG;
use crate::ffi::{self, Ref};
use crate::keys::KC_ESCAPE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handback {
    /// The user moved the mouse a lot: hold further actions.
    Paused,
    /// The mouse has rested for `rest_ms`: carry on.
    Resumed,
    /// Hand control back. Sent once; the watcher goes quiet afterwards.
    Stop(StopReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Escape,
    UserClick,
    UserKey,
    UserScroll,
    /// Not emitted by the watcher: for the app (push-to-talk chord).
    Hotkey,
    /// Not emitted by the watcher: for the app (stop button, consent revoked...).
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WatchCfg {
    pub pause_move_pt: f64,
    pub pause_window_ms: u64,
    pub rest_ms: u64,
}

impl Default for WatchCfg {
    fn default() -> Self {
        Self { pause_move_pt: 150.0, pause_window_ms: 3_000, rest_ms: 1_200 }
    }
}

/// Pure pause/resume/stop logic (unit-tested without an event tap).
#[derive(Debug)]
pub(crate) struct Detector {
    cfg: WatchCfg,
    window: VecDeque<(Instant, f64)>,
    sum: f64,
    paused: bool,
    last_move: Option<Instant>,
    stopped: bool,
}

impl Detector {
    pub(crate) fn new(cfg: WatchCfg) -> Self {
        let pause_move_pt = if cfg.pause_move_pt.is_finite() && cfg.pause_move_pt > 0.0 { cfg.pause_move_pt } else { 150.0 };
        let cfg = WatchCfg { pause_move_pt, ..cfg };
        Self { cfg, window: VecDeque::new(), sum: 0.0, paused: false, last_move: None, stopped: false }
    }

    pub(crate) fn on_move(&mut self, now: Instant, dist: f64) -> Option<Handback> {
        if self.stopped || !dist.is_finite() || dist <= 0.0 {
            return None;
        }
        self.last_move = Some(now);
        if self.paused {
            return None; // already waiting for the mouse to rest
        }
        let window = Duration::from_millis(self.cfg.pause_window_ms);
        self.window.push_back((now, dist));
        self.sum += dist;
        while let Some(&(t, d)) = self.window.front() {
            if now.saturating_duration_since(t) > window {
                self.window.pop_front();
                self.sum = (self.sum - d).max(0.0);
            } else {
                break;
            }
        }
        if self.sum > self.cfg.pause_move_pt {
            self.paused = true;
            self.window.clear();
            self.sum = 0.0;
            return Some(Handback::Paused);
        }
        None
    }

    pub(crate) fn on_tick(&mut self, now: Instant) -> Option<Handback> {
        if self.stopped || !self.paused {
            return None;
        }
        let last = self.last_move?;
        if now.saturating_duration_since(last) >= Duration::from_millis(self.cfg.rest_ms) {
            self.paused = false;
            return Some(Handback::Resumed);
        }
        None
    }

    pub(crate) fn on_stop(&mut self, r: StopReason) -> Option<Handback> {
        if self.stopped {
            return None;
        }
        self.stopped = true;
        Some(Handback::Stop(r))
    }
}

/// Read the user-data tag of a CGEvent (0 for NULL).
///
/// # Safety
/// `ptr` must be NULL or a valid `CGEventRef` for the duration of the call (for example the
/// event passed to an event-tap callback).
pub unsafe fn tag_value_of_event_ptr(ptr: *const c_void) -> i64 {
    if ptr.is_null() {
        return 0;
    }
    unsafe { ffi::CGEventGetIntegerValueField(ptr as Ref, ffi::F_SOURCE_USER_DATA) }
}

/// True if Kite posted this event (its user-data field holds `KITE_EVENT_TAG`).
///
/// # Safety
/// Same as [`tag_value_of_event_ptr`].
pub unsafe fn is_kite_event(ev: *const c_void) -> bool {
    unsafe { tag_value_of_event_ptr(ev) == KITE_EVENT_TAG }
}

/// Whether this process may listen to keyboard events (Input Monitoring).
pub fn can_listen_events() -> bool {
    unsafe { ffi::CGPreflightListenEventAccess() }
}

struct Ctx {
    det: RefCell<Detector>,
    tx: Sender<Handback>,
    tap: Cell<Ref>,
}

impl Ctx {
    fn emit(&self, h: Option<Handback>) {
        let Some(h) = h else { return };
        if matches!(h, Handback::Stop(_)) {
            crate::post::cancel();
        }
        tracing::debug!("drive watcher: {h:?}");
        let _ = self.tx.send(h);
    }
}

const MASK: u64 = (1 << ffi::EV_MOUSE_MOVED)
    | (1 << ffi::EV_LEFT_DRAGGED)
    | (1 << ffi::EV_RIGHT_DRAGGED)
    | (1 << ffi::EV_OTHER_DRAGGED)
    | (1 << ffi::EV_LEFT_DOWN)
    | (1 << ffi::EV_RIGHT_DOWN)
    | (1 << ffi::EV_OTHER_DOWN)
    | (1 << ffi::EV_KEY_DOWN)
    | (1 << ffi::EV_SCROLL);

fn scroll_has_delta(ev: Ref) -> bool {
    unsafe {
        if ffi::CGEventGetIntegerValueField(ev, ffi::F_SCROLL_MOMENTUM_PHASE) != 0 {
            return false; // momentum from a flick that started earlier
        }
        [ffi::F_SCROLL_DELTA_1, ffi::F_SCROLL_DELTA_2, ffi::F_SCROLL_POINT_1, ffi::F_SCROLL_POINT_2]
            .iter()
            .any(|f| ffi::CGEventGetIntegerValueField(ev, *f) != 0)
            || [ffi::F_SCROLL_FIXED_1, ffi::F_SCROLL_FIXED_2].iter().any(|f| ffi::CGEventGetDoubleValueField(ev, *f) != 0.0)
    }
}

extern "C" fn tap_callback(_proxy: Ref, ty: u32, ev: Ref, info: *mut c_void) -> Ref {
    if info.is_null() {
        return ev;
    }
    // SAFETY: `info` is the `Ctx` owned by the watcher thread; it outlives the tap (the tap is
    // invalidated before the Ctx is freed) and callbacks only run on that thread.
    let ctx = unsafe { &*(info as *const Ctx) };
    if ty == ffi::EV_TAP_DISABLED_TIMEOUT || ty == ffi::EV_TAP_DISABLED_USER {
        let tap = ctx.tap.get();
        if !tap.is_null() {
            unsafe { ffi::CGEventTapEnable(tap, true) };
        }
        return ev;
    }
    if ev.is_null() || unsafe { is_kite_event(ev) } {
        return ev;
    }
    let Ok(mut det) = ctx.det.try_borrow_mut() else { return ev };
    let now = Instant::now();
    let out = match ty {
        ffi::EV_MOUSE_MOVED | ffi::EV_LEFT_DRAGGED | ffi::EV_RIGHT_DRAGGED | ffi::EV_OTHER_DRAGGED => {
            // Hardware deltas, so Kite's own cursor motion never counts as the user's.
            let (dx, dy) = unsafe {
                (
                    ffi::CGEventGetDoubleValueField(ev, ffi::F_DELTA_X),
                    ffi::CGEventGetDoubleValueField(ev, ffi::F_DELTA_Y),
                )
            };
            det.on_move(now, (dx * dx + dy * dy).sqrt())
        }
        ffi::EV_LEFT_DOWN | ffi::EV_RIGHT_DOWN | ffi::EV_OTHER_DOWN => det.on_stop(StopReason::UserClick),
        ffi::EV_KEY_DOWN => {
            let code = unsafe { ffi::CGEventGetIntegerValueField(ev, ffi::F_KEYCODE) };
            det.on_stop(if code == KC_ESCAPE as i64 { StopReason::Escape } else { StopReason::UserKey })
        }
        ffi::EV_SCROLL if scroll_has_delta(ev) => det.on_stop(StopReason::UserScroll),
        _ => None,
    };
    drop(det);
    ctx.emit(out);
    ev
}

/// An installed tap plus its run-loop source on the current thread.
struct Tap {
    port: Ref,
    src: Ref,
    rl: Ref,
}

impl Tap {
    /// # Safety
    /// `ctx` must stay valid until `destroy` returns. Call on the thread that runs the loop.
    unsafe fn create(ctx: *const Ctx) -> Option<Tap> {
        unsafe {
            let port = ffi::CGEventTapCreate(
                ffi::SESSION_EVENT_TAP,
                ffi::HEAD_INSERT,
                ffi::LISTEN_ONLY,
                MASK,
                tap_callback,
                ctx as *mut c_void,
            );
            if port.is_null() {
                return None;
            }
            let src = ffi::CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
            if src.is_null() {
                ffi::CFMachPortInvalidate(port);
                ffi::CFRelease(port);
                return None;
            }
            let rl = ffi::CFRunLoopGetCurrent(); // borrowed (Get rule)
            ffi::CFRunLoopAddSource(rl, src, ffi::kCFRunLoopCommonModes);
            ffi::CGEventTapEnable(port, true);
            (*ctx).tap.set(port);
            Some(Tap { port, src, rl })
        }
    }

    /// Disable, detach and release everything (no callbacks can run afterwards).
    unsafe fn destroy(self, ctx: *const Ctx) {
        unsafe {
            (*ctx).tap.set(std::ptr::null_mut());
            ffi::CGEventTapEnable(self.port, false);
            ffi::CFRunLoopRemoveSource(self.rl, self.src, ffi::kCFRunLoopCommonModes);
            ffi::CFMachPortInvalidate(self.port);
            ffi::CFRelease(self.src);
            ffi::CFRelease(self.port);
        }
    }

    fn valid(&self) -> bool {
        unsafe { ffi::CFMachPortIsValid(self.port) != 0 }
    }
}

fn run(cfg: WatchCfg, tx: Sender<Handback>, stop: Arc<AtomicBool>, ready: mpsc::SyncSender<Result<()>>) {
    let ctx = Box::into_raw(Box::new(Ctx { det: RefCell::new(Detector::new(cfg)), tx, tap: Cell::new(std::ptr::null_mut()) }));
    // SAFETY: ctx is valid until we free it at the end, after the tap is destroyed.
    let mut tap = unsafe { Tap::create(ctx) };
    if tap.is_none() {
        let _ = ready.send(Err(anyhow!(
            "could not create the handback event tap (Kite needs Accessibility / Input Monitoring permission)"
        )));
        drop(unsafe { Box::from_raw(ctx) });
        return;
    }
    let _ = ready.send(Ok(()));
    tracing::debug!("drive watcher: running");
    let mut last_check = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        let result = unsafe { ffi::CFRunLoopRunInMode(ffi::kCFRunLoopDefaultMode, 0.05, 0) };
        let now = Instant::now();
        {
            // SAFETY: only this thread touches ctx outside callbacks, and no callback is running.
            let c = unsafe { &*ctx };
            let out = c.det.try_borrow_mut().ok().and_then(|mut d| d.on_tick(now));
            c.emit(out);
        }
        // Watchdog: re-enable a tap macOS switched off; rebuild one that died.
        if result == ffi::RUN_FINISHED || now.duration_since(last_check) >= Duration::from_secs(1) {
            last_check = now;
            match tap.as_ref() {
                Some(t) if t.valid() => unsafe {
                    if !ffi::CGEventTapIsEnabled(t.port) {
                        ffi::CGEventTapEnable(t.port, true);
                    }
                },
                _ => {
                    if let Some(t) = tap.take() {
                        unsafe { t.destroy(ctx) };
                    }
                    tap = unsafe { Tap::create(ctx) };
                    if tap.is_none() {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        }
    }
    if let Some(t) = tap.take() {
        unsafe { t.destroy(ctx) };
    }
    // SAFETY: the tap is invalidated and removed, so nothing references ctx any more.
    drop(unsafe { Box::from_raw(ctx) });
    tracing::debug!("drive watcher: stopped");
}

/// Listen-only handback watcher. Dropping it (or calling `stop`) ends its thread and tap.
pub struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    /// Start watching. Fails if the tap can't be created (missing permission).
    /// A `Stop` also calls [`crate::cancel`], so an action in flight aborts at once.
    pub fn start(cfg: WatchCfg) -> Result<(Watcher, Receiver<Handback>)> {
        if !can_listen_events() && !unsafe { ffi::AXIsProcessTrusted() } {
            // The tap still sees the mouse, but macOS withholds key events (Esc!) without
            // Input Monitoring or Accessibility.
            tracing::warn!("drive watcher: no Input Monitoring / Accessibility; Esc and key stops won't be seen");
        }
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("kite-drive-watch".into())
            .spawn(move || run(cfg, tx, stop2, ready_tx))
            .map_err(|e| anyhow!("could not start the watcher thread: {e}"))?;
        let w = Watcher { stop, thread: Some(thread) };
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok((w, rx)),
            Ok(Err(e)) => Err(e), // `w` drops: joins the (already finished) thread
            Err(_) => Err(anyhow!("the handback watcher did not start in time")),
        }
    }

    /// Stop the tap, end the run loop and join the thread (returns within ~50 ms).
    pub fn stop(self) {
        drop(self);
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn pauses_after_big_move_and_resumes_after_rest() {
        let mut d = Detector::new(WatchCfg::default());
        let t0 = Instant::now();
        for i in 0..14 {
            assert_eq!(d.on_move(t0 + ms(i * 10), 10.0), None);
        }
        assert_eq!(d.on_move(t0 + ms(150), 11.0), Some(Handback::Paused));
        // more movement while paused: no duplicate
        assert_eq!(d.on_move(t0 + ms(400), 50.0), None);
        assert_eq!(d.on_tick(t0 + ms(400 + 1_199)), None);
        assert_eq!(d.on_tick(t0 + ms(400 + 1_200)), Some(Handback::Resumed));
        assert_eq!(d.on_tick(t0 + ms(5_000)), None);
    }

    #[test]
    fn slow_drift_outside_window_does_not_pause() {
        let mut d = Detector::new(WatchCfg::default());
        let t0 = Instant::now();
        // 20 pt per second for 20 s: never 150 pt within 3 s.
        for i in 0..20 {
            assert_eq!(d.on_move(t0 + Duration::from_secs(i), 20.0), None);
        }
    }

    #[test]
    fn stop_is_sent_once() {
        let mut d = Detector::new(WatchCfg::default());
        assert_eq!(d.on_stop(StopReason::Escape), Some(Handback::Stop(StopReason::Escape)));
        assert_eq!(d.on_stop(StopReason::UserKey), None);
        assert_eq!(d.on_move(Instant::now(), 1_000.0), None);
    }

    #[test]
    fn ignores_bad_distances() {
        let mut d = Detector::new(WatchCfg { pause_move_pt: f64::NAN, ..WatchCfg::default() });
        let t0 = Instant::now();
        assert_eq!(d.on_move(t0, f64::NAN), None);
        assert_eq!(d.on_move(t0, -5.0), None);
        assert_eq!(d.on_move(t0, 151.0), Some(Handback::Paused)); // NaN cfg fell back to 150
    }

    #[test]
    fn start_stop_cycles() {
        // Needs a window-server session; skip quietly where taps can't be created.
        for _ in 0..5 {
            let Ok((w, rx)) = Watcher::start(WatchCfg::default()) else { return };
            let t = Instant::now();
            w.stop();
            assert!(t.elapsed() < Duration::from_millis(500));
            // The sender is gone with the thread.
            assert!(matches!(rx.recv_timeout(Duration::from_millis(10)), Err(mpsc::RecvTimeoutError::Disconnected)));
        }
    }

    #[test]
    fn null_event_has_no_tag() {
        unsafe {
            assert_eq!(tag_value_of_event_ptr(std::ptr::null()), 0);
            assert!(!is_kite_event(std::ptr::null()));
        }
    }
}
