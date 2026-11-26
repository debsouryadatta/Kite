//! `Action`, the forgiving JSON parser and validation.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value};

use crate::keys::parse_combo;

/// Largest coordinate magnitude accepted (global points). Real displays are far smaller; this
/// only rejects garbage before the display check in `perform`.
pub(crate) const MAX_COORD: f64 = 100_000.0;
pub(crate) const MAX_SCROLL_LINES: f64 = 200.0;
pub(crate) const MAX_TEXT_CHARS: usize = 10_000;
pub(crate) const MAX_DRAG_POINTS: usize = 500;
pub(crate) const MAX_HOLD_MS: u64 = 10_000;
pub(crate) const MAX_WAIT_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    pub fn name(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
            Button::Middle => "middle",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// `count` is 1..=3 (single, double, triple).
    Click { x: f64, y: f64, button: Button, count: u8 },
    Move { x: f64, y: f64 },
    /// At least 2 points. Presses at the first, glides through the rest, releases at the last.
    Drag { path: Vec<(f64, f64)>, button: Button },
    /// Moves to (x, y), then scrolls in lines; `+dy` = down, `+dx` = right.
    Scroll { x: f64, y: f64, dx: f64, dy: f64 },
    /// Unicode text, any keyboard layout. `\n` presses Return, `\t` presses Tab.
    Type { text: String },
    Key { combo: String },
    HoldKey { combo: String, ms: u64 },
    MouseDown { x: f64, y: f64, button: Button },
    MouseUp { x: f64, y: f64, button: Button },
    Wait { ms: u64 },
}

impl Action {
    /// Short, log-safe summary: typed text is never included, only its length.
    pub fn describe(&self) -> String {
        match self {
            Action::Click { x, y, button, count } => {
                let what = match count {
                    2 => "double-clicked",
                    3 => "triple-clicked",
                    _ => "clicked",
                };
                format!("{what} {} at {:.0}, {:.0}", button.name(), x, y)
            }
            Action::Move { x, y } => format!("moved to {x:.0}, {y:.0}"),
            Action::Drag { path, button } => {
                let (a, b) = (path.first().copied().unwrap_or_default(), path.last().copied().unwrap_or_default());
                format!("dragged {} from {:.0}, {:.0} to {:.0}, {:.0}", button.name(), a.0, a.1, b.0, b.1)
            }
            Action::Scroll { x, y, dx, dy } => format!("scrolled dx {dx} dy {dy} at {x:.0}, {y:.0}"),
            Action::Type { text } => format!("typed {} characters", text.chars().count()),
            Action::Key { combo } => format!("pressed {}", parse_combo(combo).map(|c| c.describe()).unwrap_or_else(|_| combo.clone())),
            Action::HoldKey { combo, ms } => format!("held {combo} for {ms} ms"),
            Action::MouseDown { x, y, button } => format!("pressed {} at {x:.0}, {y:.0}", button.name()),
            Action::MouseUp { x, y, button } => format!("released {} at {x:.0}, {y:.0}", button.name()),
            Action::Wait { ms } => format!("waited {ms} ms"),
        }
    }
}

/// One piece of a `type` action, so the caller can re-check the focused field before each
/// stretch of text: a Tab moves focus (maybe into a password field) and a Return submits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypePiece {
    Text(String),
    Tab,
    Return,
}

