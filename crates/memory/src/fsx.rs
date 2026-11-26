//! File helpers: atomic writes, strict/lossy reads, a cross-process lock, and
//! safe resolution of user-supplied names inside the memory root.

use anyhow::{Context, Result, anyhow, bail};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Largest file we read or write (memory files are small; this guards against
/// a runaway or wrong file).
pub(crate) const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Read a file as UTF-8. `Ok(None)` if it doesn't exist. Errors on invalid
/// UTF-8 so a modify never rewrites (and corrupts) bytes it didn't understand.
pub(crate) fn read_strict(path: &Path) -> Result<Option<String>> {
    match fs::metadata(path) {
        Ok(m) if m.len() > MAX_FILE_BYTES => bail!("{} is too large to edit safely", display_name(path)),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", display_name(path))),
    }
    match fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| anyhow!("{} is not valid UTF-8; fix it in the Memory page", display_name(path))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", display_name(path))),
    }
}

/// Read a file for display/search: missing, unreadable or huge → `None`;
/// invalid UTF-8 is replaced.
pub(crate) fn read_lossy(path: &Path) -> Option<String> {
    let m = fs::metadata(path).ok()?;
    if !m.is_file() || m.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn display_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Write `contents` atomically: temp file in the same directory, fsync, rename.
/// If `path` is a symlink, the link's target is replaced (the link survives).
pub(crate) fn atomic_write(path: &Path, contents: &str) -> Result<()> {
    let target = match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => fs::canonicalize(path)
            .with_context(|| format!("resolving link {}", display_name(path)))?,
        _ => path.to_path_buf(),
    };
    let dir = target.parent().ok_or_else(|| anyhow!("no parent directory"))?;
    let name = display_name(&target);
    if name.is_empty() {
        bail!("bad file name");
    }
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.kite-tmp-{}-{n}", std::process::id()));
    let result = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).context("creating temp file")?;
        f.write_all(contents.as_bytes()).context("writing temp file")?;
        if let Ok(meta) = fs::metadata(&target) {
            // Keep the user's permissions on the file we replace.
            let _ = f.set_permissions(meta.permissions());
        }
        f.sync_all().context("syncing temp file")?;
        drop(f);
        fs::rename(&tmp, &target).context("replacing file")?;
        // Best effort: persist the rename itself.
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.with_context(|| format!("saving {name}"))
}

/// Append to an existing file (used for history so earlier entries are never
/// rewritten). Adds a newline first if the file doesn't end with one.
pub(crate) fn append(path: &Path, text: &str) -> Result<()> {
    let needs_nl = match fs::read(path) {
        Ok(b) => !b.is_empty() && !b.ends_with(b"\n"),
        Err(_) => false,
    };
    let mut f = OpenOptions::new().append(true).open(path).with_context(|| format!("opening {}", display_name(path)))?;
    let mut buf = String::with_capacity(text.len() + 1);
    if needs_nl {
        buf.push('\n');
    }
    buf.push_str(text);
    f.write_all(buf.as_bytes()).with_context(|| format!("appending to {}", display_name(path)))?;
    f.sync_data().ok();
    Ok(())
}

/// Held while a read-modify-write runs, so two Kite processes (or two `Memory`
/// values) don't interleave. Best effort: if the lock can't be taken within a
/// few seconds we continue unlocked rather than fail the user's request.
pub(crate) struct ProcessLock {
    _file: Option<File>,
}

impl ProcessLock {
    pub(crate) fn acquire(root: &Path) -> ProcessLock {
        let path = root.join(".lock");
        let file = match OpenOptions::new().create(true).truncate(false).write(true).open(&path) {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "memory: can't open lock file; continuing unlocked");
                return ProcessLock { _file: None };
            }
        };
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return ProcessLock { _file: Some(file) },
                Err(fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(3) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "memory: lock busy; continuing unlocked");
                    return ProcessLock { _file: None };
                }
            }
        }
    }
}

/// Validate a user-supplied relative name ("notes.md", "history/2026-11-26.md").
/// Rejects absolute paths, "..", ".", hidden parts, backslashes, NULs, non-.md
/// names and anything deeper than one folder.
pub(crate) fn check_name(name: &str) -> Result<PathBuf> {
    let name = name.trim();
    if name.is_empty() || name.len() > 255 {
        bail!("bad memory file name");
    }
    if name.contains('\0') || name.contains('\\') || name.starts_with('/') || name.starts_with('~') {
        bail!("memory file names must be relative to the memory folder");
    }
    let p = Path::new(name);
    let mut parts = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => {
                let s = s.to_str().ok_or_else(|| anyhow!("bad memory file name"))?;
                if s.starts_with('.') || s.trim().is_empty() {
                    bail!("hidden or empty names are not allowed");
                }
                parts.push(s.to_string());
            }
            _ => bail!("memory file names can't contain '..', '.', or a root"),
        }
    }
    if parts.is_empty() || parts.len() > 2 {
        bail!("bad memory file name");
    }
    let last = parts.last().map(|s| s.to_lowercase()).unwrap_or_default();
    if !last.ends_with(".md") || last.len() <= 3 {
        bail!("only .md memory files can be opened");
    }
    Ok(parts.iter().collect())
}

/// Resolve a checked relative name to a real path inside `root` (canonical).
/// Symlinks are followed but must stay inside `root`. When `create_parent`,
/// a missing sub-folder is created.
pub(crate) fn resolve_inside(root: &Path, name: &str, create_parent: bool) -> Result<PathBuf> {
    let rel = check_name(name)?;
    let root = fs::canonicalize(root).context("memory folder is missing")?;
    let path = root.join(&rel);
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            let real = fs::canonicalize(&path).map_err(|_| anyhow!("that memory file points nowhere"))?;
            if !real.starts_with(&root) {
                bail!("that memory file points outside the memory folder");
            }
            if !fs::metadata(&real).map(|m| m.is_file()).unwrap_or(false) {
                bail!("that isn't a file");
            }
            Ok(real)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let parent = path.parent().ok_or_else(|| anyhow!("bad memory file name"))?;
            if fs::symlink_metadata(parent).is_err() {
                if !create_parent {
                    bail!("no such memory file");
                }
                fs::create_dir(parent).context("creating folder")?;
            }
            let real_parent = fs::canonicalize(parent).context("resolving folder")?;
            if !real_parent.starts_with(&root) || !real_parent.is_dir() {
                bail!("that path points outside the memory folder");
            }
            let file = path.file_name().ok_or_else(|| anyhow!("bad memory file name"))?;
            Ok(real_parent.join(file))
        }
        Err(e) => Err(e).context("checking memory file"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(check_name("notes.md").is_ok());
        assert!(check_name("history/2026-11-26.md").is_ok());
        assert!(check_name("NOTES.MD").is_ok());
        for bad in [
            "", " ", "/etc/passwd", "../x.md", "history/../../x.md", "./notes.md", ".lock",
            "history/.hidden.md", "a/b/c.md", "notes.txt", ".md", "~/x.md", "a\\b.md", "a\0.md",
            "history/", "..",
        ] {
            assert!(check_name(bad).is_err(), "{bad:?} should be rejected");
        }
    }
}
