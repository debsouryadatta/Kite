//! Parsing the daily-suggestions reply (robust to fences, prose and odd shapes).

use std::hash::{Hash, Hasher};

use serde_json::Value;

use crate::result::truncate_chars;
use crate::types::Suggestion;

/// Find the suggestions in a model reply: a JSON array of `{title, task}` (or an object with a
/// `suggestions`/`tasks` array), possibly inside a code fence or after some prose.
pub fn parse_suggestions(text: &str) -> Vec<Suggestion> {
    let mut out = Vec::new();
    for v in json_values(text) {
        let arr = match &v {
            Value::Array(a) => a.clone(),
            Value::Object(m) => match ["suggestions", "tasks", "items"].iter().find_map(|k| m.get(*k).and_then(Value::as_array)) {
                Some(a) => a.clone(),
                None if m.contains_key("task") || m.contains_key("title") => vec![v.clone()],
                None => continue,
            },
            _ => continue,
        };
        for item in arr {
            if let Some(s) = one(&item)
                && !out.iter().any(|x: &Suggestion| x.title.eq_ignore_ascii_case(&s.title))
            {
                out.push(s);
            }
        }
        if out.len() >= 3 {
            break;
        }
    }
    out.truncate(3);
    out
}

fn one(item: &Value) -> Option<Suggestion> {
    let pick = |keys: &[&str]| keys.iter().find_map(|k| item.get(*k).and_then(Value::as_str)).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let (title, task) = match item {
        Value::String(s) if !s.trim().is_empty() => (crate::manager::title_from_task(s), s.trim().to_owned()),
        Value::Object(_) => {
            let task = pick(&["task", "prompt", "instruction", "description", "details"]);
            let title = pick(&["title", "name", "label", "summary"]);
            match (title, task) {
                (Some(t), Some(k)) => (t, k),
                (Some(t), None) => (t.clone(), t),
                (None, Some(k)) => (crate::manager::title_from_task(&k), k),
                (None, None) => return None,
            }
        }
        _ => return None,
    };
    let title = truncate_chars(&title, 60);
    let task = truncate_chars(&task, 600);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    title.to_lowercase().hash(&mut h);
    Some(Suggestion { id: format!("s-{:08x}", h.finish() as u32), title, task })
}

/// Every top-level JSON value that starts at a `[` or `{` in the text, in order.
fn json_values(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        out.push(v);
        return out;
    }
    let mut i = 0;
    while i < text.len() {
        let Some(off) = text[i..].find(['[', '{']) else { break };
        let start = i + off;
        let mut it = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
        match it.next() {
            Some(Ok(v)) => {
                let used = it.byte_offset();
                out.push(v);
                i = start + used.max(1);
            }
            _ => i = start + 1,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_array() {
        let s = parse_suggestions(r#"[{"title":"Plan the week","task":"Make a plan."},{"title":"Tidy notes","task":"Sort notes.md"},{"title":"Trip","task":"Research Lisbon"},{"title":"Extra","task":"x"}]"#);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].title, "Plan the week");
        assert_eq!(s[2].task, "Research Lisbon");
        assert!(s[0].id.starts_with("s-"));
    }

    #[test]
    fn fenced_with_prose_and_object() {
        let t = "Sure! Here you go:\n```json\n{\"suggestions\": [{\"name\": \"Budget\", \"prompt\": \"Make a budget sheet\"}, \"Summarise my week\"]}\n```\nEnjoy.";
        let s = parse_suggestions(t);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].title.as_str(), s[0].task.as_str()), ("Budget", "Make a budget sheet"));
        assert_eq!(s[1].task, "Summarise my week");
    }

    #[test]
    fn garbage_is_empty_and_dupes_drop() {
        assert!(parse_suggestions("no json here [oops").is_empty());
        let s = parse_suggestions(r#"[{"title":"A","task":"x"},{"title":"a","task":"y"}]"#);
        assert_eq!(s.len(), 1);
        // Brackets inside prose before the real array.
        let s = parse_suggestions(r#"Ideas [draft]: [{"title":"B","task":"y"}]"#);
        assert_eq!(s.len(), 1);
    }
}
