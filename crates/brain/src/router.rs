//! Picks how hard to think. Free and instant (keyword rules); the user can override every
//! lane's model and effort in Settings.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// Greetings, thanks, stop: tiny reply, no screenshot needed.
    Instant,
    /// Default: quick screen questions and pointing.
    Fast,
    /// Whiteboard explanations, walkthroughs, teaching.
    Draw,
    /// Lesson plans and hard reasoning (background).
    Deep,
    /// Needs fresh facts from the web (slow, ~10 s).
    Research,
    /// A multi-step task handed to a background agent job ("take this off my plate…").
    /// Not a model lane: the app starts a job and says one short line.
    Agent,
    /// "Click Save", "type hello into the search box", "do it for me": Kite acts on the screen
    /// itself (after the user's yes). Not a model lane: the app starts the drive loop.
    Drive,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LaneConfig {
    pub model: String,
    pub effort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoutingConfig {
    pub instant: LaneConfig,
    pub fast: LaneConfig,
    pub draw: LaneConfig,
    pub deep: LaneConfig,
    pub research: LaneConfig,
    /// If set, every lane uses this model (handy for testing).
    pub force_model: Option<String>,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        let lc = |m: &str, e: &str| LaneConfig { model: m.into(), effort: e.into() };
        Self {
            instant: lc("gpt-6-luna", "low"),
            fast: lc("gpt-6-luna", "low"),
            draw: lc("gpt-6.2-sol", "low"),
            deep: lc("gpt-6.2-astra", "medium"),
            research: lc("gpt-6-luna", "low"),
            force_model: None,
        }
    }
}

impl RoutingConfig {
    pub fn for_lane(&self, lane: Lane) -> LaneConfig {
        let mut c = match lane {
            Lane::Instant => self.instant.clone(),
            Lane::Fast => self.fast.clone(),
            Lane::Draw => self.draw.clone(),
            Lane::Deep => self.deep.clone(),
            Lane::Research => self.research.clone(),
            // Agent jobs default to the deep lane's model (the app may override it).
            Lane::Agent => self.deep.clone(),
            // The drive loop picks actions on screenshots: the drawing lane's model.
            Lane::Drive => self.draw.clone(),
        };
        if let Some(m) = &self.force_model {
            c.model = m.clone();
        }
        c
    }
}

/// Models offered in Settings (OpenAI via the Codex sign-in).
pub const MODEL_CHOICES: &[(&str, &str)] = &[
    ("gpt-6-luna", "Luna — fastest"),
    ("gpt-6.1-terra", "Terra — balanced"),
    ("gpt-6.1-sol", "Sol 6.1"),
    ("gpt-6.2-sol", "Sol 6.2 — best drawings"),
    ("gpt-6.2-astra", "Astra — deepest, slowest"),
];

fn has_any(t: &str, words: &[&str]) -> bool {
    words.iter().any(|w| contains_word(t, w))
}

fn contains_word(hay: &str, needle: &str) -> bool {
    if needle.contains(' ') {
        return hay.contains(needle);
    }
    hay.split(|c: char| !c.is_alphanumeric() && c != '\'').any(|w| w == needle)
}

fn normalize(transcript: &str) -> String {
    let t: String = transcript
        .to_lowercase()
        .replace(['\u{2019}', '\u{2018}'], "'")
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '\'' || c.is_whitespace() { c } else { ' ' })
        .collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Things an agent job makes ("make me a PDF …", "build me a site …"). File-like nouns only:
/// "chart", "brief", "tool", "app" and "script" are usually things Kite draws or explains
/// ("make me a chart of these numbers" is an overlay chart), so they are not here.
const ARTIFACTS: &[&str] = &[
    "doc", "docs", "document", "word doc", "docx", "pdf", "spreadsheet", "sheet", "xlsx", "excel", "csv", "deck", "slide deck",
    "slides", "presentation", "powerpoint", "pptx", "site", "website", "web site", "landing page", "web page", "webpage", "web app",
    "dashboard", "report", "one pager", "one page", "one-page", "itinerary",
];

/// Verbs that make "… for me while I …" a task hand-off ("do this for me while I make lunch"),
/// not a request to explain something while the user reads.
const TASK_VERBS: &[&str] = &[
    "do", "finish", "write", "draft", "make", "build", "create", "research", "find", "book", "sort", "tidy", "organize", "organise",
    "summarize", "summarise", "collect", "gather", "compile", "fix", "prepare", "handle", "plan", "fill", "clean", "update", "take",
    "put", "look", "send", "check", "go", "work",
];

