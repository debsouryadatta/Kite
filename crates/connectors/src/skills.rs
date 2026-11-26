//! Kite's bundled skills (`app/skills/<name>/SKILL.md`, shipped as
//! `Kite.app/Contents/Resources/skills`) and the extra roots handed to Codex.

use std::path::{Path, PathBuf};

/// `Kite.app/Contents/Resources/skills`, given the app's resources folder.
pub fn bundled_skills_dir(resources: &Path) -> PathBuf {
    resources.join("skills")
}

/// The roots for `skills/extraRoots/set`: Kite's bundled skills plus the user's
/// `~/.claude/skills`, when they exist. (`~/.codex/skills` and `~/.agents/skills` are
/// already scanned by Codex itself as user skills; adding them again duplicates entries.)
pub fn skill_roots(bundled: &Path, home: &Path) -> Vec<PathBuf> {
    [bundled.to_path_buf(), home.join(".claude/skills")].into_iter().filter(|p| p.is_absolute() && p.is_dir()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDoc {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    /// Lines after the frontmatter.
    pub body_lines: usize,
}

/// Parse the YAML frontmatter of a SKILL.md: `---`, `name:`, `description:`, `---`.
/// Deliberately strict so whatever passes also parses as YAML in Codex: values are one line,
/// either plain (no `: `, ` #`, or leading YAML indicator) or fully single/double quoted.
pub fn parse_skill(text: &str) -> anyhow::Result<(String, String, String)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        anyhow::bail!("SKILL.md must start with a `---` frontmatter line");
    }
    let (mut name, mut description) = (None, None);
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else { anyhow::bail!("bad frontmatter line: {line}") };
        let v = yaml_scalar(v.trim()).ok_or_else(|| anyhow::anyhow!("`{}` needs quoting or simpler text", k.trim()))?;
        match k.trim() {
            "name" => name = Some(v),
            "description" => description = Some(v),
            _ => {}
        }
    }
    if !closed {
        anyhow::bail!("frontmatter is not closed with `---`");
    }
    let body: Vec<&str> = lines.collect();
    let name = name.filter(|n| !n.is_empty()).ok_or_else(|| anyhow::anyhow!("missing `name`"))?;
    let description = description.filter(|d| !d.is_empty()).ok_or_else(|| anyhow::anyhow!("missing `description`"))?;
    Ok((name, description, body.join("\n")))
}

fn yaml_scalar(v: &str) -> Option<String> {
    if let Some(inner) = v.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        return (!inner.contains('"') || inner.contains("\\\"")).then(|| inner.replace("\\\"", "\""));
    }
    if let Some(inner) = v.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        return Some(inner.replace("''", "'"));
    }
    let first = v.chars().next()?;
    if "[]{}>|*&!%@`'\",#?-".contains(first) || v.contains(": ") || v.ends_with(':') || v.contains(" #") {
        return None;
    }
    Some(v.to_owned())
}

/// Every `<dir>/<name>/SKILL.md` that parses (bad ones are logged and skipped).
pub fn list_skills(dir: &Path) -> Vec<SkillDoc> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    let mut dirs: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        let path = d.join("SKILL.md");
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        match parse_skill(&text) {
            Ok((name, description, body)) => out.push(SkillDoc { name, description, path, body_lines: body.lines().count() }),
            Err(e) => tracing::warn!("skipping {}: {e}", path.display()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_skills() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/skills")
    }

    #[test]
    fn frontmatter_parser() {
        let ok = "---\nname: gmail\ndescription: Read and draft Gmail safely\n---\n# Body\nline\n";
        let (n, d, b) = parse_skill(ok).unwrap();
        assert_eq!((n.as_str(), d.as_str()), ("gmail", "Read and draft Gmail safely"));
        assert_eq!(b, "# Body\nline");
        assert!(parse_skill("name: x\n").is_err());
        assert!(parse_skill("---\nname: x\n").is_err(), "unclosed");
        assert!(parse_skill("---\nname: x\n---\n").is_err(), "no description");
        assert!(parse_skill("---\nname: x\ndescription: Gmail: read\n---\n").is_err(), "unquoted colon");
        assert_eq!(parse_skill("---\nname: x\ndescription: \"Gmail: read\"\n---\n").unwrap().1, "Gmail: read");
        assert_eq!(parse_skill("---\nname: x\ndescription: 'it''s fine'\n---\n").unwrap().1, "it's fine");
    }

    /// Every bundled skill: valid frontmatter, name == folder, kebab-case, description that
    /// Codex accepts, and a body of 40–150 lines.
    #[test]
    fn bundled_skills_are_valid() {
        let dir = repo_skills();
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let p = entry.unwrap().path();
            if !p.is_dir() {
                continue;
            }
            let folder = p.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(p.join("SKILL.md")).unwrap_or_else(|_| panic!("{folder}: missing SKILL.md"));
            let (name, description, body) = parse_skill(&text).unwrap_or_else(|e| panic!("{folder}: {e}"));
            assert_eq!(name, folder, "name must match the folder");
            assert!(name.len() <= 64 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'), "{name}: kebab-case");
            assert!((20..=1024).contains(&description.len()), "{name}: description length {}", description.len());
            let lines = body.lines().count();
            assert!((40..=150).contains(&lines), "{name}: body has {lines} lines (want 40–150)");
            count += 1;
        }
        assert!(count >= 19, "expected all bundled skills, found {count}");
        assert_eq!(list_skills(&dir).len(), count);
    }

    #[test]
    fn suggestion_skills_exist() {
        let names: Vec<String> = list_skills(&repo_skills()).into_iter().map(|s| s.name).collect();
        for s in crate::suggest::referenced_skills() {
            assert!(names.iter().any(|n| n == s), "suggest map points at missing skill `{s}`");
        }
    }

    #[test]
    fn roots() {
        assert_eq!(bundled_skills_dir(Path::new("/A/Resources")), PathBuf::from("/A/Resources/skills"));
        let r = skill_roots(&repo_skills().canonicalize().unwrap(), Path::new("/nonexistent-home"));
        assert_eq!(r.len(), 1);
    }
}
