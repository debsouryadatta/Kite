//! `read_document`: text of a file on disk (PDF, plain text/code, RTF/Word/ODT, HTML, xlsx),
//! capped, with a small (path, mtime, size) LRU cache.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{AnyThread, msg_send};
use objc2_app_kit::NSAttributedStringDocumentFormats;
use objc2_foundation::{NSAttributedString, NSDictionary, NSString, NSURL};
use serde::Serialize;

use crate::text::{html_to_text, take_chars, tidy};

/// Files bigger than this are never read.
pub const MAX_FILE_BYTES: u64 = 50 << 20;
/// Plain-text files above this are read only up to what we show (the total is then estimated).
const FULL_TEXT_READ_BYTES: u64 = 8 << 20;
/// Hard ceiling on extracted spreadsheet text, so a huge workbook can't stall a turn.
const XLSX_HARD_CAP: usize = 2_000_000;
const CACHE_SLOTS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocKind {
    Pdf,
    Text,
    Markdown,
    Code,
    Csv,
    Json,
    Rtf,
    Word,
    OpenDocument,
    Html,
    Spreadsheet,
}

impl DocKind {
    pub fn label(self) -> &'static str {
        match self {
            DocKind::Pdf => "PDF",
            DocKind::Text => "text",
            DocKind::Markdown => "Markdown",
            DocKind::Code => "code",
            DocKind::Csv => "CSV",
            DocKind::Json => "JSON",
            DocKind::Rtf => "RTF",
            DocKind::Word => "Word",
            DocKind::OpenDocument => "OpenDocument",
            DocKind::Html => "HTML",
            DocKind::Spreadsheet => "spreadsheet",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Doc {
    pub path: PathBuf,
    pub kind: DocKind,
    /// Characters in the whole document (see `estimated`).
    pub chars_total: usize,
    /// The first `max_chars` characters.
    pub text: String,
    /// Page count for PDFs.
    pub pages: Option<usize>,
    /// `chars_total` is an estimate (huge file: we stopped counting early).
    pub estimated: bool,
}

impl Doc {
    pub fn truncated(&self) -> bool {
        self.chars_total > self.text.chars().count()
    }
}

/// Why a document couldn't be read. Returned inside `anyhow::Error`; use `downcast_ref`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// macOS privacy (TCC) or file permissions: Kite needs folder access (Desktop/Documents/Downloads/iCloud).
    AccessDenied,
    NotFound,
    TooLarge(u64),
    /// Pages/Numbers/Keynote, images, binaries, folders…
    Unsupported(String),
    /// Looks like a credential file (.env, keys…); never read.
    Sensitive,
    /// Password-protected PDF.
    Locked,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::AccessDenied => write!(f, "no permission to read it (macOS folder access not granted)"),
            ReadError::NotFound => write!(f, "file not found"),
            ReadError::TooLarge(n) => write!(f, "file too large ({} MB)", n >> 20),
            ReadError::Unsupported(what) => write!(f, "can't read {what} files"),
            ReadError::Sensitive => write!(f, "looks like a credentials file, not read"),
            ReadError::Locked => write!(f, "password-protected PDF"),
        }
    }
}

impl std::error::Error for ReadError {}

fn io_err(e: std::io::Error) -> anyhow::Error {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => ReadError::AccessDenied.into(),
        std::io::ErrorKind::NotFound => ReadError::NotFound.into(),
        _ => anyhow!(e),
    }
}

enum Reader {
    Pdf,
    Plain(DocKind),
    Attributed(DocKind, AttrType),
    Html,
    Xlsx,
}

#[derive(Clone, Copy)]
enum AttrType {
    Rtf,
    Rtfd,
    Doc,
    Docx,
    Odt,
}

