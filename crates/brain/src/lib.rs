//! The answer pipeline shared by both provider routes.

pub mod engine;
pub mod intent;
pub mod prompt;
pub mod router;
pub mod scanner;

pub use engine::{Engine, EngineEvent};
pub use prompt::{DRIVE_PROMPT, SYSTEM_PROMPT, TurnContext};
pub use router::{Lane, LaneConfig, MODEL_CHOICES, RoutingConfig, is_agent_request, is_do_it_for_me, is_drive_request, route};
pub use scanner::StatementScanner;

/// Streams model text through the scanner and engine, yielding speech lines and draw ops in
/// order. Feed deltas as they arrive; call `finish` when the stream ends.
pub struct AnswerPipeline {
    scanner: StatementScanner,
    engine: Engine,
    pub statements: usize,
}

impl AnswerPipeline {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self { scanner: StatementScanner::new(), engine: Engine::new()?, statements: 0 })
    }

    pub fn push(&mut self, delta: &str) -> Vec<EngineEvent> {
        let stmts = self.scanner.push(delta);
        self.run(stmts)
    }

    pub fn finish(&mut self) -> Vec<EngineEvent> {
        let stmts = self.scanner.finish();
        self.run(stmts)
    }

    pub fn raw(&self) -> &str {
        self.scanner.raw()
    }

    fn run(&mut self, stmts: Vec<String>) -> Vec<EngineEvent> {
        let mut out = Vec::new();
        for s in stmts {
            self.statements += 1;
            out.extend(self.engine.run(&s));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_to_end_stream() {
        let mut p = AnswerPipeline::new().unwrap();
        let chunks = ["```js\nsay(\"That's the KV", " cache.\")\nring(1,2,3,4)\nconst c = card({ti", "tle: 'x'})\nsay(\"It saves work.\")\nrow(c, ['a','b'])\n```"];
        let mut ev = Vec::new();
        for c in chunks {
            ev.extend(p.push(c));
        }
        ev.extend(p.finish());
        let says = ev.iter().filter(|e| matches!(e, EngineEvent::Say { .. })).count();
        assert_eq!(says, 2usize);
        assert!(ev.iter().any(|e| matches!(e, EngineEvent::Op { line: 1, op } if op["t"] == "row")));
    }
}
