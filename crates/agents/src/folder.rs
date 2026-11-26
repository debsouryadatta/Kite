//! Job folders: `<jobs_root>/<YYYY-MM-DD> <safe title>/`.

use std::path::{Path, PathBuf};

const MAX_TITLE_CHARS: usize = 60;

/// A title that is safe as one folder name: no path separators, no control or
/// Finder-unfriendly characters, no leading dots, at most 60 characters.
pub fn safe_title(title: &str) -> String {
    let mapped: String = title
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let collapsed = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c: char| c == '.' || c == ' ' || c == '-');
    let mut out: String = trimmed.chars().take(MAX_TITLE_CHARS).collect();
    out = out.trim_end_matches(['.', ' ', '-']).to_owned();
    if out.is_empty() { "Job".to_owned() } else { out }
}

/// Create (and claim) a fresh folder for a job. Adds " 2", " 3", … when the name is taken.
pub fn create_job_dir(jobs_root: &Path, date: &str, title: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(jobs_root)?;
    let base = format!("{date} {}", safe_title(title));
    for n in 1..1000u32 {
        let name = if n == 1 { base.clone() } else { format!("{base} {n}") };
        let dir = jobs_root.join(name);
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                init_job_dir(&dir)?;
                return Ok(dir);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("too many job folders with the same name"))
}

/// `<job>/.kite/memory.md`, the job's own memory (same path as `memory::job_memory_path`).
pub fn job_memory_path(job_dir: &Path) -> PathBuf {
    job_dir.join(".kite").join("memory.md")
}

/// Make sure `.kite/memory.md` exists (keeps what is there).
pub fn init_job_dir(dir: &Path) -> std::io::Result<()> {
    let mem = job_memory_path(dir);
    if let Some(p) = mem.parent() {
        std::fs::create_dir_all(p)?;
    }
    if !mem.exists() {
        std::fs::write(&mem, "# Job memory\n\nNotes the agent keeps for this job (decisions, done side effects, open questions).\n\n")?;
    }
    Ok(())
}

// ---- opening job files -------------------------------------------------------------------

/// What "Open" on a job file may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenAction {
    /// `open <path>`: a plain document inside the job folder (or the folder itself).
    Open(PathBuf),
    /// `open -R <path>`: only show it in Finder (apps, scripts, launchers, anything outside the
    /// job folder, folders other than the job's own).
    Reveal(PathBuf),
}

/// File types macOS runs (or that run something) when opened: apps and bundles, scripts and
/// Terminal files, installers, Automator/Shortcuts/AppleScript, URL and location launchers,
/// configuration profiles, disk images, Java archives.
pub const LAUNCHER_EXTENSIONS: &[&str] = &[
    "app", "command", "tool", "sh", "bash", "zsh", "csh", "tcsh", "ksh", "fish", "py", "pyc", "pl", "rb", "php", "js", "mjs", "jxa", "lua",
    "terminal", "term", "workflow", "action", "shortcut", "wflow", "scpt", "scptd", "applescript", "osax", "pkg", "mpkg", "dmg", "sparseimage",
    "webloc", "inetloc", "fileloc", "afploc", "ftploc", "url", "desktop", "mobileconfig", "configprofile", "prefpane", "kext", "bundle",
    "plugin", "service", "systemextension", "xpc", "saver", "qlgenerator", "mdimporter", "widget", "jar", "jnlp", "dylib", "so", "framework",
    "appex", "ipa", "car", "definition", "itermcolors",
];