const CODE_EXT: &[&str] = &[
    "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "swift", "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "m", "mm",
    "go", "java", "kt", "kts", "rb", "php", "sh", "bash", "zsh", "fish", "sql", "css", "scss", "sass", "less", "lua",
    "r", "scala", "cs", "fs", "dart", "vue", "svelte", "zig", "hs", "ex", "exs", "erl", "el", "clj", "pl", "pm",
    "gradle", "cmake", "mk", "proto", "graphql", "gql", "tf", "nix", "jl", "ml", "elm", "groovy", "ps1", "bat",
    "vim", "asm", "s", "sol", "astro", "ipynb",
];
const TEXT_EXT: &[&str] = &[
    "txt", "text", "log", "rst", "org", "tex", "bib", "srt", "vtt", "ini", "cfg", "conf", "toml", "yaml", "yml",
    "xml", "plist", "properties", "gitignore", "editorconfig", "lock", "diff", "patch", "strings", "csv_", "nfo",
];
// ".key" is handled separately: Keynote decks share the extension with PEM keys.
const SECRET_EXT: &[&str] = &["pem", "p12", "pfx", "keychain", "keychain-db", "kdbx", "gpg", "asc", "jks", "ppk"];
const SECRET_NAMES: &[&str] = &[
    ".netrc", ".npmrc", ".pypirc", ".pgpass", ".git-credentials", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519",
    "credentials", ".htpasswd", "auth.json",
];
const SECRET_DIRS: &[&str] = &[".ssh", ".gnupg", ".aws", ".kube", ".docker", "Keychains"];

fn is_sensitive(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    name == ".env"
        || name.starts_with(".env.")
        || SECRET_NAMES.contains(&name.as_str())
        || SECRET_EXT.contains(&ext.as_str())
        || path.components().any(|c| SECRET_DIRS.iter().any(|d| c.as_os_str() == *d))
}

fn reader_for(path: &Path, is_dir: bool) -> Result<Reader, ReadError> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let r = match ext.as_str() {
        "pdf" => Reader::Pdf,
        "md" | "markdown" | "mdx" | "mdown" => Reader::Plain(DocKind::Markdown),
        "csv" | "tsv" => Reader::Plain(DocKind::Csv),
        "json" | "jsonl" | "ndjson" | "geojson" => Reader::Plain(DocKind::Json),
        "rtf" => Reader::Attributed(DocKind::Rtf, AttrType::Rtf),
        "rtfd" => Reader::Attributed(DocKind::Rtf, AttrType::Rtfd),
        "doc" => Reader::Attributed(DocKind::Word, AttrType::Doc),
        "docx" | "docm" => Reader::Attributed(DocKind::Word, AttrType::Docx),
        "odt" => Reader::Attributed(DocKind::OpenDocument, AttrType::Odt),
        "html" | "htm" | "xhtml" => Reader::Html,
        "xlsx" | "xlsm" => Reader::Xlsx,
        "pages" | "numbers" | "keynote" => return Err(ReadError::Unsupported("iWork".into())),
        e if CODE_EXT.contains(&e) => Reader::Plain(DocKind::Code),
        e if TEXT_EXT.contains(&e) => Reader::Plain(DocKind::Text),
        "" => {
            let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if matches!(name.as_str(), "makefile" | "dockerfile" | "gemfile" | "rakefile" | "procfile" | "justfile") {
                Reader::Plain(DocKind::Code)
            } else {
                Reader::Plain(DocKind::Text) // sniffed below: binaries are refused
            }
        }
        e => return Err(ReadError::Unsupported(format!(".{e}"))),
    };
    if is_dir && !matches!(r, Reader::Attributed(_, AttrType::Rtfd)) {
        return Err(ReadError::Unsupported("folder".into()));
    }
    Ok(r)
}

struct Extracted {
    text: String,
    total: usize,
    pages: Option<usize>,
    estimated: bool,
}

// ---- Cache ---------------------------------------------------------------------------------

struct Slot {
    path: PathBuf,
    mtime: Option<SystemTime>,
    len: u64,
    read_cap: usize,
    doc: Doc,
}

static CACHE: Mutex<Vec<Slot>> = Mutex::new(Vec::new());

fn cached(path: &Path, mtime: Option<SystemTime>, len: u64, max: usize) -> Option<Doc> {
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let i = c.iter().position(|s| s.path == path && s.mtime == mtime && s.len == len)?;
    let s = &c[i];
    let complete = !s.doc.truncated();
    if max > s.read_cap && !complete {
        return None;
    }
    let mut doc = s.doc.clone();
    doc.text = take_chars(&doc.text, max).0.to_string();
    let slot = c.remove(i);
    c.push(slot); // most recent last
    Some(doc)
}