/// "<task verb> … for me while I …".
fn task_while_away(t: &str) -> bool {
    let Some(i) = t.find("for me while i") else { return false };
    t[..i].split_whitespace().any(|w| TASK_VERBS.contains(&w))
}

/// Question openers that mean "help me understand", never "do it for me".
const QUESTION_OPENERS: &[&str] = &["what", "what's", "whats", "why", "where", "which", "who", "whose", "how", "is", "are", "does", "did", "was"];

/// `phrase` followed (within `window` words) by one of the artifact nouns.
fn phrase_then_artifact(t: &str, phrase: &str, window: usize) -> bool {
    let mut from = 0;
    while let Some(i) = t[from..].find(phrase) {
        let start = from + i;
        let after = &t[start + phrase.len()..];
        let words: Vec<&str> = after.split_whitespace().take(window).collect();
        let joined = format!(" {} ", words.join(" "));
        if ARTIFACTS.iter().any(|a| joined.contains(&format!(" {a} "))) {
            return true;
        }
        from = start + phrase.len();
    }
    false
}

/// A clear hand-off of a multi-step task to a background agent. Conservative on purpose: a
/// false positive starts a job (after a 4 s cancel window), a false negative just answers.
pub fn is_agent_request(transcript: &str) -> bool {
    let raw = transcript.trim().to_lowercase();
    if raw.starts_with("agent:") || raw.starts_with("agent,") || raw.starts_with("agent -") {
        return true;
    }
    let t = normalize(transcript);
    let first = t.split_whitespace().next().unwrap_or("");
    let question = QUESTION_OPENERS.contains(&first);
    if t.contains("off my plate") || task_while_away(&t) || t.contains("while i'm away") || t.contains("while i am away") {
        return true;
    }
    if t.contains("in the background") && !question {
        // "what's in the background of this photo" is about pixels, not jobs.
        let next = t.split("in the background").nth(1).and_then(|r| r.split_whitespace().next()).unwrap_or("");
        if !matches!(next, "of" | "on" | "is" | "color" | "colour" | "image" | "picture" | "photo" | "here" | "there") {
            return true;
        }
    }
    if t.starts_with("can you go and ") || t.starts_with("could you go and ") || t.starts_with("go and research") {
        return true;
    }
    if (t.starts_with("research ") || t.starts_with("please research ") || t.starts_with("can you research "))
        && (contains_word(&t, "write") || contains_word(&t, "report") || contains_word(&t, "summary") || contains_word(&t, "doc"))
    {
        return true;
    }
    if !question && (phrase_then_artifact(&t, "build me", 4) || phrase_then_artifact(&t, "make me", 5) || phrase_then_artifact(&t, "create me", 4)) {
        return true;
    }
    false
}

/// Polite lead-ins that don't change what is asked ("kite, could you please …").
fn strip_lead(t: &str) -> &str {
    let mut s = t.trim();
    loop {
        let before = s;
        for p in ["hey kite ", "kite ", "okay ", "ok ", "please ", "can you ", "could you ", "would you ", "will you ", "just ", "now ", "and "] {
            if let Some(r) = s.strip_prefix(p) {
                s = r.trim_start();
            }
        }
        if s == before {
            return s;
        }
    }
}

/// "Do it for me" / "do it for you" / "you do it": the user wants Kite to do the current step.
pub fn is_do_it_for_me(transcript: &str) -> bool {
    let t = normalize(transcript);
    let s = strip_lead(&t);
    ["do it for me", "do it for you", "do this for me", "do that for me", "do this step for me", "do the step for me", "do that step for me"]
        .iter()
        .any(|p| s.starts_with(p))
        || ["you do it", "you do it for me", "you do this", "you do that"].contains(&s)
}

