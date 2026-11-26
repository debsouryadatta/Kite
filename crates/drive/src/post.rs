//! `perform`: synthetic CGEvents posted at the HID tap, every one tagged with `KITE_EVENT_TAG`.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::action::{Action, Button, validate};
use crate::ffi::{self, CGPoint, Cf};
use crate::keys::{Combo, FLAG_NON_COALESCED, KC_RETURN, KC_TAB, parse_combo};
use crate::{KITE_EVENT_TAG, Opts};

/// Glide frame rate (steps per second).
pub(crate) const GLIDE_HZ: f64 = 90.0;
const MAX_GLIDE_MS: u64 = 5_000;
const SETTLE: Duration = Duration::from_millis(40);
const PRESS: Duration = Duration::from_millis(35);
const BETWEEN_CLICKS: Duration = Duration::from_millis(70);
const DRAG_GRAB: Duration = Duration::from_millis(80);
const DRAG_DROP: Duration = Duration::from_millis(60);
const KEY_GAP: Duration = Duration::from_millis(8);
const KEY_TAP: Duration = Duration::from_millis(30);
const SCROLL_GAP: Duration = Duration::from_millis(20);
/// macOS honours at most ~20 UTF-16 units per unicode keyboard event.
const MAX_UNITS_PER_EVENT: usize = 20;

/// Bumped by `cancel()`; a running `perform` aborts when it changes.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The user is moving the mouse (the handback watcher's `Paused`): pointer motion aborts with
/// [`Paused`], typing waits until it clears. See [`set_paused`].
static PAUSED: AtomicBool = AtomicBool::new(false);
/// Mouse buttons Kite currently holds down (bit per `Button`), from `MouseDown`/drags.
static HELD: AtomicU8 = AtomicU8::new(0);

/// Returned (inside `anyhow::Error`) when `cancel()` stopped an action part-way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped: the drive was cancelled")
    }
}
impl std::error::Error for Cancelled {}

/// Returned (inside `anyhow::Error`) when the user started moving the mouse while Kite was
/// moving the pointer: the action stopped (any held button was released) and the screen may have
/// changed, so the caller should look again before acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paused;

impl std::fmt::Display for Paused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("paused: the user moved the mouse, so nothing more was done")
    }
}
impl std::error::Error for Paused {}

/// True if this error came from a pause (see [`set_paused`]).
pub fn is_paused_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Paused>().is_some()
}

/// Hold actions while the user moves the mouse: a glide, drag or scroll in flight stops with
/// [`Paused`] (releasing any held button); typing waits between chunks until this is cleared.
/// The drive loop sets it from the handback watcher's `Paused` / `Resumed`.
pub fn set_paused(on: bool) {
    PAUSED.store(on, Ordering::SeqCst);
}

pub fn is_paused() -> bool {
    PAUSED.load(Ordering::SeqCst)
}

/// The current cancel generation. Read it when a drive starts and pass it to [`perform_in`]:
/// a [`cancel`] that lands at any point after that (even before the action begins) aborts it.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

/// Abort any `perform` in flight at its next step (held keys and buttons are released first).
/// Later `perform` calls run normally. The handback `Watcher` calls this on every `Stop`.
pub fn cancel() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// True if this error came from `cancel()`.
pub fn is_cancelled(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Cancelled>().is_some()
}

/// Whether this process may post synthetic input (Accessibility).
pub fn can_post_events() -> bool {
    unsafe { ffi::CGPreflightPostEventAccess() }
}

/// Current cursor position in global points (top-left origin).
pub fn cursor_position() -> Option<(f64, f64)> {
    ffi::cursor_location().map(|p| (p.x, p.y))
}

fn bit(b: Button) -> u8 {
    match b {
        Button::Left => 1,
        Button::Right => 2,
        Button::Middle => 4,
    }
}

fn held_button() -> Option<Button> {
    let h = HELD.load(Ordering::SeqCst);
    [Button::Left, Button::Right, Button::Middle].into_iter().find(|b| h & bit(*b) != 0)
}