/// Split typed text at `\t`, `\n` and `\r` (`\r\n` is one Return) and into stretches of at
/// most `max_chars` characters. Other control characters are dropped, as `perform` drops them.
pub fn split_typing(text: &str, max_chars: usize) -> Vec<TypePiece> {
    let max_chars = max_chars.max(1);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0usize;
    let mut it = text.chars().peekable();
    while let Some(ch) = it.next() {
        match ch {
            '\t' | '\n' | '\r' => {
                if !cur.is_empty() {
                    out.push(TypePiece::Text(std::mem::take(&mut cur)));
                    n = 0;
                }
                if ch == '\r' && it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push(if ch == '\t' { TypePiece::Tab } else { TypePiece::Return });
            }
            c if c.is_control() => {}
            c => {
                cur.push(c);
                n += 1;
                if n >= max_chars {
                    out.push(TypePiece::Text(std::mem::take(&mut cur)));
                    n = 0;
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(TypePiece::Text(cur));
    }
    out
}

fn check_coord(name: &str, v: f64) -> Result<()> {
    if !v.is_finite() {
        bail!("{name} must be a finite number");
    }
    if v.abs() > MAX_COORD {
        bail!("{name} = {v} is out of range");
    }
    Ok(())
}

fn check_point(x: f64, y: f64) -> Result<()> {
    check_coord("x", x)?;
    check_coord("y", y)
}

/// Range checks shared by `parse_action` and `perform` (an `Action` can be built by hand).
pub fn validate(a: &Action) -> Result<()> {
    match a {
        Action::Click { x, y, count, .. } => {
            check_point(*x, *y)?;
            if !(1..=3).contains(count) {
                bail!("click count must be 1, 2 or 3 (got {count})");
            }
        }
        Action::Move { x, y } | Action::MouseDown { x, y, .. } | Action::MouseUp { x, y, .. } => check_point(*x, *y)?,
        Action::Drag { path, .. } => {
            if path.len() < 2 {
                bail!("drag needs at least 2 points");
            }
            if path.len() > MAX_DRAG_POINTS {
                bail!("drag path has too many points ({} > {MAX_DRAG_POINTS})", path.len());
            }
            for (x, y) in path {
                check_point(*x, *y)?;
            }
        }
        Action::Scroll { x, y, dx, dy } => {
            check_point(*x, *y)?;
            for (n, v) in [("dx", dx), ("dy", dy)] {
                if !v.is_finite() {
                    bail!("scroll {n} must be a finite number");
                }
                if v.abs() > MAX_SCROLL_LINES {
                    bail!("scroll {n} = {v} lines is too far (max {MAX_SCROLL_LINES})");
                }
            }
            if *dx == 0.0 && *dy == 0.0 {
                bail!("scroll needs a non-zero dx or dy");
            }
        }
        Action::Type { text } => {
            if text.is_empty() {
                bail!("type needs some text");
            }
            let n = text.chars().count();
            if n > MAX_TEXT_CHARS {
                bail!("text is too long ({n} > {MAX_TEXT_CHARS} characters)");
            }
        }
        Action::Key { combo } => {
            parse_combo(combo)?;
        }
        Action::HoldKey { combo, ms } => {
            parse_combo(combo)?;
            if *ms == 0 || *ms > MAX_HOLD_MS {
                bail!("hold time must be 1..={MAX_HOLD_MS} ms (got {ms})");
            }
        }
        Action::Wait { ms } => {
            if *ms > MAX_WAIT_MS {
                bail!("wait must be at most {MAX_WAIT_MS} ms (got {ms})");
            }
        }
    }
    Ok(())
}

// ---- forgiving JSON parsing -----------------------------------------------------------------

fn norm_name(s: &str) -> String {
    s.trim().chars().filter(|c| !matches!(c, '_' | '-' | ' ')).flat_map(char::to_lowercase).collect()
}

fn field<'a>(o: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| o.get(*k).filter(|v| !v.is_null()))
}

/// A number, or a string holding one ("120", " 12.5px ", "3pt"). Rejects NaN/inf.
fn num(v: &Value) -> Option<f64> {
    let n = match v {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => {
            let s = s.trim();
            let s = s.strip_suffix("px").or_else(|| s.strip_suffix("pt")).unwrap_or(s).trim();
            s.parse::<f64>().ok()?
        }
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn num_field(o: &Map<String, Value>, keys: &[&str], what: &str) -> Result<Option<f64>> {
    match field(o, keys) {
        None => Ok(None),
        Some(v) => num(v).map(Some).ok_or_else(|| anyhow!("{what} must be a finite number (got {v})")),
    }
}

/// Non-negative integer milliseconds from a number of ms or seconds.
fn to_ms(v: f64, scale: f64, what: &str) -> Result<u64> {
    let ms = v * scale;
    if !ms.is_finite() || ms < 0.0 {
        bail!("{what} must be a non-negative number");
    }
    if ms > 1e9 {
        bail!("{what} is too long");
    }
    Ok(ms.round() as u64)
}

fn ms_field(o: &Map<String, Value>, what: &str) -> Result<Option<u64>> {
    if let Some(v) = num_field(o, &["ms", "duration_ms", "milliseconds", "millis", "time_ms"], what)? {
        return Ok(Some(to_ms(v, 1.0, what)?));
    }
    if let Some(v) = num_field(o, &["seconds", "secs", "sec", "s", "duration", "time"], what)? {
        return Ok(Some(to_ms(v, 1000.0, what)?));
    }
    Ok(None)
}

/// A point from `[x, y]`, `{"x":..,"y":..}` or `"x,y"`.
fn point_value(v: &Value) -> Option<(f64, f64)> {
    match v {
        Value::Array(a) if a.len() == 2 => Some((num(&a[0])?, num(&a[1])?)),
        Value::Object(o) => Some((num(o.get("x")?)?, num(o.get("y")?)?)),
        Value::String(s) => {
            let (a, b) = s.trim().trim_start_matches('(').trim_end_matches(')').split_once(',')?;
            Some((num(&Value::String(a.into()))?, num(&Value::String(b.into()))?))
        }
        _ => None,
    }
}

/// x/y from the object, or from `coordinate` / `position` / `point` / `at` / `pos`.
fn point(o: &Map<String, Value>) -> Result<Option<(f64, f64)>> {
    let x = field(o, &["x"]);
    let y = field(o, &["y"]);
    match (x, y) {
        (Some(xv), Some(yv)) => {
            let x = num(xv).ok_or_else(|| anyhow!("x must be a finite number (got {xv})"))?;
            let y = num(yv).ok_or_else(|| anyhow!("y must be a finite number (got {yv})"))?;
            return Ok(Some((x, y)));
        }
        (Some(_), None) => bail!("y is missing"),
        (None, Some(_)) => bail!("x is missing"),
        (None, None) => {}
    }
    if let Some(v) = field(o, &["coordinate", "coordinates", "coords", "position", "point", "at", "pos", "location"]) {
        return point_value(v).map(Some).ok_or_else(|| anyhow!("bad point {v}: use [x, y] or {{\"x\":..,\"y\":..}}"));
    }
    Ok(None)
}

fn require_point(o: &Map<String, Value>, what: &str) -> Result<(f64, f64)> {
    point(o)?.ok_or_else(|| anyhow!("{what} needs x and y"))
}

/// Point if given, else the current cursor position (for click / scroll / mouse down/up).
fn point_or_cursor(o: &Map<String, Value>, what: &str) -> Result<(f64, f64)> {
    if let Some(p) = point(o)? {
        return Ok(p);
    }
    crate::ffi::cursor_location().map(|p| (p.x, p.y)).ok_or_else(|| anyhow!("{what} needs x and y"))
}

fn button(o: &Map<String, Value>, default: Button) -> Result<Button> {
    let Some(v) = field(o, &["button", "mouse_button", "which"]) else { return Ok(default) };
    let Some(s) = v.as_str() else { bail!("button must be \"left\", \"right\" or \"middle\" (got {v})") };
    Ok(match norm_name(s).as_str() {
        "left" | "l" | "primary" | "main" => Button::Left,
        "right" | "r" | "secondary" | "context" => Button::Right,
        "middle" | "m" | "center" | "centre" | "wheel" | "auxiliary" => Button::Middle,
        _ => bail!("unknown button {s:?}: use left, right or middle"),
    })
}

fn count(o: &Map<String, Value>, default: u8) -> Result<u8> {
    let Some(v) = num_field(o, &["count", "clicks", "click_count", "num_clicks", "n", "times"], "count")? else {
        return Ok(default);
    };
    if v.fract() != 0.0 || !(1.0..=3.0).contains(&v) {
        bail!("click count must be 1, 2 or 3 (got {v})");
    }
    Ok(v as u8)
}

fn text_field(o: &Map<String, Value>, keys: &[&str], what: &str) -> Result<String> {
    match field(o, keys) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        Some(v) => bail!("{what} must be a string (got {v})"),
        None => bail!("{what} is missing"),
    }
}

fn combo_field(o: &Map<String, Value>) -> Result<String> {
    let keys = ["combo", "keys", "key", "shortcut", "hotkey", "text", "value"];
    let combo = match field(o, &keys) {
        Some(Value::Array(a)) => {
            let parts: Vec<String> = a
                .iter()
                .map(|v| match v {
                    Value::String(s) => Ok(s.trim().to_string()),
                    Value::Number(n) => Ok(n.to_string()),
                    _ => Err(anyhow!("keys must be strings (got {v})")),
                })
                .collect::<Result<_>>()?;
            if parts.is_empty() {
                bail!("keys is empty");
            }
            // ["cmd", "+"] must keep the plus key: join and let the parser handle "cmd++".
            parts.join("+")
        }
        _ => text_field(o, &keys, "combo")?,
    };
    parse_combo(&combo)?;
    Ok(combo)
}

fn path_field(o: &Map<String, Value>) -> Result<Vec<(f64, f64)>> {
    if let Some(v) = field(o, &["path", "points"]) {
        let Value::Array(a) = v else { bail!("drag path must be an array of points") };
        return a
            .iter()
            .map(|p| point_value(p).ok_or_else(|| anyhow!("bad drag point {p}: use [x, y] or {{\"x\":..,\"y\":..}}")))
            .collect();
    }
    let start = field(o, &["from", "start", "start_coordinate", "start_point"]);
    let end = field(o, &["to", "end", "end_coordinate", "end_point", "coordinate"]);
    if let (Some(a), Some(b)) = (start, end) {
        let pa = point_value(a).ok_or_else(|| anyhow!("bad drag start {a}"))?;
        let pb = point_value(b).ok_or_else(|| anyhow!("bad drag end {b}"))?;
        return Ok(vec![pa, pb]);
    }
    for names in [["x1", "y1", "x2", "y2"], ["start_x", "start_y", "end_x", "end_y"]] {
        let mut v = [0.0; 4];
        let mut found = 0;
        for (slot, name) in v.iter_mut().zip(names) {
            if let Some(n) = num_field(o, &[name], name)? {
                *slot = n;
                found += 1;
            }
        }
        if found == 4 {
            return Ok(vec![(v[0], v[1]), (v[2], v[3])]);
        }
    }
    bail!("drag needs a path: [[x, y], ...] (at least 2 points), or from/to")
}

fn scroll_deltas(o: &Map<String, Value>) -> Result<(f64, f64)> {
    let dx = num_field(o, &["dx", "scroll_x", "delta_x", "lines_x", "x_lines"], "dx")?;
    let dy = num_field(o, &["dy", "scroll_y", "delta_y", "lines_y", "y_lines", "lines"], "dy")?;
    if dx.is_some() || dy.is_some() {
        return Ok((dx.unwrap_or(0.0), dy.unwrap_or(0.0)));
    }
    if let Some(dir) = field(o, &["direction", "scroll_direction", "dir"]) {
        let dir = dir.as_str().map(norm_name).unwrap_or_default();
        let amount = num_field(o, &["amount", "scroll_amount", "clicks", "steps", "count"], "amount")?.unwrap_or(3.0);
        return Ok(match dir.as_str() {
            "down" => (0.0, amount),
            "up" => (0.0, -amount),
            "right" => (amount, 0.0),
            "left" => (-amount, 0.0),
            _ => bail!("scroll direction must be up, down, left or right"),
        });
    }
    bail!("scroll needs dx and/or dy (lines; +dy = down)")
}

/// Parse a model-produced action. Accepts `{"t"|"type"|"action"|"kind": "click", ...}` and many
/// common aliases (OpenAI / Anthropic computer-use field names included). Never panics.
pub fn parse_action(v: &Value) -> Result<Action> {
    let Value::Object(o) = v else { bail!("an action must be a JSON object") };
    // OpenAI-style wrapper: {"type":"computer_call","action":{...}}.
    if let Some(inner @ Value::Object(_)) = o.get("action") {
        return parse_action(inner);
    }
    let kind_v = field(o, &["t", "action", "type", "kind", "op"]).context("action type is missing (use \"t\")")?;
    let kind_s = kind_v.as_str().ok_or_else(|| anyhow!("action type must be a string (got {kind_v})"))?;
    let kind = norm_name(kind_s);
    let a = match kind.as_str() {
        "click" | "leftclick" | "singleclick" | "mouseclick" | "tap" => {
            let (x, y) = point_or_cursor(o, "click")?;
            Action::Click { x, y, button: button(o, Button::Left)?, count: count(o, 1)? }
        }
        "doubleclick" | "dblclick" | "dclick" | "leftdoubleclick" => {
            let (x, y) = point_or_cursor(o, "double click")?;
            Action::Click { x, y, button: button(o, Button::Left)?, count: 2 }
        }
        "tripleclick" | "lefttripleclick" => {
            let (x, y) = point_or_cursor(o, "triple click")?;
            Action::Click { x, y, button: button(o, Button::Left)?, count: 3 }
        }
        "rightclick" | "contextclick" | "secondaryclick" => {
            let (x, y) = point_or_cursor(o, "right click")?;
            Action::Click { x, y, button: Button::Right, count: count(o, 1)? }
        }
        "middleclick" | "centerclick" => {
            let (x, y) = point_or_cursor(o, "middle click")?;
            Action::Click { x, y, button: Button::Middle, count: count(o, 1)? }
        }
        "move" | "mousemove" | "moveto" | "movemouse" | "hover" | "mousemoveto" => {
            let (x, y) = require_point(o, "move")?;
            Action::Move { x, y }
        }
        "drag" | "leftclickdrag" | "mousedrag" | "dragto" | "draganddrop" | "dragdrop" => {
            Action::Drag { path: path_field(o)?, button: button(o, Button::Left)? }
        }
        "scroll" | "scrollwheel" | "wheel" => {
            let (x, y) = point_or_cursor(o, "scroll")?;
            let (dx, dy) = scroll_deltas(o)?;
            Action::Scroll { x, y, dx, dy }
        }
        "type" | "typetext" | "text" | "write" | "input" | "typestring" | "inserttext" => {
            Action::Type { text: text_field(o, &["text", "value", "string", "content", "chars"], "text")? }
        }
        "key" | "keypress" | "press" | "presskey" | "hotkey" | "combo" | "shortcut" | "keys" | "keycombo" => {
            Action::Key { combo: combo_field(o)? }
        }
        "holdkey" | "hold" | "keyhold" | "presshold" => {
            let combo = combo_field(o)?;
            Action::HoldKey { combo, ms: ms_field(o, "hold time")?.unwrap_or(500) }
        }
        "mousedown" | "leftmousedown" | "buttondown" | "pressmouse" => {
            let (x, y) = point_or_cursor(o, "mouse down")?;
            Action::MouseDown { x, y, button: button(o, Button::Left)? }
        }
        "mouseup" | "leftmouseup" | "buttonup" | "releasemouse" => {
            let (x, y) = point_or_cursor(o, "mouse up")?;
            Action::MouseUp { x, y, button: button(o, Button::Left)? }
        }
        "wait" | "sleep" | "pause" | "delay" => Action::Wait { ms: ms_field(o, "wait time")?.unwrap_or(1000) },
        _ => bail!("unknown action {kind_s:?}"),
    };
    validate(&a)?;
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: Value) -> Action {
        parse_action(&v).unwrap_or_else(|e| panic!("{v}: {e}"))
    }
    fn bad(v: Value) -> String {
        match parse_action(&v) {
            Ok(a) => panic!("{v} parsed as {a:?}"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn click_shapes() {
        let want = Action::Click { x: 10.0, y: 20.0, button: Button::Left, count: 1 };
        assert_eq!(p(json!({"t":"click","x":10,"y":20})), want);
        assert_eq!(p(json!({"type":"click","x":"10","y":" 20px "})), want);
        assert_eq!(p(json!({"action":"left_click","coordinate":[10,20]})), want);
        assert_eq!(p(json!({"type":"computer_call","action":{"type":"click","x":10,"y":20,"button":"left"}})), want);
        assert_eq!(p(json!({"t":"Click","position":{"x":10,"y":20},"count":"1"})), want);
        assert_eq!(p(json!({"t":"click","at":"10, 20"})), want);
        assert_eq!(
            p(json!({"t":"double_click","x":1,"y":2})),
            Action::Click { x: 1.0, y: 2.0, button: Button::Left, count: 2 }
        );
        assert_eq!(
            p(json!({"t":"click","x":1,"y":2,"count":3,"button":"right"})),
            Action::Click { x: 1.0, y: 2.0, button: Button::Right, count: 3 }
        );
        assert_eq!(
            p(json!({"t":"middle-click","x":1,"y":2})),
            Action::Click { x: 1.0, y: 2.0, button: Button::Middle, count: 1 }
        );
        assert_eq!(
            p(json!({"t":"right click","x":1.5,"y":2.25})),
            Action::Click { x: 1.5, y: 2.25, button: Button::Right, count: 1 }
        );
        assert_eq!(
            p(json!({"t":"click","x":1,"y":2,"button":"wheel"})),
            Action::Click { x: 1.0, y: 2.0, button: Button::Middle, count: 1 }
        );
    }

    #[test]
    fn rejects_bad_numbers() {
        assert!(bad(json!({"t":"click","x":"NaN","y":1})).contains("finite"));
        assert!(bad(json!({"t":"click","x":"inf","y":1})).contains("finite"));
        assert!(bad(json!({"t":"click","x":"abc","y":1})).contains("finite"));
        assert!(bad(json!({"t":"click","x":1e9,"y":1})).contains("out of range"));
        assert!(bad(json!({"t":"click","x":1})).contains("y is missing"));
        assert!(bad(json!({"t":"click","x":1,"y":2,"count":4})).contains("count"));
        assert!(bad(json!({"t":"click","x":1,"y":2,"count":1.5})).contains("count"));
        assert!(bad(json!({"t":"click","x":1,"y":2,"button":"back"})).contains("button"));
        assert!(bad(json!({"t":"move"})).contains("needs x and y"));
        assert!(bad(json!({"t":"fly","x":1,"y":2})).contains("unknown action"));
        assert!(bad(json!({"x":1,"y":2})).contains("type is missing"));
        assert!(bad(json!([1, 2])).contains("object"));
        assert!(bad(json!({"t":5})).contains("string"));
        // NaN can't be built from JSON numbers, but a hand-built Action is still validated.
        assert!(validate(&Action::Move { x: f64::NAN, y: 0.0 }).is_err());
        assert!(validate(&Action::Scroll { x: 0.0, y: 0.0, dx: f64::INFINITY, dy: 0.0 }).is_err());
    }

    #[test]
    fn move_and_drag() {
        assert_eq!(p(json!({"t":"mouse_move","x":5,"y":6})), Action::Move { x: 5.0, y: 6.0 });
        assert_eq!(p(json!({"t":"hover","coordinate":[5,6]})), Action::Move { x: 5.0, y: 6.0 });
        let d = Action::Drag { path: vec![(1.0, 2.0), (3.0, 4.0), (5.0, 6.0)], button: Button::Left };
        assert_eq!(p(json!({"t":"drag","path":[[1,2],[3,4],[5,6]]})), d);
        assert_eq!(p(json!({"t":"drag","path":[{"x":1,"y":2},{"x":3,"y":4},{"x":5,"y":6}]})), d);
        let two = Action::Drag { path: vec![(1.0, 2.0), (3.0, 4.0)], button: Button::Left };
        assert_eq!(p(json!({"t":"drag","from":[1,2],"to":[3,4]})), two);
        assert_eq!(p(json!({"action":"left_click_drag","start_coordinate":[1,2],"coordinate":[3,4]})), two);
        assert_eq!(p(json!({"t":"drag","x1":1,"y1":2,"x2":3,"y2":4})), two);
        assert_eq!(p(json!({"t":"drag","start_x":1,"start_y":2,"end_x":3,"end_y":4})), two);
        assert!(bad(json!({"t":"drag","path":[[1,2]]})).contains("at least 2"));
        assert!(bad(json!({"t":"drag","path":[[1,2],[3]]})).contains("bad drag point"));
        assert!(bad(json!({"t":"drag"})).contains("path"));
    }

    #[test]
    fn scroll_shapes() {
        let s = Action::Scroll { x: 1.0, y: 2.0, dx: 0.0, dy: 3.0 };
        assert_eq!(p(json!({"t":"scroll","x":1,"y":2,"dy":3})), s);
        assert_eq!(p(json!({"t":"scroll","x":1,"y":2,"scroll_y":"3"})), s);
        assert_eq!(p(json!({"action":"scroll","coordinate":[1,2],"scroll_direction":"down","scroll_amount":3})), s);
        assert_eq!(
            p(json!({"t":"scroll","x":1,"y":2,"direction":"left","amount":2})),
            Action::Scroll { x: 1.0, y: 2.0, dx: -2.0, dy: 0.0 }
        );
        assert!(bad(json!({"t":"scroll","x":1,"y":2})).contains("dx"));
        assert!(bad(json!({"t":"scroll","x":1,"y":2,"dy":0})).contains("non-zero"));
        assert!(bad(json!({"t":"scroll","x":1,"y":2,"dy":1000})).contains("too far"));
        assert!(bad(json!({"t":"scroll","x":1,"y":2,"dy":"nan"})).contains("finite"));
    }

    #[test]
    fn type_and_keys() {
        assert_eq!(p(json!({"t":"type","text":"héllo ✓\n"})), Action::Type { text: "héllo ✓\n".into() });
        assert!(bad(json!({"t":"type","text":""})).contains("text"));
        assert!(bad(json!({"t":"type"})).contains("text is missing"));
        assert!(bad(json!({"t":"type","text":"x".repeat(MAX_TEXT_CHARS + 1)})).contains("too long"));
        assert_eq!(p(json!({"t":"key","combo":"cmd+s"})), Action::Key { combo: "cmd+s".into() });
        assert_eq!(p(json!({"t":"keypress","keys":["CTRL","C"]})), Action::Key { combo: "CTRL+C".into() });
        assert_eq!(p(json!({"t":"keypress","keys":["cmd","+"]})), Action::Key { combo: "cmd++".into() });
        assert_eq!(p(json!({"action":"key","text":"Return"})), Action::Key { combo: "Return".into() });
        assert_eq!(p(json!({"t":"press","key":"⌘S"})), Action::Key { combo: "⌘S".into() });
        assert!(bad(json!({"t":"key","combo":"cmd+nope"})).contains("Unknown key"));
        assert_eq!(p(json!({"t":"hold_key","combo":"shift","ms":800})), Action::HoldKey { combo: "shift".into(), ms: 800 });
        assert_eq!(p(json!({"action":"hold_key","text":"a","duration":1.5})), Action::HoldKey { combo: "a".into(), ms: 1500 });
        assert!(bad(json!({"t":"hold_key","combo":"a","ms":60000})).contains("hold time"));
    }

    #[test]
    fn mouse_down_up_wait() {
        assert_eq!(
            p(json!({"t":"mouse_down","x":1,"y":2,"button":"right"})),
            Action::MouseDown { x: 1.0, y: 2.0, button: Button::Right }
        );
        assert_eq!(p(json!({"t":"mouseup","x":1,"y":2})), Action::MouseUp { x: 1.0, y: 2.0, button: Button::Left });
        assert_eq!(p(json!({"t":"wait","ms":250})), Action::Wait { ms: 250 });
        assert_eq!(p(json!({"t":"wait","seconds":"2"})), Action::Wait { ms: 2000 });
        assert_eq!(p(json!({"action":"wait","duration":0.5})), Action::Wait { ms: 500 });
        assert_eq!(p(json!({"t":"sleep"})), Action::Wait { ms: 1000 });
        assert!(bad(json!({"t":"wait","ms":-5})).contains("non-negative"));
        assert!(bad(json!({"t":"wait","ms":120000})).contains("at most"));
    }

    #[test]
    fn typing_splits_at_tab_and_newlines() {
        use TypePiece::*;
        let t = |s: &str| Text(s.to_string());
        assert_eq!(split_typing("me@x.com\thunter2\n", 100), vec![t("me@x.com"), Tab, t("hunter2"), Return]);
        assert_eq!(split_typing("a\r\nb\rc\n\nd", 100), vec![t("a"), Return, t("b"), Return, t("c"), Return, Return, t("d")]);
        assert_eq!(split_typing("\tx", 100), vec![Tab, t("x")]);
        assert_eq!(split_typing("abcdefg", 3), vec![t("abc"), t("def"), t("g")]);
        assert_eq!(split_typing("ab\u{7}c", 100), vec![t("abc")]); // other control chars dropped
        assert_eq!(split_typing("héllo 😀", 100), vec![t("héllo 😀")]);
        assert!(split_typing("", 10).is_empty());
        assert_eq!(split_typing("ab", 0), vec![t("a"), t("b")]);
    }

    #[test]
    fn describe_redacts_long_text() {
        let long = Action::Type { text: "x".repeat(41) };
        assert_eq!(long.describe(), "typed 41 characters");
        assert_eq!(Action::Type { text: "hi".into() }.describe(), "typed 2 characters");
        assert_eq!(Action::Key { combo: "⌘S".into() }.describe(), "pressed cmd+s");
    }
}