fn store(path: &Path, mtime: Option<SystemTime>, len: u64, max: usize, doc: &Doc) {
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.retain(|s| s.path != path);
    if c.len() >= CACHE_SLOTS {
        c.remove(0);
    }
    c.push(Slot { path: path.to_path_buf(), mtime, len, read_cap: max, doc: doc.clone() });
}

/// Drop every cached document (tests, or when the user revokes access).
pub fn clear_cache() {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

// ---- Entry point ----------------------------------------------------------------------------

/// Text of the document at `path`, at most `max_chars` characters; `chars_total` is the whole
/// document's length. Sync and potentially slow on a cold cache (big PDFs/Word files): call it
/// from a blocking thread.
pub fn read_document(path: &Path, max_chars: usize) -> Result<Doc> {
    read_document_until(path, max_chars, Instant::now() + Duration::from_millis(150))
}

/// Like `read_document`; past `count_until` we stop counting PDF pages and estimate the total.
pub(crate) fn read_document_until(path: &Path, max_chars: usize, count_until: Instant) -> Result<Doc> {
    if is_sensitive(path) {
        return Err(ReadError::Sensitive.into());
    }
    let meta = std::fs::metadata(path).map_err(io_err)?;
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("key")) {
        // A Keynote deck is a package folder or a zip; anything else is probably a private key.
        let zip = meta.is_dir() || starts_with(path, b"PK\x03\x04");
        return Err(if zip { ReadError::Unsupported("Keynote".into()) } else { ReadError::Sensitive }.into());
    }
    let reader = reader_for(path, meta.is_dir())?;
    let len = if meta.is_dir() {
        std::fs::metadata(path.join("TXT.rtf")).map(|m| m.len()).unwrap_or(0)
    } else {
        meta.len()
    };
    if len > MAX_FILE_BYTES {
        return Err(ReadError::TooLarge(len).into());
    }
    let mtime = meta.modified().ok();
    if let Some(doc) = cached(path, mtime, len, max_chars) {
        return Ok(doc);
    }
    // Probe readability ourselves first so a TCC denial maps to AccessDenied, not a vague
    // framework error.
    if !meta.is_dir() {
        std::fs::File::open(path).map_err(io_err)?;
    }
    let (kind, ex) = match reader {
        Reader::Pdf => (DocKind::Pdf, read_pdf(path, max_chars, count_until)?),
        Reader::Plain(kind) => (kind, read_plain(path, len, max_chars)?),
        Reader::Attributed(kind, t) => (kind, whole(tidy(&read_attributed(path, t)?))),
        Reader::Html => {
            let bytes = std::fs::read(path).map_err(io_err)?;
            (DocKind::Html, whole(html_to_text(&decode_bytes(&bytes))))
        }
        Reader::Xlsx => {
            let bytes = std::fs::read(path).map_err(io_err)?;
            let cap = max_chars.saturating_mul(20).clamp(200_000, XLSX_HARD_CAP);
            let (text, complete) = crate::xlsx::xlsx_text(&bytes, cap)?;
            let mut ex = whole(text);
            if !complete {
                ex.estimated = true;
            }
            (DocKind::Spreadsheet, ex)
        }
    };
    let doc = Doc {
        path: path.to_path_buf(),
        kind,
        chars_total: ex.total,
        text: take_chars(&ex.text, max_chars).0.to_string(),
        pages: ex.pages,
        estimated: ex.estimated,
    };
    store(path, mtime, len, max_chars, &doc);
    Ok(doc)
}

fn starts_with(path: &Path, magic: &[u8]) -> bool {
    let mut buf = vec![0u8; magic.len()];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut buf)).is_ok() && buf == magic
}

fn whole(text: String) -> Extracted {
    let total = text.chars().count();
    Extracted { text, total, pages: None, estimated: false }
}

/// UTF-8 (lossy) with BOM handling; UTF-16 by BOM.
fn decode_bytes(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let utf16 = |rest: &[u8], le: bool| {
        let (pairs, _odd) = rest.as_chunks::<2>();
        let units: Vec<u16> =
            pairs.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) }).collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    String::from_utf8_lossy(b).into_owned()
}