fn down_type(b: Button) -> u32 {
    match b {
        Button::Left => ffi::EV_LEFT_DOWN,
        Button::Right => ffi::EV_RIGHT_DOWN,
        Button::Middle => ffi::EV_OTHER_DOWN,
    }
}
fn up_type(b: Button) -> u32 {
    match b {
        Button::Left => ffi::EV_LEFT_UP,
        Button::Right => ffi::EV_RIGHT_UP,
        Button::Middle => ffi::EV_OTHER_UP,
    }
}
fn dragged_type(b: Button) -> u32 {
    match b {
        Button::Left => ffi::EV_LEFT_DRAGGED,
        Button::Right => ffi::EV_RIGHT_DRAGGED,
        Button::Middle => ffi::EV_OTHER_DRAGGED,
    }
}
/// CGMouseButton (also the kCGMouseEventButtonNumber value).
fn cg_button(b: Button) -> u32 {
    match b {
        Button::Left => 0,
        Button::Right => 1,
        Button::Middle => 2,
    }
}

/// easeInOutCubic on [0, 1].
pub fn ease_in_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

/// Number of glide steps for a move of `dist` points over `ms`.
pub fn glide_steps(ms: u64, dist: f64) -> usize {
    if ms == 0 || !dist.is_finite() || dist < 0.5 {
        return 1;
    }
    ((ms.min(MAX_GLIDE_MS) as f64 * GLIDE_HZ / 1000.0).round() as usize).clamp(2, 1000)
}

/// Eased points from `from` (excluded) to `to` (included, exact).
pub fn glide_path(from: (f64, f64), to: (f64, f64), steps: usize) -> Vec<(f64, f64)> {
    let steps = steps.max(1);
    (1..=steps)
        .map(|i| {
            if i == steps {
                return to;
            }
            let e = ease_in_out_cubic(i as f64 / steps as f64);
            (from.0 + (to.0 - from.0) * e, from.1 + (to.1 - from.1) * e)
        })
        .collect()
}

/// Rounds a line count, keeping tiny non-zero requests as one line.
pub(crate) fn whole_lines(d: f64) -> i32 {
    if d == 0.0 || !d.is_finite() {
        return 0;
    }
    let r = d.round();
    if r == 0.0 { d.signum() as i32 } else { r.clamp(-10_000.0, 10_000.0) as i32 }
}

/// Map a point onto a display: inside one → unchanged; within 2 pt of one → clamped onto it;
/// otherwise an error (never click at a clamped screen edge by accident).
fn on_screen(x: f64, y: f64) -> Result<CGPoint> {
    let rects = ffi::display_bounds();
    if rects.is_empty() {
        return Ok(CGPoint { x, y });
    }
    let mut best: Option<(f64, CGPoint)> = None;
    for r in &rects {
        let (x0, y0) = (r.origin.x, r.origin.y);
        let (x1, y1) = (x0 + r.size.width, y0 + r.size.height);
        if x >= x0 && x < x1 && y >= y0 && y < y1 {
            return Ok(CGPoint { x, y });
        }
        let cx = x.clamp(x0, (x1 - 1.0).max(x0));
        let cy = y.clamp(y0, (y1 - 1.0).max(y0));
        let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, CGPoint { x: cx, y: cy }));
        }
    }
    match best {
        Some((d, p)) if d <= 2.0 => Ok(p),
        _ => {
            let list: Vec<String> = rects
                .iter()
                .map(|r| format!("{:.0},{:.0} {:.0}x{:.0}", r.origin.x, r.origin.y, r.size.width, r.size.height))
                .collect();
            bail!("{x:.0}, {y:.0} is not on any display (displays: {}). Nothing was done.", list.join("; "))
        }
    }
}

fn tag(ev: &Cf) {
    unsafe { ffi::CGEventSetIntegerValueField(ev.get(), ffi::F_SOURCE_USER_DATA, KITE_EVENT_TAG) };
}

struct Poster {
    src: Cf,
    generation: u64,
    pos: Cell<CGPoint>,
}

impl Poster {
    fn new() -> Result<Self> {
        Self::in_generation(GENERATION.load(Ordering::SeqCst))
    }

    /// A poster bound to cancel generation `generation`: fails at once with [`Cancelled`] if
    /// [`cancel`] ran since that generation was read.
    fn in_generation(generation: u64) -> Result<Self> {
        if GENERATION.load(Ordering::SeqCst) != generation {
            return Err(Cancelled.into());
        }
        // SAFETY: returns a +1 source or NULL; owned by Cf.
        let src = Cf::new(unsafe { ffi::CGEventSourceCreate(ffi::SOURCE_HID_SYSTEM_STATE) })
            .context("could not create a CGEventSource")?;
        unsafe {
            ffi::CGEventSourceSetUserData(src.get(), KITE_EVENT_TAG);
            // Never suppress the user's own hardware input after we post (default is 0.25 s).
            ffi::CGEventSourceSetLocalEventsSuppressionInterval(src.get(), 0.0);
        }
        let pos = ffi::cursor_location().unwrap_or_default();
        Ok(Self { src, generation, pos: Cell::new(pos) })
    }