/// A clear request for Kite to act on the screen itself: "click Save", "type hello into the
/// search box", "go ahead and open the File menu", "do it for me". Conservative on purpose: a
/// false positive only shows a consent card (nothing happens without a yes), a false negative
/// answers normally (and the model can still call drive()).
pub fn is_drive_request(transcript: &str) -> bool {
    let t = normalize(transcript);
    let first = t.split_whitespace().next().unwrap_or("");
    if QUESTION_OPENERS.contains(&first) || ["where", "when", "should", "can i", "could i"].iter().any(|q| t.starts_with(q)) {
        return false;
    }
    let s = strip_lead(&t);
    if s.starts_with("can i ") || s.starts_with("how ") || s.starts_with("where ") || s.starts_with("what ") {
        return false;
    }
    if is_do_it_for_me(&t) || s.starts_with("go ahead and ") || s.starts_with("take over and ") || s.starts_with("take the mouse and ") {
        return true;
    }
    // "open the File menu and choose Export" (plain "open Notion" is an open_app op).
    if (s.starts_with("open the ") || s.starts_with("open up the ")) && contains_word(s, "menu") {
        return true;
    }
    const VERBS: &[&str] = &[
        "click ", "double click ", "right click ", "left click ", "tap on ", "type ", "press ", "hit enter", "hit return", "hit the ",
        "select all", "select the ", "scroll down", "scroll up", "scroll to ", "drag ", "fill in ", "fill out ", "uncheck ", "tick the ",
        "check the box", "toggle ", "make it bold", "make this bold", "make that bold", "bold the ", "bold this", "italicize ",
        "underline the ", "underline this", "delete this ", "delete the ", "delete that ", "close this window", "close the window",
        "close that window", "minimize ", "turn on ", "turn off ", "switch on ", "switch off ", "choose ", "clear everything in",
        "clear this document", "clear the document", "clear all the text", "erase this ", "erase the ", "empty this ", "undo that",
        "undo the last", "paste it ", "paste this ", "copy this ", "copy the ", "save this document", "save the document", "rename this ",
        "rename the ", "insert ", "put this in", "add a new line", "add a row", "add a column", "new tab", "open a new tab", "open a new window",
    ];
    VERBS.iter().any(|v| s.starts_with(v)) && !s.starts_with("type of ") && !s.starts_with("press release") && !is_advice_pick(s)
}

/// "choose a color for me", "select the best option for me": asking Kite to recommend, not
/// to click.
fn is_advice_pick(s: &str) -> bool {
    let picks = ["choose ", "select ", "pick "].iter().any(|p| s.starts_with(p));
    picks && (s.ends_with(" for me") || s.contains(" for me ") || contains_word(s, "best") || s.contains("a good ") || contains_word(s, "which"))
}

/// Requests to draw or make something on the overlay ("make me a chart of these numbers",
/// "choose a color for me") that are not agent jobs.
fn is_draw_request(t: &str) -> bool {
    let s = strip_lead(t);
    ["make me a ", "make me an ", "build me a ", "create me a ", "draw me "].iter().any(|p| s.starts_with(p))
        || is_advice_pick(s)
        || ["suggest ", "recommend "].iter().any(|p| s.starts_with(p)) && s.contains(" for me")
}