/// True for a path macOS would run rather than just show: a launcher extension, a folder
/// (bundles are folders), or a file with an executable bit.
pub fn is_launcher(p: &Path) -> bool {
    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if LAUNCHER_EXTENSIONS.contains(&ext.as_str()) {
        return true;
    }
    match std::fs::metadata(p) {
        Ok(m) if m.is_dir() => true,
        #[cfg(unix)]
        Ok(m) => {
            use std::os::unix::fs::PermissionsExt;
            m.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        Ok(_) => false,
        Err(_) => true,
    }
}

/// The job card's Open / Show in Finder. `path` is relative to the job folder or absolute;
/// `None` is the folder itself. Symlinks are resolved first, so a link can't lead out of the
/// folder. Inside the job folder, plain documents open; launchers only reveal. A path outside
/// the folder is only revealed, and only when the job listed it (`artifacts`).
pub fn open_action(folder: &Path, artifacts: &[String], path: Option<&str>, reveal: bool) -> anyhow::Result<OpenAction> {
    let folder = folder.canonicalize()?;
    let Some(p) = path.filter(|p| !p.trim().is_empty()) else {
        return Ok(if reveal { OpenAction::Reveal(folder) } else { OpenAction::Open(folder) });
    };
    let raw = PathBuf::from(p);
    let full = if raw.is_absolute() { raw } else { folder.join(raw) };
    let canon = full.canonicalize().map_err(|_| anyhow::anyhow!("That file isn't there anymore."))?;
    if canon == folder {
        return Ok(if reveal { OpenAction::Reveal(folder) } else { OpenAction::Open(folder) });
    }
    if canon.starts_with(&folder) {
        return Ok(if reveal || is_launcher(&canon) { OpenAction::Reveal(canon) } else { OpenAction::Open(canon) });
    }
    let listed = artifacts.iter().any(|a| Path::new(a).canonicalize().is_ok_and(|x| x == canon));
    if listed {
        Ok(OpenAction::Reveal(canon))
    } else {
        anyhow::bail!("Kite only opens files from this job's folder.")
    }
}

// ---- copying a file into a job folder ---------------------------------------------------------

#[cfg(target_os = "macos")]
const O_NOFOLLOW: i32 = 0x0100;
#[cfg(all(unix, not(target_os = "macos")))]
const O_NOFOLLOW: i32 = 0o400000;

/// Copy `src` into `folder` as `name` (a plain file name). Never writes through a symlink:
/// the new file is created exclusively (`O_CREAT|O_EXCL|O_NOFOLLOW`), a link (or folder)
/// already at that name is refused, and an existing regular file is kept: the copy gets
/// "name 2.ext", "name 3.ext"… The folder itself must not be a symlink and must still be
/// `folder` once resolved. Returns the path written.
pub fn copy_into_folder(src: &Path, folder: &Path, name: &str) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    let bad = |m: &str| Error::new(ErrorKind::InvalidInput, m.to_owned());
    if name.is_empty() || name.contains('/') || name == "." || name == ".." || name.contains('\0') {
        return Err(bad("not a plain file name"));
    }
    if std::fs::symlink_metadata(folder)?.file_type().is_symlink() {
        return Err(bad("the job folder is a link"));
    }
    let real = folder.canonicalize()?;
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_owned());
    let ext = Path::new(name).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut input = std::fs::File::open(src)?;
    for n in 1..1000u32 {
        let candidate = if n == 1 { name.to_owned() } else { format!("{stem} {n}{ext}") };
        let dst = real.join(&candidate);
        match std::fs::symlink_metadata(&dst) {
            Ok(m) if m.file_type().is_symlink() => return Err(Error::new(ErrorKind::AlreadyExists, format!("a link named {candidate} is in the way; pick another file name"))),
            Ok(m) if !m.is_file() => return Err(Error::new(ErrorKind::AlreadyExists, format!("{candidate} is a folder; pick another file name"))),
            Ok(_) => continue, // keep the existing file; try "name 2"
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(O_NOFOLLOW).mode(0o644);
        }
        let mut out = match opts.open(&dst) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue, // raced: try the next name
            Err(e) => return Err(e),
        };
        // The parent must still be the job folder (not swapped for a link meanwhile).
        if dst.parent().and_then(|p| p.canonicalize().ok()).as_deref() != Some(real.as_path()) {
            drop(out);
            let _ = std::fs::remove_file(&dst);
            return Err(bad("the job folder changed while copying"));
        }
        if let Err(e) = std::io::copy(&mut input, &mut out).and_then(|_| out.sync_all()) {
            drop(out);
            let _ = std::fs::remove_file(&dst);
            return Err(e);
        }
        return Ok(dst);
    }
    Err(Error::other("too many files with that name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kite-agents-folder-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("job")).unwrap();
        d
    }

    #[test]
    fn copy_never_writes_through_a_link() {
        let d = scratch("copy");
        let job = d.join("job");
        let victim = d.join("thesis.docx");
        std::fs::write(&victim, b"precious").unwrap();
        let src = d.join("page.pdf.src");
        std::fs::write(&src, b"%PDF new").unwrap();
        std::os::unix::fs::symlink(&victim, job.join("page.pdf")).unwrap();
        // A link at the name: refused, and the link's target is untouched.
        let e = copy_into_folder(&src, &job, "page.pdf").unwrap_err();
        assert!(e.to_string().contains("link"), "{e}");
        assert_eq!(std::fs::read(&victim).unwrap(), b"precious");
        // A dangling link too (create_new + O_NOFOLLOW never follow it).
        std::os::unix::fs::symlink(d.join("nowhere.txt"), job.join("dangling.pdf")).unwrap();
        assert!(copy_into_folder(&src, &job, "dangling.pdf").is_err());
        assert!(!d.join("nowhere.txt").exists());
        // A plain name works; an existing file is kept and the copy is "name 2".
        let a = copy_into_folder(&src, &job, "report.pdf").unwrap();
        assert_eq!(a, job.canonicalize().unwrap().join("report.pdf"));
        let b = copy_into_folder(&src, &job, "report.pdf").unwrap();
        assert_eq!(b.file_name().unwrap(), "report 2.pdf");
        assert_eq!(std::fs::read(&b).unwrap(), b"%PDF new");
        // Names with folders are refused; a job folder that is itself a link is refused.
        assert!(copy_into_folder(&src, &job, "../x.pdf").is_err());
        std::os::unix::fs::symlink(&job, d.join("linkjob")).unwrap();
        assert!(copy_into_folder(&src, &d.join("linkjob"), "y.pdf").is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn open_only_plain_files_inside_the_job() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("open");
        let job = d.join("job");
        let cj = job.canonicalize().unwrap();
        std::fs::write(job.join("a.pdf"), b"x").unwrap();
        std::fs::write(job.join("report.command"), b"#!/bin/sh\necho hi").unwrap();
        std::fs::write(job.join("run"), b"#!/bin/sh").unwrap();
        std::fs::set_permissions(job.join("run"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(job.join("Thing.app/Contents")).unwrap();
        std::fs::create_dir_all(job.join("sub")).unwrap();
        std::fs::write(d.join("outside.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(d.join("outside.txt"), job.join("link.txt")).unwrap();
        let outside = d.join("outside.txt").to_string_lossy().into_owned();
        assert_eq!(open_action(&job, &[], Some("a.pdf"), false).unwrap(), OpenAction::Open(cj.join("a.pdf")));
        assert_eq!(open_action(&job, &[], Some("a.pdf"), true).unwrap(), OpenAction::Reveal(cj.join("a.pdf")));
        assert_eq!(open_action(&job, &[], None, false).unwrap(), OpenAction::Open(cj.clone()));
        for launcher in ["report.command", "run", "Thing.app", "sub"] {
            assert_eq!(open_action(&job, &[], Some(launcher), false).unwrap(), OpenAction::Reveal(cj.join(launcher)), "{launcher}");
        }
        // Outside the folder: never opened; revealed only if the job listed it.
        assert!(open_action(&job, &[], Some("../outside.txt"), false).is_err());
        assert!(open_action(&job, &[], Some(&outside), false).is_err());
        assert!(open_action(&job, &[], Some("link.txt"), false).is_err(), "a link out of the folder is outside");
        let co = d.join("outside.txt").canonicalize().unwrap();
        assert_eq!(open_action(&job, std::slice::from_ref(&outside), Some(&outside), false).unwrap(), OpenAction::Reveal(co.clone()));
        assert_eq!(open_action(&job, &[outside], Some("link.txt"), false).unwrap(), OpenAction::Reveal(co));
        assert!(open_action(&job, &["/System/Applications/Utilities/Terminal.app".into()], Some("/System/Applications/Utilities/Terminal.app"), false).map(|a| matches!(a, OpenAction::Reveal(_))).unwrap_or(true));
        for f in ["x.webloc", "x.inetloc", "x.fileloc", "x.workflow", "x.scpt", "x.terminal", "x.pkg", "x.sh", "x.mobileconfig"] {
            assert!(is_launcher(Path::new(f)), "{f}");
        }
        assert!(!is_launcher(&cj.join("a.pdf")));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn sanitises_titles() {
        assert_eq!(safe_title("Trip: Lisbon / Porto?"), "Trip Lisbon Porto");
        assert_eq!(safe_title("../../etc/passwd"), "etc passwd");
        assert_eq!(safe_title("   "), "Job");
        assert_eq!(safe_title("..."), "Job");
        assert_eq!(safe_title("a\nb\tc"), "a b c");
        assert_eq!(safe_title(".hidden"), "hidden");
        let long = "x".repeat(200);
        assert_eq!(safe_title(&long).chars().count(), 60);
        // Multi-byte characters are cut on char boundaries.
        let emoji = "é".repeat(100);
        assert_eq!(safe_title(&emoji).chars().count(), 60);
        assert_eq!(safe_title("Report <final> | v2"), "Report final v2");
    }

    #[test]
    fn unique_folders() {
        let root = std::env::temp_dir().join(format!("kite-agents-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let a = create_job_dir(&root, "2026-11-26", "Make PDF").unwrap();
        let b = create_job_dir(&root, "2026-11-26", "Make PDF").unwrap();
        assert_eq!(a.file_name().unwrap(), "2026-11-26 Make PDF");
        assert_eq!(b.file_name().unwrap(), "2026-11-26 Make PDF 2");
        assert!(job_memory_path(&a).exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