    fn check(&self) -> Result<()> {
        if GENERATION.load(Ordering::SeqCst) != self.generation {
            return Err(Cancelled.into());
        }
        Ok(())
    }

    /// Pointer motion: stop with [`Paused`] while the user moves the mouse.
    fn check_motion(&self) -> Result<()> {
        self.check()?;
        if PAUSED.load(Ordering::SeqCst) {
            return Err(Paused.into());
        }
        Ok(())
    }

    /// Typing: wait (cancellable) while the user moves the mouse, then carry on.
    fn hold_while_paused(&self) -> Result<()> {
        while PAUSED.load(Ordering::SeqCst) {
            self.check()?;
            std::thread::sleep(Duration::from_millis(20));
        }
        self.check()
    }

    /// Sleep, waking early (with `Cancelled`) if the drive is cancelled.
    fn sleep(&self, d: Duration) -> Result<()> {
        self.sleep_until(Instant::now() + d)
    }

    fn sleep_until(&self, deadline: Instant) -> Result<()> {
        loop {
            self.check()?;
            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(20)));
        }
    }

    /// Tag and post at the HID tap. The event is released when `ev` drops.
    fn post(&self, ev: Cf) {
        tag(&ev);
        unsafe { ffi::CGEventPost(ffi::HID_EVENT_TAP, ev.get()) };
    }

    fn mouse_event(&self, ty: u32, p: CGPoint, b: Button, click_state: i64, delta: Option<(f64, f64)>) -> Result<Cf> {
        // SAFETY: valid source, plain-value arguments; +1 result owned by Cf.
        let ev = Cf::new(unsafe { ffi::CGEventCreateMouseEvent(self.src.get(), ty, p, cg_button(b)) })
            .context("could not create a mouse event")?;
        unsafe {
            ffi::CGEventSetFlags(ev.get(), 0);
            ffi::CGEventSetIntegerValueField(ev.get(), ffi::F_BUTTON_NUMBER, cg_button(b) as i64);
            ffi::CGEventSetIntegerValueField(ev.get(), ffi::F_CLICK_STATE, click_state);
            if let Some((dx, dy)) = delta {
                ffi::CGEventSetIntegerValueField(ev.get(), ffi::F_DELTA_X, dx.round() as i64);
                ffi::CGEventSetIntegerValueField(ev.get(), ffi::F_DELTA_Y, dy.round() as i64);
            }
        }
        Ok(ev)
    }

    fn post_mouse(&self, ty: u32, p: CGPoint, b: Button, click_state: i64) -> Result<()> {
        let ev = self.mouse_event(ty, p, b, click_state, None)?;
        self.post(ev);
        self.pos.set(p);
        Ok(())
    }

    fn key_event(&self, code: u16, down: bool, flags: u64, as_flags_changed: bool) -> Result<Cf> {
        // SAFETY: valid source; +1 result owned by Cf.
        let ev = Cf::new(unsafe { ffi::CGEventCreateKeyboardEvent(self.src.get(), code, down) })
            .context("could not create a keyboard event")?;
        unsafe {
            if as_flags_changed {
                ffi::CGEventSetType(ev.get(), ffi::EV_FLAGS_CHANGED);
            }
            ffi::CGEventSetFlags(ev.get(), flags);
        }
        Ok(ev)
    }

    /// Glide from the current cursor to `to`. Uses dragged events while Kite holds a button.
    fn glide(&self, to: CGPoint, ms: u64) -> Result<()> {
        let from = ffi::cursor_location().unwrap_or(self.pos.get());
        let held = held_button();
        let (ty, b, state) = match held {
            Some(b) => (dragged_type(b), b, 1),
            None => (ffi::EV_MOUSE_MOVED, Button::Left, 0),
        };
        let dist = ((to.x - from.x).powi(2) + (to.y - from.y).powi(2)).sqrt();
        let steps = glide_steps(ms, dist);
        let dt = Duration::from_secs_f64(ms.min(MAX_GLIDE_MS) as f64 / 1000.0 / steps as f64);
        let start = Instant::now();
        let mut prev = (from.x, from.y);
        for (i, pt) in glide_path(prev, (to.x, to.y), steps).into_iter().enumerate() {
            self.check_motion()?;
            let p = CGPoint { x: pt.0, y: pt.1 };
            let ev = self.mouse_event(ty, p, b, state, Some((pt.0 - prev.0, pt.1 - prev.1)))?;
            self.post(ev);
            self.pos.set(p);
            prev = pt;
            if i + 1 < steps {
                self.sleep_until(start + dt * (i as u32 + 1))?;
            }
        }
        Ok(())
    }

    /// Release a held button at the current position (always attempted, even after errors).
    fn release(&self, b: Button) {
        let p = ffi::cursor_location().unwrap_or(self.pos.get());
        if let Err(e) = self.post_mouse(up_type(b), p, b, 1) {
            tracing::warn!("drive: could not release the {} button: {e:#}", b.name());
        }
        HELD.fetch_and(!bit(b), Ordering::SeqCst);
    }

    fn click(&self, x: f64, y: f64, b: Button, count: u8, glide_ms: u64) -> Result<()> {
        let p = on_screen(x, y)?;
        self.glide(p, glide_ms)?;
        self.sleep(SETTLE)?;
        for i in 1..=count as i64 {
            self.check_motion()?;
            // Build both events first so a press is never left without its release.
            let down = self.mouse_event(down_type(b), p, b, i, None)?;
            let up = self.mouse_event(up_type(b), p, b, i, None)?;
            self.post(down);
            std::thread::sleep(PRESS);
            self.post(up);
            if i < count as i64 {
                std::thread::sleep(BETWEEN_CLICKS);
            }
        }
        self.pos.set(p);
        Ok(())
    }

    fn drag(&self, path: &[(f64, f64)], b: Button, glide_ms: u64) -> Result<()> {
        let pts: Vec<CGPoint> = path.iter().map(|&(x, y)| on_screen(x, y)).collect::<Result<_>>()?;
        let first = pts[0];
        self.glide(first, glide_ms)?;
        self.sleep(SETTLE)?;
        self.post_mouse(down_type(b), first, b, 1)?;
        HELD.fetch_or(bit(b), Ordering::SeqCst);
        let r = (|| -> Result<()> {
            self.sleep(DRAG_GRAB)?;
            let lens: Vec<f64> = pts.windows(2).map(|w| ((w[1].x - w[0].x).powi(2) + (w[1].y - w[0].y).powi(2)).sqrt()).collect();
            let total: f64 = lens.iter().sum();
            // Drags move a little slower than plain glides so drop targets notice.
            let total_ms = (glide_ms.saturating_mul(2)).clamp(200, 3_000) as f64;
            for (seg, len) in pts[1..].iter().zip(&lens) {
                let share = if total > 0.0 { len / total } else { 1.0 / lens.len() as f64 };
                self.glide(*seg, (total_ms * share).round() as u64)?;
            }
            self.sleep(DRAG_DROP)
        })();
        self.release(b);
        r
    }

    fn scroll(&self, x: f64, y: f64, dx: f64, dy: f64, glide_ms: u64) -> Result<()> {
        let p = on_screen(x, y)?;
        self.glide(p, glide_ms)?;
        self.sleep(SETTLE)?;
        let (mut rx, mut ry) = (whole_lines(dx), whole_lines(dy));
        let chunk = (rx.unsigned_abs().max(ry.unsigned_abs()).div_ceil(30)).max(1) as i32;
        while rx != 0 || ry != 0 {
            self.check_motion()?;
            let cx = rx.signum() * rx.abs().min(chunk);
            let cy = ry.signum() * ry.abs().min(chunk);
            let ev = self.scroll_event(p, cx, cy)?;
            self.post(ev);
            rx -= cx;
            ry -= cy;
            if rx != 0 || ry != 0 {
                self.sleep(SCROLL_GAP)?;
            }
        }
        Ok(())
    }

    /// A line-unit scroll event; `dx`/`dy` use our convention (+right / +down).
    fn scroll_event(&self, p: CGPoint, dx: i32, dy: i32) -> Result<Cf> {
        // CG: positive wheel1 scrolls up, positive wheel2 scrolls left.
        let count = if dx != 0 { 2 } else { 1 };
        // SAFETY: valid source; +1 result owned by Cf.
        let ev = Cf::new(unsafe { ffi::CGEventCreateScrollWheelEvent2(self.src.get(), ffi::SCROLL_UNIT_LINE, count, -dy, -dx, 0) })
            .context("could not create a scroll event")?;
        unsafe {
            ffi::CGEventSetLocation(ev.get(), p);
            ffi::CGEventSetFlags(ev.get(), 0);
        }
        Ok(ev)
    }

    /// Press a combo (modifiers as real flagsChanged events, then the key), optionally holding it.
    /// Every press is released, even if the hold is cancelled.
    fn combo(&self, c: &Combo, hold: Option<Duration>) -> Result<()> {
        let mut downs = Vec::new();
        let mut ups = Vec::new();
        let mut flags = 0u64;
        for m in &c.mods {
            flags |= m.flag();
            downs.push(self.key_event(m.keycode(), true, flags | FLAG_NON_COALESCED, true)?);
        }
        if let Some(k) = &c.key {
            let f = flags | k.extra_flags | FLAG_NON_COALESCED;
            downs.push(self.key_event(k.code, true, f, false)?);
            ups.push(self.key_event(k.code, false, f, false)?);
        }
        for m in c.mods.iter().rev() {
            flags &= !m.flag();
            ups.push(self.key_event(m.keycode(), false, flags | FLAG_NON_COALESCED, true)?);
        }
        for ev in downs {
            self.post(ev);
            std::thread::sleep(KEY_GAP);
        }
        let r = match hold {
            Some(d) => self.sleep(d),
            None => {
                std::thread::sleep(KEY_TAP);
                Ok(())
            }
        };
        for ev in ups {
            self.post(ev);
            std::thread::sleep(KEY_GAP);
        }
        r
    }

    fn tap_key(&self, code: u16) -> Result<()> {
        let down = self.key_event(code, true, FLAG_NON_COALESCED, false)?;
        let up = self.key_event(code, false, FLAG_NON_COALESCED, false)?;
        self.post(down);
        std::thread::sleep(Duration::from_millis(4));
        self.post(up);
        Ok(())
    }

    fn unicode_event(&self, units: &[u16], down: bool) -> Result<Cf> {
        let ev = self.key_event(0, down, 0, false)?;
        // SAFETY: `units` outlives the call; CG copies the string.
        unsafe { ffi::CGEventKeyboardSetUnicodeString(ev.get(), units.len() as _, units.as_ptr()) };
        Ok(ev)
    }

    fn unicode(&self, units: &[u16]) -> Result<()> {
        let down = self.unicode_event(units, true)?;
        let up = self.unicode_event(units, false)?;
        self.post(down);
        self.post(up);
        Ok(())
    }

    /// Type unicode text in small chunks at `cps` characters per second.
    fn type_text(&self, text: &str, cps: f64) -> Result<()> {
        let per_event = ((cps / 60.0).ceil() as usize).clamp(1, 10);
        let start = Instant::now();
        let mut sent_chars = 0usize;
        let mut units: Vec<u16> = Vec::with_capacity(MAX_UNITS_PER_EVENT);
        let mut chunk_chars = 0usize;

        let pace = |sent: usize| -> Result<()> { self.sleep_until(start + Duration::from_secs_f64(sent as f64 / cps)) };
        let flush = |units: &mut Vec<u16>, chunk_chars: &mut usize, sent: &mut usize| -> Result<()> {
            if units.is_empty() {
                return Ok(());
            }
            self.hold_while_paused()?;
            self.unicode(units)?;
            *sent += *chunk_chars;
            units.clear();
            *chunk_chars = 0;
            pace(*sent)
        };

        let mut it = text.chars().peekable();
        while let Some(ch) = it.next() {
            match ch {
                '\r' | '\n' | '\t' => {
                    flush(&mut units, &mut chunk_chars, &mut sent_chars)?;
                    if ch == '\r' && it.peek() == Some(&'\n') {
                        it.next();
                    }
                    self.hold_while_paused()?;
                    self.tap_key(if ch == '\t' { KC_TAB } else { KC_RETURN })?;
                    sent_chars += 1;
                    pace(sent_chars)?;
                }
                c if c.is_control() => {} // other control characters are never typed
                c => {
                    let mut buf = [0u16; 2];
                    let enc = c.encode_utf16(&mut buf);
                    if units.len() + enc.len() > MAX_UNITS_PER_EVENT {
                        flush(&mut units, &mut chunk_chars, &mut sent_chars)?;
                    }
                    units.extend_from_slice(enc);
                    chunk_chars += 1;
                    if chunk_chars >= per_event {
                        flush(&mut units, &mut chunk_chars, &mut sent_chars)?;
                    }
                }
            }
        }
        flush(&mut units, &mut chunk_chars, &mut sent_chars)
    }
}

