//! Finding a usable `codex` binary.
//!
//! An app launched from Finder doesn't get the shell's PATH (no nvm), and the npm `codex`
//! entry is a Node script, so we look for the *native* binary in the usual places and pick
//! the highest version that is new enough for the App Server features we use.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Oldest Codex CLI that has the realtime v3 + dynamic tools surface we rely on.
pub const MIN_VERSION: (u32, u32, u32) = (0, 156, 0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexBinary {
    pub path: PathBuf,
    pub version: (u32, u32, u32),
}

impl CodexBinary {
    pub fn version_string(&self) -> String {
        format!("{}.{}.{}", self.version.0, self.version.1, self.version.2)
    }
}

/// Parse `codex-cli 0.172.0` (or a bare `0.172.0`).
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let token = text.split_whitespace().find(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let mut parts = token.trim().split(['.', '-', '+']).map(|p| p.parse::<u32>());
    Some((parts.next()?.ok()?, parts.next()?.ok()?, parts.next().and_then(|r| r.ok()).unwrap_or(0)))
}

fn probe(path: &Path) -> Option<CodexBinary> {
    if !path.is_file() {
        return None;
    }
    let out = Command::new(path).arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let version = parse_version(&String::from_utf8_lossy(&out.stdout))?;
    Some(CodexBinary { path: path.to_path_buf(), version })
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn read_dir_sorted(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Every place we know a native codex binary can live, most specific first.
pub fn candidate_paths() -> Vec<PathBuf> {
    let mut c = Vec::new();
    if let Some(p) = std::env::var_os("KITE_CODEX") {
        c.push(PathBuf::from(p));
    }
    if let Some(h) = home() {
        // OpenBot keeps its own managed copies here.
        let ob = h.join("Library/Application Support/OpenBot/provider-runtimes/codex");
        for plat in read_dir_sorted(&ob) {
            for ver in read_dir_sorted(&plat) {
                c.push(ver.join("bin/codex"));
            }
        }
        // npm global installs under nvm: use the vendored native binary, not the Node shim.
        for node in read_dir_sorted(&h.join(".nvm/versions/node")) {
            let pkg = node.join("lib/node_modules/@openai/codex/node_modules");
            for plat_pkg in read_dir_sorted(&pkg) {
                for triple in read_dir_sorted(&plat_pkg.join("vendor")) {
                    c.push(triple.join("bin/codex"));
                    c.push(triple.join("codex/codex"));
                }
            }
        }
        c.push(h.join(".local/bin/codex"));
        c.push(h.join(".cargo/bin/codex"));
    }
    for p in ["/opt/homebrew/bin/codex", "/usr/local/bin/codex"] {
        c.push(PathBuf::from(p));
    }
    // PATH entries (works when launched from a terminal).
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            c.push(dir.join("codex"));
        }
    }
    // The ChatGPT desktop app bundles a (usually older) copy.
    c.push(PathBuf::from("/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex"));
    c.push(PathBuf::from("/Applications/Codex.app/Contents/Resources/codex"));
    c
}

/// Pick the newest usable binary at or above [`MIN_VERSION`].
pub fn find_codex() -> anyhow::Result<CodexBinary> {
    let mut seen = std::collections::HashSet::new();
    let mut best: Option<CodexBinary> = None;
    let mut too_old: Option<CodexBinary> = None;
    for p in candidate_paths() {
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if !seen.insert(key) {
            continue;
        }
        if let Some(b) = probe(&p) {
            if b.version < MIN_VERSION {
                too_old = Some(b);
                continue;
            }
            if best.as_ref().is_none_or(|cur| b.version > cur.version) {
                best = Some(b);
            }
        }
    }
    match (best, too_old) {
        (Some(b), _) => Ok(b),
        (None, Some(old)) => anyhow::bail!(
            "Codex CLI {} at {} is too old; Kite needs {}.{}.{} or newer (npm i -g @openai/codex)",
            old.version_string(),
            old.path.display(),
            MIN_VERSION.0,
            MIN_VERSION.1,
            MIN_VERSION.2
        ),
        (None, None) => anyhow::bail!("Codex CLI not found. Install it with `npm i -g @openai/codex` and sign in with ChatGPT."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(parse_version("codex-cli 0.172.0\n"), Some((0, 172, 0)));
        assert_eq!(parse_version("0.156.3"), Some((0, 156, 3)));
        assert_eq!(parse_version("codex-cli 1.2.0-alpha.3"), Some((1, 2, 0)));
        assert_eq!(parse_version("nope"), None);
    }
}
