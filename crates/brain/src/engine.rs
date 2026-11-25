//! Sandboxed runner for the model's drawing program (QuickJS via rquickjs).
//!
//! No filesystem, network, timers or host objects: just our `pieces.js` vocabulary that
//! records ops. Each statement gets a CPU deadline; the runtime has a memory cap.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rquickjs::{Context, Runtime};
use serde_json::Value;

const PIECES: &str = include_str!("../js/pieces.js");

#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    /// A spoken line (index from 0).
    Say { line: usize, text: String },
    /// A drawing op tagged with the line it belongs to.
    Op { line: usize, op: Value },
    /// A statement failed; drawing continues with the next one.
    Warning(String),
}

pub struct Engine {
    _rt: Runtime,
    ctx: Context,
    deadline: Arc<AtomicU64>,
    epoch: Instant,
    pub warnings: usize,
}

impl Engine {
    pub fn new() -> anyhow::Result<Self> {
        let rt = Runtime::new()?;
        rt.set_memory_limit(32 * 1024 * 1024);
        rt.set_max_stack_size(512 * 1024);
        let deadline = Arc::new(AtomicU64::new(u64::MAX));
        let epoch = Instant::now();
        let dl = deadline.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            let now = epoch.elapsed().as_micros() as u64;
            now > dl.load(Ordering::Relaxed)
        })));
        let ctx = Context::full(&rt)?;
        ctx.with(|c| c.eval::<(), _>(PIECES))?;
        Ok(Self { _rt: rt, ctx, deadline, epoch, warnings: 0 })
    }

    /// Run one complete statement and return what it produced.
    pub fn run(&mut self, statement: &str) -> Vec<EngineEvent> {
        let budget = Duration::from_millis(60);
        self.deadline.store((self.epoch.elapsed() + budget).as_micros() as u64, Ordering::Relaxed);
        let mut events = Vec::new();
        let res: Result<(), String> = self.ctx.with(|c| {
            c.eval::<(), _>(statement.as_bytes().to_vec()).map_err(|e| {
                let exc = c.catch();
                let msg = exc
                    .as_object()
                    .and_then(|o| o.get::<_, String>("message").ok())
                    .unwrap_or_else(|| e.to_string());
                msg
            })
        });
        self.deadline.store(u64::MAX, Ordering::Relaxed);
        if let Err(msg) = res {
            self.warnings += 1;
            let short: String = statement.chars().take(80).collect();
            events.push(EngineEvent::Warning(format!("{msg} in `{short}`")));
        }
        let drained: String = self.ctx.with(|c| c.eval::<String, _>("__drain()")).unwrap_or_else(|_| "[]".into());
        if let Ok(Value::Array(ops)) = serde_json::from_str::<Value>(&drained) {
            for op in ops {
                let line = op.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
                if op.get("t").and_then(Value::as_str) == Some("say") {
                    let text = op.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
                    if !text.trim().is_empty() {
                        events.push(EngineEvent::Say { line, text });
                    }
                } else {
                    events.push(EngineEvent::Op { line, op });
                }
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_program_and_tags_lines() {
        let mut e = Engine::new().unwrap();
        let mut ev = Vec::new();
        for s in [
            "ring(10, 20, 30, 40)",
            "say(\"First line.\")",
            "const c = card({title: 'KV cache', near: [1,2,3,4]})",
            "row(c, ['[18]', '47'])",
            "say('Second.')",
            "for (const i of range(3)) text(c, `item ${i}`)",
        ] {
            ev.extend(e.run(s));
        }
        let says: Vec<_> = ev.iter().filter_map(|e| if let EngineEvent::Say { line, text } = e { Some((*line, text.clone())) } else { None }).collect();
        assert_eq!(says, vec![(0, "First line.".into()), (1, "Second.".into())]);
        let ops: Vec<_> = ev.iter().filter_map(|e| if let EngineEvent::Op { line, op } = e { Some((*line, op["t"].as_str().unwrap().to_owned())) } else { None }).collect();
        assert_eq!(ops[0], (0, "ring".into()));
        assert_eq!(ops[1], (0, "card".into()));
        assert_eq!(ops.iter().filter(|o| o.1 == "text" && o.0 == 1).count(), 3);
    }

    #[test]
    fn scenes_and_steps() {
        let mut e = Engine::new().unwrap();
        let mut ops = Vec::new();
        for st in [
            "const c = card({title: 'GPU', board: true})",
            "const s = scene3d(c, {view: 'iso'})",
            "say('Here is a GPU.')",
            "shape(s, 'box', {at: [0, 0, 0], size: [2, 0.2, 1], color: 'green', label: 'board'})",
            "shape('scene1', 'banana', {size: 3})",
            "link(s, [0,0,0], [1,1,0], {label: 'data'})",
            "step(1, 100, 200, 'Click File')",
        ] {
            for ev in e.run(st) {
                if let EngineEvent::Op { op, .. } = ev {
                    ops.push(op);
                }
            }
        }
        assert_eq!(ops[1]["t"], "scene3d");
        assert_eq!(ops[1]["card"], "card1");
        assert_eq!(ops[2]["scene"], "scene1");
        assert_eq!(ops[2]["size"][0], 2.0);
        assert_eq!(ops[3]["kind"], "box"); // unknown kinds become boxes
        assert_eq!(ops[4]["t"], "link");
        assert_eq!(ops[5]["t"], "step");
        assert_eq!(ops[5]["label"], "Click File");
    }

    #[test]
    fn scene_parts_groups_and_motions() {
        let mut e = Engine::new().unwrap();
        let mut ops = Vec::new();
        for st in [
            "const s = scene3d({float: true})",
            "const fan = group(s, {at: [-2, 0, 0], label: 'Lift fan'})",
            "const b = shape(s, 'box', {parent: fan, at: [0, 0, 0.4], mat: 'steel', around: 14})",
            "shape(s, 'gear', {teeth: 20, size: [1, 0.1]})",
            "spin(b, 'y', 2)",
            "highlight(b)",
            "explode(s)",
            "focus(b)",
        ] {
            for ev in e.run(st) {
                match ev {
                    EngineEvent::Op { op, .. } => ops.push(op),
                    EngineEvent::Warning(w) => panic!("{w}"),
                    _ => {}
                }
            }
        }
        assert_eq!(ops[0]["t"], "scene3d");
        assert_eq!(ops[0]["float"], true);
        assert_eq!(ops[1]["t"], "group3d");
        assert_eq!(ops[2]["parent"], ops[1]["id"]);
        assert_eq!(ops[2]["around"], 14);
        assert_eq!(ops[3]["kind"], "gear");
        assert_eq!(ops[4]["act"], "spin");
        assert_eq!(ops[4]["part"], ops[2]["id"]);
        assert_eq!(ops[5]["act"], "glow");
        assert_eq!(ops[6]["act"], "explode");
        assert_eq!(ops[7]["act"], "focus");
        assert!(ops.iter().all(|o| o["scene"].is_null() || o["scene"] == "scene1"));
    }

    #[test]
    fn memory_ops() {
        let mut e = Engine::new().unwrap();
        let mut ops = Vec::new();
        for st in ["say('Got it.')", "remember('My favourite colour is teal')", "remember('Prefers metric units', 'profile')", "remember('x', 'banana')", "forget('favourite colour')"] {
            for ev in e.run(st) {
                if let EngineEvent::Op { op, .. } = ev {
                    ops.push(op);
                }
            }
        }
        assert_eq!((ops[0]["t"].as_str(), ops[0]["kind"].as_str()), (Some("remember"), Some("note")));
        assert_eq!(ops[0]["text"], "My favourite colour is teal");
        assert_eq!(ops[1]["kind"], "profile");
        assert_eq!(ops[2]["kind"], "note"); // unknown kinds become notes
        assert_eq!((ops[3]["t"].as_str(), ops[3]["query"].as_str()), (Some("forget"), Some("favourite colour")));
    }

    #[test]
    fn job_op() {
        let mut e = Engine::new().unwrap();
        let mut ops = Vec::new();
        for st in ["say('On it.')", "job('Kite PDF', 'Make a one-page PDF about kites')", "job('Only a task')"] {
            for ev in e.run(st) {
                if let EngineEvent::Op { op, .. } = ev {
                    ops.push(op);
                }
            }
        }
        assert_eq!((ops[0]["t"].as_str(), ops[0]["title"].as_str(), ops[0]["task"].as_str()), (Some("job"), Some("Kite PDF"), Some("Make a one-page PDF about kites")));
        assert_eq!((ops[1]["title"].as_str(), ops[1]["task"].as_str()), (Some(""), Some("Only a task")));
    }

    #[test]
    fn action_and_drive_ops() {
        let mut e = Engine::new().unwrap();
        let mut ops = Vec::new();
        for st in [
            "open_url('https://example.com')",
            "open_app('Notion')",
            "music('pause')",
            "music('play', 'lo-fi', {app: 'spotify'})",
            "music('next song')",
            "drive('make it bold')",
            "act({t: 'click', x: '120', y: 40, label: 'Save', risky: 1})",
            "act({t: 'key', keys: ['cmd', 'b']})",
            "act({t: 'drag', path: [[1, 2], {x: 3, y: 4}, 'bad']})",
            "act({t: 'type', text: 'Hello from Kite'})",
            "done('Typed it.')",
            "ask('Which one?')",
            "quit_app('Calculator')",
            "hide_app('Slack')",
        ] {
            for ev in e.run(st) {
                match ev {
                    EngineEvent::Op { op, .. } => ops.push(op),
                    EngineEvent::Warning(w) => panic!("{w}"),
                    _ => {}
                }
            }
        }
        assert_eq!((ops[0]["t"].as_str(), ops[0]["url"].as_str()), (Some("open_url"), Some("https://example.com")));
        assert_eq!(ops[1]["name"], "Notion");
        assert_eq!((ops[2]["cmd"].as_str(), ops[2]["query"].as_str()), (Some("pause"), Some("")));
        assert_eq!((ops[3]["cmd"].as_str(), ops[3]["query"].as_str(), ops[3]["app"].as_str()), (Some("search"), Some("lo-fi"), Some("spotify")));
        assert_eq!(ops[4]["cmd"], "play"); // unknown words fall back to play
        assert_eq!((ops[5]["t"].as_str(), ops[5]["goal"].as_str()), (Some("drive"), Some("make it bold")));
        assert_eq!(ops[6]["a"]["t"], "click");
        assert_eq!(ops[6]["a"]["x"], 120.0);
        assert_eq!(ops[6]["a"]["risky"], true);
        assert_eq!(ops[7]["a"]["combo"], "cmd+b");
        assert_eq!(ops[8]["a"]["path"].as_array().unwrap().len(), 2);
        assert_eq!(ops[9]["a"]["text"], "Hello from Kite");
        assert_eq!((ops[10]["t"].as_str(), ops[10]["text"].as_str()), (Some("drive_done"), Some("Typed it.")));
        assert_eq!(ops[11]["t"], "drive_ask");
        assert_eq!((ops[12]["t"].as_str(), ops[12]["name"].as_str()), (Some("quit_app"), Some("Calculator")));
        assert_eq!((ops[13]["t"].as_str(), ops[13]["name"].as_str()), (Some("hide_app"), Some("Slack")));
    }

    #[test]
    fn errors_are_warnings_not_fatal() {
        let mut e = Engine::new().unwrap();
        let w = e.run("nope(1)");
        assert!(matches!(&w[0], EngineEvent::Warning(m) if m.contains("nope")));
        let ok = e.run("say('still fine')");
        assert!(matches!(&ok[0], EngineEvent::Say { .. }));
    }

    #[test]
    fn infinite_loops_are_cut_off() {
        let mut e = Engine::new().unwrap();
        let t = Instant::now();
        let w = e.run("while (true) {}");
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(matches!(&w[0], EngineEvent::Warning(_)));
        assert!(matches!(&e.run("say('after')")[0], EngineEvent::Say { .. }));
    }

    #[test]
    fn no_host_access() {
        let mut e = Engine::new().unwrap();
        let w = e.run("fetch('http://x')");
        assert!(matches!(&w[0], EngineEvent::Warning(_)));
        let w = e.run("typeof std === 'undefined' && typeof os === 'undefined' ? say('sandboxed') : say('leak')");
        assert_eq!(w, vec![EngineEvent::Say { line: 0, text: "sandboxed".into() }]);
    }

    #[test]
    fn card_marks_checks_and_callouts() {
        let mut e = Engine::new().unwrap();
        let mut ops = Vec::new();
        for st in [
            "const c = card({title: 'Tokens', paper: 'dots', full: true})",
            "heading(c, 'Make a question', {sub: 'and its answer'})",
            "flow(c, ['Guess', 'Compare'], {icons: ['question', 'compare'], loop: true})",
            "highlight(c, 'question', {color: 'green'})",
            "ring(c, 'answer')",
            "underline(c, 'Guess')",
            "check(c, 'Inputs line up')",
            "cross(c, 'Random order')",
            "check(300, 200)",
            "label(10, 20, 'targets', {to: [50, 60]})",
            "ring(10, 20, 30, 40)",
            "card({paper: 'wavy'})",
        ] {
            for ev in e.run(st) {
                if let EngineEvent::Op { op, .. } = ev {
                    ops.push(op);
                }
            }
        }
        assert_eq!(ops[0]["paper"], "dots");
        assert_eq!(ops[0]["full"], true);
        assert_eq!(ops[1]["sub"], "and its answer");
        assert_eq!(ops[2]["icons"][1], "compare");
        assert_eq!((ops[3]["t"].as_str(), ops[3]["kind"].as_str(), ops[3]["word"].as_str(), ops[3]["color"].as_str()), (Some("cardmark"), Some("highlight"), Some("question"), Some("green")));
        assert_eq!((ops[4]["kind"].as_str(), ops[4]["card"].as_str()), (Some("ring"), Some("card1")));
        assert_eq!(ops[5]["kind"], "underline");
        assert_eq!((ops[6]["t"].as_str(), ops[6]["ok"].as_bool()), (Some("checkline"), Some(true)));
        assert_eq!(ops[7]["ok"], false);
        assert_eq!((ops[8]["t"].as_str(), ops[8]["color"].as_str()), (Some("check"), Some("green")));
        assert_eq!(ops[9]["to"][1], 60.0);
        assert_eq!(ops[10]["t"], "ring"); // numbers still mean a screen ring
        assert_eq!(ops[11]["paper"], "grid"); // unknown paper falls back
    }
}
