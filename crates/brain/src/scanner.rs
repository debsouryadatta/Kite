//! Incremental extraction of complete top-level JS statements from a streamed reply.
//!
//! The model answers with one fenced ```js block. As text streams in we find the fence, then
//! cut the code into complete statements so each can run the moment it is finished (drawing
//! starts and line 1 is spoken while the rest is still being generated).

#[derive(Debug, Default)]
pub struct StatementScanner {
    text: String,
    code_start: Option<usize>,
    code_end: Option<usize>,
    /// Byte offset (into `text`) up to which statements were already emitted.
    cursor: usize,
    /// Lexer state carried across feeds (positions are relative to `text`).
    lex: Lexer,
    stmt_start: usize,
}

#[derive(Debug, Default, Clone)]
struct Lexer {
    pos: usize,
    depth: i32,
    state: State,
    /// Template literal nesting: each entry is the brace depth at which `${` opened.
    tpl_stack: Vec<i32>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Code,
    Single,
    Double,
    Template,
    LineComment,
    BlockComment,
}

impl StatementScanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a streamed delta; returns statements that became complete.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.text.push_str(delta);
        self.scan(false)
    }

    /// The stream ended: flush whatever is left as a final statement.
    pub fn finish(&mut self) -> Vec<String> {
        self.scan(true)
    }

    /// Everything received so far (for logging / showing raw text on failure).
    pub fn raw(&self) -> &str {
        &self.text
    }

    /// True once a code fence was seen.
    pub fn in_code(&self) -> bool {
        self.code_start.is_some()
    }

    fn locate_fence(&mut self) {
        if self.code_start.is_some() {
            return;
        }
        // Accept ```js / ```javascript / bare ``` followed by newline.
        if let Some(i) = self.text.find("```") {
            let rest = &self.text[i + 3..];
            if let Some(nl) = rest.find('\n') {
                let lang = rest[..nl].trim().to_ascii_lowercase();
                if lang.is_empty() || lang == "js" || lang == "javascript" {
                    let start = i + 3 + nl + 1;
                    self.code_start = Some(start);
                    self.cursor = start;
                    self.stmt_start = start;
                    self.lex.pos = start;
                }
            }
        }
    }

    fn scan(&mut self, done: bool) -> Vec<String> {
        let mut out = Vec::new();
        self.locate_fence();
        let Some(_) = self.code_start else {
            // No fence yet. If the stream ended without one, treat plain text as a single
            // spoken line so the user still hears an answer.
            if done && !self.text.trim().is_empty() {
                let t = self.text.trim().replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ");
                self.text.clear();
                out.push(format!("say(\"{t}\")"));
            }
            return out;
        };
        let owned = self.text.as_bytes().to_vec();
        let bytes = owned.as_slice();
        let end_limit = self.code_end.unwrap_or(bytes.len());
        let mut i = self.lex.pos;
        while i < end_limit {
            let c = bytes[i];
            match self.lex.state {
                State::Code => {
                    // Closing fence at line start ends the code block.
                    if c == b'`' && bytes[i..].starts_with(b"```") && (i == 0 || bytes[i - 1] == b'\n') {
                        self.code_end = Some(i);
                        break;
                    }
                    match c {
                        b'\'' => self.lex.state = State::Single,
                        b'"' => self.lex.state = State::Double,
                        b'`' => self.lex.state = State::Template,
                        b'/' if bytes.get(i + 1) == Some(&b'/') => self.lex.state = State::LineComment,
                        b'/' if bytes.get(i + 1) == Some(&b'*') => {
                            self.lex.state = State::BlockComment;
                            i += 1;
                        }
                        b'(' | b'[' | b'{' => self.lex.depth += 1,
                        b')' | b']' => self.lex.depth -= 1,
                        b'}' => {
                            if self.lex.tpl_stack.last() == Some(&self.lex.depth) {
                                self.lex.tpl_stack.pop();
                                self.lex.state = State::Template;
                            } else {
                                self.lex.depth -= 1;
                                // A block like `for (...) { ... }` ends a statement at depth 0.
                                if self.lex.depth == 0 {
                                    let next_non_ws = bytes[i + 1..end_limit].iter().find(|b| !b" \t\r".contains(b));
                                    if matches!(next_non_ws, Some(b'\n')) || (done && next_non_ws.is_none()) {
                                        out.extend(self.emit(i + 1));
                                    }
                                }
                            }
                        }
                        b';' if self.lex.depth == 0 => out.extend(self.emit(i + 1)),
                        b'\n' if self.lex.depth == 0 => {
                            if self.statement_looks_complete(i) {
                                out.extend(self.emit(i + 1));
                            }
                        }
                        _ => {}
                    }
                }
                State::Single | State::Double => {
                    let q = if self.lex.state == State::Single { b'\'' } else { b'"' };
                    if c == b'\\' {
                        i += 1;
                    } else if c == q || c == b'\n' {
                        self.lex.state = State::Code;
                    }
                }
                State::Template => {
                    if c == b'\\' {
                        i += 1;
                    } else if c == b'`' {
                        self.lex.state = State::Code;
                    } else if c == b'$' && bytes.get(i + 1) == Some(&b'{') {
                        // The `}` seen at this same depth closes the expression and returns
                        // to the template string.
                        self.lex.tpl_stack.push(self.lex.depth);
                        self.lex.state = State::Code;
                        i += 1;
                    }
                }
                State::LineComment => {
                    if c == b'\n' {
                        self.lex.state = State::Code;
                        if self.lex.depth == 0 {
                            let pending = &self.text[self.stmt_start..i];
                            let only_comments = pending.lines().all(|l| {
                                let t = l.trim();
                                t.is_empty() || t.starts_with("//")
                            });
                            if only_comments {
                                self.stmt_start = i + 1;
                            } else if self.statement_looks_complete(i) {
                                out.extend(self.emit(i + 1));
                            }
                        }
                    }
                }
                State::BlockComment => {
                    if c == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        self.lex.state = State::Code;
                        i += 1;
                    }
                }
            }
            i += 1;
        }
        self.lex.pos = i.min(end_limit);
        if done || self.code_end.is_some() {
            let stop = self.code_end.unwrap_or(self.text.len());
            if self.stmt_start < stop {
                let tail = self.text[self.stmt_start..stop].trim();
                if !tail.is_empty() && (done || self.lex.depth == 0) {
                    out.push(tail.to_owned());
                }
                self.stmt_start = stop;
                self.cursor = stop;
            }
        }
        out
    }

    fn statement_looks_complete(&self, newline_at: usize) -> bool {
        let s = self.text[self.stmt_start..newline_at].trim_end();
        let s = strip_trailing_line_comment(s);
        if s.trim().is_empty() {
            return false;
        }
        !matches!(
            s.trim_end().chars().last(),
            Some(',' | '(' | '[' | '{' | '=' | '+' | '-' | '*' | '/' | '&' | '|' | '?' | ':' | '.' | '<' | '>' | '!')
        )
    }

    fn emit(&mut self, end: usize) -> Option<String> {
        let s = self.text[self.stmt_start..end].trim().trim_end_matches(';').trim().to_owned();
        self.stmt_start = end;
        self.cursor = end;
        let only_comment = s.lines().all(|l| {
            let t = l.trim();
            t.is_empty() || t.starts_with("//")
        });
        if s.is_empty() || only_comment { None } else { Some(s) }
    }
}