pub fn route(transcript: &str) -> Lane {
    let t = normalize(transcript);
    let t = t.as_str();
    let words = t.split_whitespace().count();
    if words == 0 {
        return Lane::Instant;
    }
    if words >= 3 && is_agent_request(transcript) {
        return Lane::Agent;
    }
    if words >= 2 && is_drive_request(transcript) {
        return Lane::Drive;
    }
    const INSTANT: &[&str] = &[
        "thanks", "thank you", "ok", "okay", "cool", "nice", "great", "stop", "never mind", "nevermind", "hi", "hello", "hey",
        "got it", "yes", "no", "yep", "nope",
    ];
    if words <= 4 && INSTANT.iter().any(|w| t == *w || t.starts_with(&format!("{w} ")) || t.ends_with(&format!(" {w}"))) {
        return Lane::Instant;
    }
    const RESEARCH: &[&str] = &[
        "latest", "news", "today", "this week", "right now", "current price", "price of", "released", "release date",
        "search the web", "look up", "google", "search for", "who won", "score",
    ];
    // Questions about the screen ("right now on my screen", "this page today") stay off the slow
    // web-search lane unless the user explicitly asks to search.
    const SCREEN: &[&str] = &["my screen", "on screen", "the screen", "in front", "this page", "this window", "this app", "click", "button"];
    const EXPLICIT_WEB: &[&str] = &["search the web", "look up", "google", "search for", "news"];
    if has_any(t, RESEARCH) && (!has_any(t, SCREEN) || has_any(t, EXPLICIT_WEB)) {
        return Lane::Research;
    }
    const DEEP: &[&str] = &[
        "lesson plan", "teach me everything", "from scratch", "deep dive", "in depth", "in detail", "curriculum",
        "study plan", "step by step guide to", "full course",
    ];
    if has_any(t, DEEP) {
        return Lane::Deep;
    }
    const DRAW: &[&str] = &[
        "explain", "teach", "draw", "whiteboard", "diagram", "visualize", "visualise", "how does", "how do", "why does", "why do",
        "walk me through", "show me how", "step by step", "illustrate", "sketch", "compare", "difference between", "what happens",
        "intuition", "3d", "explanation", "chart", "graph", "plot", "tool tip", "tooltip",
    ];
    if has_any(t, DRAW) || is_draw_request(t) {
        return Lane::Draw;
    }
    Lane::Fast
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert_eq!(route("thanks!"), Lane::Instant);
        assert_eq!(route("what is this button"), Lane::Fast);
        assert_eq!(route("Explain how the KV cache works"), Lane::Draw);
        assert_eq!(route("teach me inference engineering from scratch"), Lane::Deep);
        assert_eq!(route("what's the latest rust release"), Lane::Research);
        assert_eq!(route("Look at my screen. Which app is in front right now?"), Lane::Fast);
        assert_eq!(route("search the web for news about the app on my screen"), Lane::Research);
        assert_eq!(route("where do I click to export"), Lane::Fast);
        assert_eq!(route("ok so how does batching work"), Lane::Draw);
    }

    #[test]
    fn agent_lane() {
        for t in [
            "Take this off my plate: make a one-page PDF summarising what a kite is, with a title",
            "take the expense report off my plate",
            "Agent: find three flights to Lisbon and put them in a table",
            "do the invoice summary in the background",
            "can you go and find the best standing desks under 500 dollars",
            "research the top five note taking apps and write a comparison",
            "do this for me while I make lunch: tidy up these notes",
            "build me a landing page for my bakery",
            "make me a spreadsheet of my monthly subscriptions",
            "Make me a PDF about the solar system",
            "make me a slide deck on rust ownership",
        ] {
            assert_eq!(route(t), Lane::Agent, "{t}");
        }
        for t in [
            "what's in the background of this photo",
            "how do I run this in the background",
            "make me laugh",
            "make me understand this error",
            "build me up a bit, I'm nervous",
            "what does this pdf say",
            "explain this spreadsheet",
            "can you go",
            "is this app running in the background",
            "the background is blue, why",
            "research says what about this",
            "agent smith is a character in which movie",
        ] {
            assert_ne!(route(t), Lane::Agent, "{t}");
        }
    }

    #[test]
    fn drive_lane() {
        for t in [
            "Type 'Hello from Kite' in this document and make it bold",
            "click the Save button",
            "Kite, could you click Export",
            "do it for me",
            "Can you do it for me?",
            "go ahead and open the Format menu",
            "open the File menu and choose Export",
            "delete this paragraph",
            "select all the text and make it bold",
            "scroll down a bit",
            "please type my address into the search box",
            "make it bold",
            "Clear everything in this document",
            "copy this sentence into the search box",
        ] {
            assert_eq!(route(t), Lane::Drive, "{t}");
        }
        for t in [
            "where do I click to export",
            "how do I make it bold",
            "what type of font is this",
            "open Notion",
            "open youtube.com",
            "play some lo-fi on Spotify",
            "pause the music",
            "next song",
            "what does this button do",
            "can I delete this file",
            "explain this paragraph",
            "do this for me while I make lunch: tidy up these notes",
            "yes",
            "do it",
            "clear the drawings",
            "copy that down for me later",
        ] {
            assert_ne!(route(t), Lane::Drive, "{t}");
        }
        assert!(is_do_it_for_me("Do it for you."));
        assert!(is_do_it_for_me("can you do it for me"));
        assert!(!is_do_it_for_me("how do I do it"));
        assert_eq!(RoutingConfig::default().for_lane(Lane::Drive).model, "gpt-6.2-sol");
    }

    /// REVIEW-core #8: phrases that must draw, not start a job or a consent card.
    #[test]
    fn router_regressions_stay_on_draw() {
        for t in [
            "make me a chart of these numbers",
            "can you make me a chart comparing these two",
            "build me a chart",
            "make me a brief explanation of this",
            "make me a tool tip",
            "explain this for me while I read it",
            "choose a color for me",
            "select the best option for me",
        ] {
            assert_eq!(route(t), Lane::Draw, "{t}");
            assert!(!is_agent_request(t), "{t}");
            assert!(!is_drive_request(t), "{t}");
        }
        // Still jobs and drives.
        assert_eq!(route("build me a web app for my recipes"), Lane::Agent);
        assert_eq!(route("tidy up these notes for me while I make lunch"), Lane::Agent);
        assert_eq!(route("choose Export from the File menu"), Lane::Drive);
        assert_eq!(route("select the second paragraph"), Lane::Drive);
    }

    #[test]
    fn force_model_overrides() {
        let mut c = RoutingConfig::default();
        assert_eq!(c.for_lane(Lane::Draw).model, "gpt-6.2-sol");
        c.force_model = Some("gpt-6-luna".into());
        assert_eq!(c.for_lane(Lane::Draw).model, "gpt-6-luna");
    }
}