fn looks_binary(b: &[u8]) -> bool {
    let head = &b[..b.len().min(8192)];
    let utf16_bom = head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]);
    !utf16_bom && head.contains(&0)
}

fn read_plain(path: &Path, len: u64, max: usize) -> Result<Extracted> {
    let mut f = std::fs::File::open(path).map_err(io_err)?;
    let full = len <= FULL_TEXT_READ_BYTES;
    let want = if full { len } else { (max as u64).saturating_mul(4).saturating_add(16).min(len) };
    let mut bytes = Vec::with_capacity(want as usize);
    f.by_ref().take(want).read_to_end(&mut bytes).map_err(io_err)?;
    if looks_binary(&bytes) {
        return Err(ReadError::Unsupported("binary".into()).into());
    }
    let mut text = decode_bytes(&bytes);
    if full {
        return Ok(whole(text));
    }
    // Partial read: drop a replacement char from a code point cut at the end.
    while text.ends_with('\u{FFFD}') {
        text.pop();
    }
    let seen = text.chars().count().max(1);
    let total = ((len as f64) * (seen as f64) / (bytes.len().max(1) as f64)) as usize;
    Ok(Extracted { text, total, pages: None, estimated: true })
}

// ---- PDF (PDFKit through the ObjC runtime) --------------------------------------------------

#[link(name = "PDFKit", kind = "framework")]
unsafe extern "C" {
    static PDFDocumentDidUnlockNotification: *const std::ffi::c_void;
}

fn pdfkit_class() -> Option<&'static AnyClass> {
    // Touch a PDFKit symbol so the linker keeps the framework (the class is looked up at runtime).
    let _ = std::hint::black_box(&raw const PDFDocumentDidUnlockNotification);
    AnyClass::get(c"PDFDocument")
}

fn read_pdf(path: &Path, max: usize, count_until: Instant) -> Result<Extracted> {
    let cls = pdfkit_class().ok_or_else(|| anyhow!("PDFKit unavailable"))?;
    let path_s = path.to_str().ok_or_else(|| anyhow!("path is not UTF-8"))?;
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path_s));
        let alloc: Allocated<AnyObject> = unsafe { msg_send![cls, alloc] };
        let doc: Option<Retained<AnyObject>> = unsafe { msg_send![alloc, initWithURL: &*url] };
        let doc = doc.ok_or_else(|| anyhow!("couldn't open the PDF"))?;
        let locked: bool = unsafe { msg_send![&*doc, isLocked] };
        if locked {
            return Err(ReadError::Locked.into());
        }
        let n: usize = unsafe { msg_send![&*doc, pageCount] };
        let mut text = String::new();
        let mut text_chars = 0usize;
        let mut total = 0usize;
        let mut counted = 0usize;
        for i in 0..n {
            if text_chars >= max && Instant::now() >= count_until {
                break;
            }
            let page_text = autoreleasepool(|_| {
                let page: Option<Retained<AnyObject>> = unsafe { msg_send![&*doc, pageAtIndex: i] };
                let s: Option<Retained<NSString>> = page.and_then(|p| unsafe { msg_send![&*p, string] });
                s.map(|s| tidy(&s.to_string())).unwrap_or_default()
            });
            counted = i + 1;
            let c = page_text.chars().count();
            if c == 0 {
                continue;
            }
            let sep = if text_chars > 0 || total > 0 { 2 } else { 0 };
            total += c + sep;
            if text_chars < max {
                if sep > 0 {
                    text.push_str("\n\n");
                }
                text.push_str(&page_text);
                text_chars += c + sep;
            }
        }
        let estimated = counted < n;
        if estimated && counted > 0 {
            total = ((total as f64) * (n as f64) / (counted as f64)) as usize;
        }
        Ok(Extracted { text, total, pages: Some(n), estimated })
    })
}

// ---- RTF / Word / ODT (NSAttributedString importers; never HTML, which needs the main thread) ----

