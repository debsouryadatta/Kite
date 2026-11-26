//! Files the bridge writes (screenshots, PDFs) and the upload path screen.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Upload limits, per file and per call.
pub const MAX_UPLOAD_FILES: usize = 10;
pub const MAX_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;
/// Files under `<data>/browser/` older than this are pruned at start.
pub const KEEP_OUTPUT: Duration = Duration::from_secs(7 * 24 * 3600);

static SEQ: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// A unique output file name: `<stem>-<epoch ms>-<seq>.<ext>`, stem sanitized.
pub fn output_name(stem: &str, ext: &str) -> String {
    let mut clean: String = stem
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if clean.is_empty() {
        clean = "page".into();
    }
    let clean: String = clean.chars().take(48).collect();
    format!("{clean}-{}-{}.{ext}", now_ms(), SEQ.fetch_add(1, Ordering::Relaxed))
}

/// Write bytes to `<dir>/<name>` (dir created, mode 0600 on unix) and return the path.
pub async fn write_output(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    tokio::fs::create_dir_all(dir).await?;
    let path = dir.join(name);
    tokio::fs::write(&path, bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await;
    }
    Ok(path)
}

/// Delete regular files in `dir` older than `keep`. Returns how many were removed.
pub fn prune_old(dir: &Path, keep: Duration) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let cutoff = SystemTime::now().checked_sub(keep).unwrap_or(UNIX_EPOCH);
    let mut n = 0;
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        if md.is_file() && md.modified().is_ok_and(|m| m < cutoff) && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

/// Path fragments that are never uploaded: keys, keychains, secrets, browser profiles.
const DENY_PARTS: &[&str] = &[
    "/.ssh/",
    "/.gnupg/",
    "/.aws/",
    "/.kube/",
    "/.docker/",
    "/.codex/",
    "/.config/gcloud/",
    "/library/keychains/",
    "/library/cookies/",
    "/library/application support/google/chrome/",
    "/library/application support/bravesoftware/",
    "/library/application support/microsoft edge/",
    "/library/application support/arc/",
    "/library/application support/firefox/",
    "/library/safari/",
    "/library/messages/",
    "/library/mail/",
    "/library/application support/kite/",
    "/library/containers/",
    "/library/group containers/",
    "/library/application support/1password/",
    "/library/application support/com.apple.tcc/",
    "/.config/gh/",
    "/.config/git/credentials",
    "/.config/op/",
    "/.password-store/",
    "/.terraform.d/",
    "/.azure/",
    "/.local/share/keyrings/",
];
const DENY_NAMES: &[&str] = &[
    ".env", ".netrc", ".npmrc", ".pypirc", "id_rsa", "id_ed25519", "id_ecdsa", "id_dsa", "auth.json", "credentials", "credentials.json",
    ".git-credentials", ".zsh_history", ".bash_history", ".sh_history", ".python_history", ".node_repl_history", ".psql_history",
    ".mysql_history", ".lesshst", ".viminfo", "known_hosts", "authorized_keys", "hosts.yml", ".pgpass", ".boto", ".s3cfg", ".dockercfg",
];
const DENY_EXTS: &[&str] = &["pem", "key", "p12", "pfx", "keychain", "keychain-db", "kdbx", "ovpn", "asc", "gpg"];

/// Check one upload path. Returns the canonical path, or a reason it is refused.
pub fn check_upload_path(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err("empty path".into());
    }
    let p = Path::new(raw);
    if !p.is_absolute() {
        return Err(format!("{raw}: use an absolute path"));
    }
    let canon = std::fs::canonicalize(p).map_err(|e| format!("{raw}: {e}"))?;
    let md = std::fs::metadata(&canon).map_err(|e| format!("{raw}: {e}"))?;
    if !md.is_file() {
        return Err(format!("{raw}: not a regular file"));
    }
    if md.len() > MAX_UPLOAD_BYTES {
        return Err(format!("{raw}: larger than {} MB", MAX_UPLOAD_BYTES / 1024 / 1024));
    }
    let lower = format!("{}/", canon.to_string_lossy().to_lowercase());
    if let Some(part) = DENY_PARTS.iter().find(|d| lower.contains(*d)) {
        return Err(format!("{raw}: files under {} are never uploaded", part.trim_matches('/')));
    }
    let name = canon.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if DENY_NAMES.contains(&name.as_str()) || name.starts_with(".env.") {
        return Err(format!("{raw}: looks like a secrets file"));
    }
    let ext = canon.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if DENY_EXTS.contains(&ext.as_str()) {
        return Err(format!("{raw}: .{ext} files look like keys or vaults"));
    }
    Ok(canon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_names_are_clean_and_unique() {
        let a = output_name("My Page: ../../etc/passwd", "pdf");
        let b = output_name("My Page: ../../etc/passwd", "pdf");
        assert_ne!(a, b);
        assert!(a.starts_with("My-Page-etc-passwd-"), "{a}");
        assert!(!a.contains('/') && !a.contains(".."));
        assert!(output_name("", "png").starts_with("page-"));
    }

    #[test]
    fn upload_screen() {
        let dir = std::env::temp_dir().join(format!("kite-bb-upload-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".ssh")).unwrap();
        let ok = dir.join("photo.png");
        std::fs::write(&ok, b"x").unwrap();
        let env = dir.join(".env");
        std::fs::write(&env, b"x").unwrap();
        let key = dir.join(".ssh").join("thing.txt");
        std::fs::write(&key, b"x").unwrap();
        let pem = dir.join("server.pem");
        std::fs::write(&pem, b"x").unwrap();
        assert!(check_upload_path(ok.to_str().unwrap()).is_ok());
        assert!(check_upload_path(env.to_str().unwrap()).is_err());
        assert!(check_upload_path(key.to_str().unwrap()).is_err());
        assert!(check_upload_path(pem.to_str().unwrap()).is_err());
        assert!(check_upload_path("relative.png").is_err());
        assert!(check_upload_path(dir.to_str().unwrap()).is_err());
        assert!(check_upload_path(dir.join("missing.png").to_str().unwrap()).is_err());
        for (sub, name) in [("Library/Application Support/Kite", "settings.json"), (".config/gh", "hosts.yml"), ("", ".git-credentials"), ("", ".zsh_history"), ("", ".bash_history"), ("Library/Containers/com.x", "data.sqlite")] {
            let p = if sub.is_empty() { dir.join(name) } else { dir.join(sub).join(name) };
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
            assert!(check_upload_path(p.to_str().unwrap()).is_err(), "{} must be refused", p.display());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