/// Release every mouse button Kite still holds (e.g. after a `MouseDown` with no `MouseUp`
/// when a drive ends). Safe to call any time.
pub fn release_all() {
    if HELD.load(Ordering::SeqCst) == 0 {
        return;
    }
    let Ok(p) = Poster::new() else { return };
    for b in [Button::Left, Button::Right, Button::Middle] {
        if HELD.load(Ordering::SeqCst) & bit(b) != 0 {
            p.release(b);
        }
    }
}

fn sanitize(o: &Opts) -> (u64, f64) {
    let glide = o.glide_ms.min(MAX_GLIDE_MS);
    let cps = if o.type_cps.is_finite() && o.type_cps > 0.0 { o.type_cps.clamp(1.0, 1_000.0) } else { 60.0 };
    (glide, cps)
}

/// Perform one action. Blocking: call it from `spawn_blocking` or a plain thread.
///
/// Errors: invalid action, missing Accessibility permission, a point off every display, or
/// [`Cancelled`] (see [`cancel`]).
pub fn perform(a: &Action, o: &Opts) -> Result<()> {
    perform_in(a, o, GENERATION.load(Ordering::SeqCst))
}

/// [`perform`] bound to a cancel token from [`generation`]: if [`cancel`] ran since the token
/// was read, nothing is done and the result is [`Cancelled`].
pub fn perform_in(a: &Action, o: &Opts, generation: u64) -> Result<()> {
    validate(a)?;
    let (glide_ms, cps) = sanitize(o);
    tracing::debug!("drive: {}", a.describe());
    if GENERATION.load(Ordering::SeqCst) != generation {
        return Err(Cancelled.into());
    }
    if let Action::Wait { ms } = a {
        let deadline = Instant::now() + Duration::from_millis(*ms);
        while Instant::now() < deadline {
            if GENERATION.load(Ordering::SeqCst) != generation {
                return Err(Cancelled.into());
            }
            std::thread::sleep((deadline - Instant::now()).min(Duration::from_millis(20)));
        }
        return Ok(());
    }
    if !can_post_events() {
        bail!(
            "Kite needs Accessibility permission to control the mouse and keyboard \
             (System Settings > Privacy & Security > Accessibility). Nothing was done."
        );
    }
    let p = Poster::in_generation(generation)?;
    match a {
        Action::Click { x, y, button, count } => p.click(*x, *y, *button, *count, glide_ms),
        Action::Move { x, y } => {
            let pt = on_screen(*x, *y)?;
            p.glide(pt, glide_ms)
        }
        Action::Drag { path, button } => p.drag(path, *button, glide_ms),
        Action::Scroll { x, y, dx, dy } => p.scroll(*x, *y, *dx, *dy, glide_ms),
        Action::Type { text } => p.type_text(text, cps),
        Action::Key { combo } => p.combo(&parse_combo(combo)?, None),
        Action::HoldKey { combo, ms } => p.combo(&parse_combo(combo)?, Some(Duration::from_millis(*ms))),
        Action::MouseDown { x, y, button } => {
            let pt = on_screen(*x, *y)?;
            p.glide(pt, glide_ms)?;
            p.sleep(SETTLE)?;
            p.post_mouse(down_type(*button), pt, *button, 1)?;
            HELD.fetch_or(bit(*button), Ordering::SeqCst);
            Ok(())
        }
        Action::MouseUp { x, y, button } => {
            // Release even if the point is bad or the glide is cancelled.
            let r = on_screen(*x, *y).and_then(|pt| {
                p.glide(pt, glide_ms)?;
                p.sleep(SETTLE)?;
                Ok(pt)
            });
            let pt = match r {
                Ok(pt) => pt,
                Err(e) => {
                    p.release(*button);
                    return Err(e);
                }
            };
            let r = p.post_mouse(up_type(*button), pt, *button, 1);
            HELD.fetch_and(!bit(*button), Ordering::SeqCst);
            r
        }
        Action::Wait { .. } => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_shape() {
        assert_eq!(ease_in_out_cubic(0.0), 0.0);
        assert_eq!(ease_in_out_cubic(1.0), 1.0);
        assert!((ease_in_out_cubic(0.5) - 0.5).abs() < 1e-12);
        assert_eq!(ease_in_out_cubic(-1.0), 0.0);
        assert_eq!(ease_in_out_cubic(2.0), 1.0);
        // symmetric: e(t) + e(1-t) == 1
        for i in 0..=100 {
            let t = i as f64 / 100.0;
            assert!((ease_in_out_cubic(t) + ease_in_out_cubic(1.0 - t) - 1.0).abs() < 1e-12);
        }
        // slow at the ends, fast in the middle
        assert!(ease_in_out_cubic(0.1) < 0.1);
        assert!(ease_in_out_cubic(0.9) > 0.9);
    }

    #[test]
    fn glide_path_is_monotonic_and_exact() {
        let path = glide_path((0.0, 100.0), (300.0, -50.0), 20);
        assert_eq!(path.len(), 20);
        assert_eq!(*path.last().unwrap(), (300.0, -50.0));
        let mut prev = (0.0, 100.0);
        for p in &path {
            assert!(p.0 >= prev.0 && p.1 <= prev.1, "{p:?} after {prev:?}");
            prev = *p;
        }
        // middle steps are bigger than edge steps
        let first = path[0].0;
        let mid = path[10].0 - path[9].0;
        assert!(mid > first * 3.0);
        assert_eq!(glide_path((1.0, 1.0), (5.0, 5.0), 0), vec![(5.0, 5.0)]);
    }

    #[test]
    fn glide_step_counts() {
        assert_eq!(glide_steps(220, 500.0), 20); // ~90 Hz
        assert_eq!(glide_steps(0, 500.0), 1);
        assert_eq!(glide_steps(220, 0.1), 1);
        assert_eq!(glide_steps(10, 500.0), 2);
        assert_eq!(glide_steps(u64::MAX, 500.0), 450);
        assert_eq!(glide_steps(220, f64::NAN), 1);
    }

    #[test]
    fn line_rounding() {
        assert_eq!(whole_lines(0.0), 0);
        assert_eq!(whole_lines(0.2), 1);
        assert_eq!(whole_lines(-0.2), -1);
        assert_eq!(whole_lines(2.5), 3);
        assert_eq!(whole_lines(-3.0), -3);
        assert_eq!(whole_lines(f64::NAN), 0);
    }

    #[test]
    fn opts_sanitized() {
        assert_eq!(sanitize(&Opts { glide_ms: 99_999, type_cps: f64::NAN }), (MAX_GLIDE_MS, 60.0));
        assert_eq!(sanitize(&Opts { glide_ms: 220, type_cps: -1.0 }), (220, 60.0));
        assert_eq!(sanitize(&Opts { glide_ms: 220, type_cps: 1e9 }), (220, 1000.0));
    }

    #[test]
    fn cancel_is_detectable() {
        let e: anyhow::Error = Cancelled.into();
        assert!(is_cancelled(&e));
        assert!(!is_cancelled(&anyhow::anyhow!("x")));
    }

    fn field(ev: &Cf, f: u32) -> i64 {
        unsafe { ffi::CGEventGetIntegerValueField(ev.get(), f) }
    }

    // These build real CGEvents (never posted) to check types, fields, flags and the tag.
    #[test]
    fn built_mouse_events() {
        let p = Poster::new().unwrap();
        let at = CGPoint { x: 12.0, y: 34.0 };
        let ev = p.mouse_event(down_type(Button::Middle), at, Button::Middle, 2, None).unwrap();
        tag(&ev);
        unsafe {
            assert_eq!(ffi::CGEventGetType(ev.get()), ffi::EV_OTHER_DOWN);
            assert_eq!(ffi::CGEventGetLocation(ev.get()), at);
            assert_eq!(ffi::CGEventGetFlags(ev.get()) & !FLAG_NON_COALESCED, 0);
            assert!(crate::is_kite_event(ev.get()));
        }
        assert_eq!(field(&ev, ffi::F_CLICK_STATE), 2);
        assert_eq!(field(&ev, ffi::F_BUTTON_NUMBER), 2);
        // Events from the tagged source carry the tag even before `tag()`.
        let mv = p.mouse_event(ffi::EV_MOUSE_MOVED, at, Button::Left, 0, Some((3.4, -2.0))).unwrap();
        assert_eq!(field(&mv, ffi::F_SOURCE_USER_DATA), KITE_EVENT_TAG);
        assert_eq!((field(&mv, ffi::F_DELTA_X), field(&mv, ffi::F_DELTA_Y)), (3, -2));
        let up = p.mouse_event(up_type(Button::Right), at, Button::Right, 1, None).unwrap();
        unsafe { assert_eq!(ffi::CGEventGetType(up.get()), ffi::EV_RIGHT_UP) };
        assert_eq!(field(&up, ffi::F_BUTTON_NUMBER), 1);
    }

    #[test]
    fn built_key_events() {
        let p = Poster::new().unwrap();
        let c = parse_combo("cmd+shift+4").unwrap();
        let m = p.key_event(c.mods[0].keycode(), true, c.mods[0].flag(), true).unwrap();
        unsafe {
            assert_eq!(ffi::CGEventGetType(m.get()), ffi::EV_FLAGS_CHANGED);
            assert_eq!(ffi::CGEventGetFlags(m.get()), crate::keys::FLAG_COMMAND);
        }
        assert_eq!(field(&m, ffi::F_KEYCODE), 55);
        let k = c.key.unwrap();
        let ev = p.key_event(k.code, true, c.mod_flags() | k.extra_flags, false).unwrap();
        unsafe {
            assert_eq!(ffi::CGEventGetType(ev.get()), ffi::EV_KEY_DOWN);
            assert_eq!(ffi::CGEventGetFlags(ev.get()), crate::keys::FLAG_COMMAND | crate::keys::FLAG_SHIFT);
        }
        assert_eq!(field(&ev, ffi::F_KEYCODE), 21);

        let text: Vec<u16> = "Hi ✓😀".encode_utf16().collect();
        let u = p.unicode_event(&text, true).unwrap();
        let mut buf = [0u16; 32];
        let mut n: std::ffi::c_ulong = 0;
        unsafe {
            ffi::CGEventKeyboardGetUnicodeString(u.get(), buf.len() as _, &mut n, buf.as_mut_ptr());
            assert_eq!(ffi::CGEventGetFlags(u.get()) & !FLAG_NON_COALESCED, 0);
        }
        assert_eq!(String::from_utf16(&buf[..n as usize]).unwrap(), "Hi ✓😀");
    }

    #[test]
    fn built_scroll_event() {
        let p = Poster::new().unwrap();
        let ev = p.scroll_event(CGPoint { x: 5.0, y: 6.0 }, 2, 3).unwrap();
        unsafe { assert_eq!(ffi::CGEventGetType(ev.get()), ffi::EV_SCROLL) };
        // +dy (down) is a negative wheel1; +dx (right) a negative wheel2.
        assert_eq!(field(&ev, ffi::F_SCROLL_DELTA_1), -3);
        assert_eq!(field(&ev, ffi::F_SCROLL_DELTA_2), -2);
    }

    #[test]
    fn off_screen_points_are_rejected() {
        assert!(on_screen(-90_000.0, -90_000.0).is_err());
        if let Some(r) = ffi::display_bounds().first() {
            let inside = on_screen(r.origin.x + 1.0, r.origin.y + 1.0).unwrap();
            assert_eq!((inside.x, inside.y), (r.origin.x + 1.0, r.origin.y + 1.0));
            // 1 pt past the edge clamps onto the display
            let edge = on_screen(r.origin.x - 1.0, r.origin.y + 10.0).unwrap();
            assert_eq!(edge.x, r.origin.x);
        }
    }

    #[test]
    fn a_cancel_before_the_action_starts_still_aborts_it() {
        // A token read before a cancel: nothing runs, whatever the action.
        let stale = generation().wrapping_sub(1);
        let r = perform_in(&Action::Wait { ms: 10 }, &Opts::default(), stale);
        assert!(r.as_ref().is_err_and(is_cancelled), "{r:?}");
        let r = perform_in(&Action::Click { x: 1.0, y: 1.0, button: Button::Left, count: 1 }, &Opts::default(), stale);
        assert!(r.is_err());
        assert!(Poster::in_generation(stale).is_err());
        // Invalid actions are still rejected first.
        assert!(perform_in(&Action::Wait { ms: 999_999 }, &Opts::default(), generation()).is_err());
    }

    #[test]
    fn pause_stops_pointer_motion() {
        let e: anyhow::Error = Paused.into();
        assert!(is_paused_error(&e) && !is_cancelled(&e));
        let p = Poster::new().unwrap();
        set_paused(true);
        let motion = p.check_motion();
        set_paused(false);
        assert!(motion.is_err_and(|e| is_paused_error(&e)));
        assert!(p.check_motion().is_ok() || generation() != p.generation);
    }

    #[test]
    fn wait_is_cancellable() {
        let t = std::thread::spawn(|| perform(&Action::Wait { ms: 5_000 }, &Opts::default()));
        std::thread::sleep(Duration::from_millis(50));
        cancel();
        let started = Instant::now();
        let r = t.join().unwrap();
        assert!(r.as_ref().is_err_and(is_cancelled), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