fn read_attributed(path: &Path, t: AttrType) -> Result<String> {
    let path_s = path.to_str().ok_or_else(|| anyhow!("path is not UTF-8"))?;
    autoreleasepool(|_| {
        let doc_type: &NSString = unsafe {
            match t {
                AttrType::Rtf => objc2_app_kit::NSRTFTextDocumentType,
                AttrType::Rtfd => objc2_app_kit::NSRTFDTextDocumentType,
                AttrType::Doc => objc2_app_kit::NSDocFormatTextDocumentType,
                AttrType::Docx => objc2_app_kit::NSOfficeOpenXMLTextDocumentType,
                AttrType::Odt => objc2_app_kit::NSOpenDocumentTextDocumentType,
            }
        };
        let key: &NSString = unsafe { objc2_app_kit::NSDocumentTypeDocumentOption };
        let val: &AnyObject = doc_type;
        let opts = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[val]);
        let url = NSURL::fileURLWithPath(&NSString::from_str(path_s));
        let s = unsafe {
            NSAttributedString::initWithURL_options_documentAttributes_error(NSAttributedString::alloc(), &url, &opts, None)
        }
        .map_err(|e| anyhow!("couldn't read the document: {}", e.localizedDescription()))?;
        Ok(s.string().to_string())
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mc-test-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A tiny valid one-page PDF with real text (Helvetica), xref offsets computed.
    pub fn make_pdf(lines: &[&str]) -> Vec<u8> {
        let mut content = String::from("BT /F1 12 Tf 72 720 Td 14 TL\n");
        for l in lines {
            content.push_str(&format!("({}) Tj T*\n", l.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")));
        }
        content.push_str("ET");
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, o).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", objs.len() + 1, xref).as_bytes());
        out
    }

    #[test]
    fn reads_plain_text_and_truncates() {
        let d = tmpdir("txt");
        let p = d.join("notes.txt");
        std::fs::write(&p, "héllo world, this is Kite.\nline two").unwrap();
        let doc = read_document(&p, 5).unwrap();
        assert_eq!(doc.kind, DocKind::Text);
        assert_eq!(doc.text, "héllo");
        assert_eq!(doc.chars_total, 35);
        assert!(doc.truncated());
        // From cache, with a bigger cap → re-read.
        let doc = read_document(&p, 1000).unwrap();
        assert_eq!(doc.text.chars().count(), 35);
        assert!(!doc.truncated());
        // Changing the file invalidates the cache (size changes).
        std::fs::write(&p, "changed").unwrap();
        assert_eq!(read_document(&p, 1000).unwrap().text, "changed");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_markdown_csv_json_code_utf16() {
        let d = tmpdir("kinds");
        let cases = [
            ("a.md", "# Title\n\nbody", DocKind::Markdown),
            ("b.csv", "name,qty\napple,3", DocKind::Csv),
            ("c.json", "{\"k\": 1}", DocKind::Json),
            ("d.rs", "fn main() {}\n", DocKind::Code),
            ("Makefile", "all:\n\techo hi", DocKind::Code),
        ];
        for (name, body, kind) in cases {
            let p = d.join(name);
            std::fs::write(&p, body).unwrap();
            let doc = read_document(&p, 100).unwrap();
            assert_eq!(doc.kind, kind, "{name}");
            assert_eq!(doc.text, body, "{name}");
        }
        let p = d.join("u16.txt");
        let mut b = vec![0xFF, 0xFE];
        for u in "hi ü".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        std::fs::write(&p, b).unwrap();
        assert_eq!(read_document(&p, 100).unwrap().text, "hi ü");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn refuses_binary_secret_iwork_big() {
        let d = tmpdir("refuse");
        let p = d.join("blob");
        std::fs::write(&p, [0u8, 1, 2, 3, 0, 0]).unwrap();
        let e = read_document(&p, 100).unwrap_err();
        assert!(matches!(e.downcast_ref::<ReadError>(), Some(ReadError::Unsupported(_))));
        let p = d.join(".env");
        std::fs::write(&p, "API_KEY=x").unwrap();
        assert_eq!(read_document(&p, 100).unwrap_err().downcast_ref::<ReadError>(), Some(&ReadError::Sensitive));
        let p = d.join("deck.key");
        std::fs::write(&p, "x").unwrap();
        assert_eq!(read_document(&p, 100).unwrap_err().downcast_ref::<ReadError>(), Some(&ReadError::Sensitive));
        let p = d.join("x.pages");
        std::fs::write(&p, "x").unwrap();
        assert!(matches!(read_document(&p, 100).unwrap_err().downcast_ref::<ReadError>(), Some(ReadError::Unsupported(_))));
        let p = d.join("missing.txt");
        assert_eq!(read_document(&p, 100).unwrap_err().downcast_ref::<ReadError>(), Some(&ReadError::NotFound));
        let p = d.join("big.txt");
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(matches!(read_document(&p, 100).unwrap_err().downcast_ref::<ReadError>(), Some(ReadError::TooLarge(_))));
        assert!(matches!(read_document(&d, 100).unwrap_err().downcast_ref::<ReadError>(), Some(ReadError::Unsupported(_))));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn large_text_is_partially_read_and_estimated() {
        let d = tmpdir("large");
        let p = d.join("big.log");
        let line = "0123456789abcdefghij\n";
        std::fs::write(&p, line.repeat(((FULL_TEXT_READ_BYTES as usize) / line.len()) + 10)).unwrap();
        let doc = read_document(&p, 100).unwrap();
        assert!(doc.estimated);
        assert_eq!(doc.text.chars().count(), 100);
        let real = std::fs::metadata(&p).unwrap().len() as usize;
        assert!(doc.chars_total.abs_diff(real) < real / 100, "{} vs {}", doc.chars_total, real);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_rtf() {
        let d = tmpdir("rtf");
        let p = d.join("memo.rtf");
        std::fs::write(&p, r"{\rtf1\ansi{\fonttbl\f0 Helvetica;}\f0\pard Hello \b bold\b0  world.\par Second line.}").unwrap();
        let doc = read_document(&p, 1000).unwrap();
        assert_eq!(doc.kind, DocKind::Rtf);
        assert!(doc.text.contains("Hello bold world."), "{:?}", doc.text);
        assert!(doc.text.contains("Second line."));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_docx() {
        let d = tmpdir("docx");
        let p = d.join("letter.docx");
        let zip = crate::xlsx::tests::make_zip(&[
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
            ),
            (
                "word/document.xml",
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Dear Kite,</w:t></w:r></w:p><w:p><w:r><w:t>This is a Word file.</w:t></w:r></w:p></w:body></w:document>"#,
            ),
        ]);
        std::fs::write(&p, zip).unwrap();
        let doc = read_document(&p, 1000).unwrap();
        assert_eq!(doc.kind, DocKind::Word);
        assert!(doc.text.contains("Dear Kite,") && doc.text.contains("This is a Word file."), "{:?}", doc.text);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_html() {
        let d = tmpdir("html");
        let p = d.join("page.html");
        std::fs::write(&p, "<html><head><script>alert(1)</script></head><body><h1>Hi</h1><p>Para &amp; more</p></body></html>").unwrap();
        let doc = read_document(&p, 1000).unwrap();
        assert_eq!(doc.kind, DocKind::Html);
        assert_eq!(doc.text, "Hi\nPara & more");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_xlsx_file() {
        let d = tmpdir("xlsx");
        let p = d.join("budget.xlsx");
        std::fs::write(&p, crate::xlsx::tests::sample_xlsx()).unwrap();
        let doc = read_document(&p, 1000).unwrap();
        assert_eq!(doc.kind, DocKind::Spreadsheet);
        assert!(doc.text.starts_with("Sheet: Budget\nItem\tCost & tax\n"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_pdf() {
        let d = tmpdir("pdf");
        let p = d.join("report.pdf");
        std::fs::write(&p, make_pdf(&["Quarterly report for Kite", "Revenue grew a lot"])).unwrap();
        let doc = read_document(&p, 1000).unwrap();
        assert_eq!(doc.kind, DocKind::Pdf);
        assert_eq!(doc.pages, Some(1));
        assert!(doc.text.contains("Quarterly report for Kite"), "{:?}", doc.text);
        assert!(doc.text.contains("Revenue grew a lot"));
        assert!(!doc.estimated);
        let short = read_document(&p, 9).unwrap();
        assert_eq!(short.text.chars().count(), 9);
        assert_eq!(short.chars_total, doc.chars_total);
        // Not a PDF inside → error, no panic.
        let bad = d.join("bad.pdf");
        std::fs::write(&bad, b"not a pdf").unwrap();
        assert!(read_document(&bad, 100).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