fn strip_trailing_line_comment(s: &str) -> &str {
    // Good enough for our DSL: a `//` not inside quotes on the last line.
    let last_line_start = s.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line = &s[last_line_start..];
    let mut in_q: Option<char> = None;
    let mut prev = '\0';
    for (idx, ch) in line.char_indices() {
        match in_q {
            Some(q) if ch == q && prev != '\\' => in_q = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' || ch == '`' => in_q = Some(ch),
            None if ch == '/' && prev == '/' => return s[..last_line_start + idx - 1].trim_end(),
            None => {}
        }
        prev = ch;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&str]) -> Vec<String> {
        let mut s = StatementScanner::new();
        let mut out = Vec::new();
        for c in chunks {
            out.extend(s.push(c));
        }
        out.extend(s.finish());
        out
    }

    #[test]
    fn splits_streamed_statements() {
        let out = run(&["Sure!\n```js\nsay(\"Hel", "lo there.\")\nring(10, 20, 30, 40", ")\nconst c = card({title: 'KV cache'});\n", "row(c, ['a', 'b'])\n```\nbye"]);
        assert_eq!(out, vec!["say(\"Hello there.\")", "ring(10, 20, 30, 40)", "const c = card({title: 'KV cache'})", "row(c, ['a', 'b'])"]);
    }

    #[test]
    fn statements_are_emitted_as_soon_as_complete() {
        let mut s = StatementScanner::new();
        assert!(s.push("```js\nsay(\"One.\")").is_empty());
        assert_eq!(s.push("\nsay(\"Tw"), vec!["say(\"One.\")"]);
    }

    #[test]
    fn multiline_calls_and_blocks() {
        let out = run(&["```js\nconst c = card({\n  title: \"A, b\",\n  w: 400\n})\nfor (const i of [1,2]) {\n  text(c, `item ${i}`)\n}\nsay('done; really')\n```"]);
        assert_eq!(out.len(), 3, "{out:?}");
        assert!(out[1].starts_with("for"));
        assert_eq!(out[2], "say('done; really')");
    }

    #[test]
    fn strings_with_braces_and_comments() {
        let out = run(&["```js\n// intro\nsay(\"a } b ) c\") // trailing\ntext(c, 'x\\'y')\n```"]);
        assert_eq!(out, vec!["say(\"a } b ) c\") // trailing", "text(c, 'x\\'y')"]);
    }

    #[test]
    fn no_fence_becomes_a_spoken_line() {
        let out = run(&["Just plain text."]);
        assert_eq!(out, vec!["say(\"Just plain text.\")"]);
    }

    #[test]
    fn unterminated_stream_flushes_tail() {
        let out = run(&["```js\nsay(\"x\")\nring(1,2,3,4)"]);
        assert_eq!(out, vec!["say(\"x\")", "ring(1,2,3,4)"]);
    }
}
