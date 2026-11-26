//! Photo cards: real photos from the web, no image generation and no API keys.
//!
//! 1. Wikipedia's free API (lead image of the best-matching article): well under a second, and
//!    right for famous people, places, products, animals and landmarks.
//! 2. Otherwise Codex web search (ChatGPT sign-in; the Responses API's web search on Route B): a
//!    small toolless thread searches and replies with direct image links it saw, ~10–20 s.
//!
//! Every link is downloaded and checked (http(s), public host, real image bytes, size limits)
//! before it reaches the screen; a link the model made up simply fails the check.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use codex_rpc::{ThreadOptions, TurnEvent, TurnOptions, WarmPool, WebSearch, text_input};
use serde_json::{Value, json};

use crate::core::Core;
use crate::settings::Route;

pub const FINDER: &str = "You find real photos on the web. Search the web for the user's query (open a page if you need to). \
Reply with up to 4 direct image file links you actually saw in the results or pages, best first, one per line, and nothing else. \
Prefer large, clear photos from Wikimedia, official sites and news sites. Never invent or guess a link. If you found none, reply NONE.";

const MAX_BYTES: usize = 12 * 1024 * 1024;
const MIN_BYTES: usize = 6 * 1024;
const UA: &str = "Kite/0.1 (personal screen buddy; photo cards)";

pub fn dir() -> PathBuf {
    crate::settings::dir().join("photos")
}

/// Thread options for the photo finder pool (web search on, nothing else).
pub fn finder_options(cwd: PathBuf, model: &str, mcp_off: Vec<String>) -> ThreadOptions {
    let mut o = ThreadOptions::toolless(cwd);
    o.base_instructions = Some(FINDER.into());
    o.model = Some(model.into());
    o.web_search = WebSearch::Live;
    o.ephemeral = true;
    o.disable_mcp = mcp_off;
    o
}

#[derive(Debug, Clone)]
pub struct Found {
    pub path: PathBuf,
    pub source: String,
    pub via: &'static str,
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(UA)
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::limited(4))
        .build()
        .unwrap_or_default()
}

/// Find a photo for `query`, trying Wikipedia first, then web search.
pub async fn find(core: &Arc<Core>, query: &str) -> anyhow::Result<Found> {
    find_with(core, query, false).await
}

/// `web_only` skips the cache and Wikipedia (debug socket timing).
pub async fn find_with(core: &Arc<Core>, query: &str, web_only: bool) -> anyhow::Result<Found> {
    let key = cache_key(query);
    if let Some(hit) = cached(&key).filter(|_| !web_only) {
        return Ok(Found { path: hit, source: "cache".into(), via: "cache" });
    }
    let client = http();
    let t0 = Instant::now();
    match if web_only { Ok(None) } else { wikipedia(&client, query).await } {
        Ok(Some(url)) => match download(&client, &url, &key).await {
            Ok(path) => {
                tracing::info!("photo {query:?}: wikipedia in {:?}", t0.elapsed());
                return Ok(Found { path, source: url, via: "wikipedia" });
            }
            Err(e) => tracing::debug!("wikipedia image {url}: {e:#}"),
        },
        Ok(None) => {}
        Err(e) => tracing::debug!("wikipedia {query:?}: {e:#}"),
    }
    let links = match core.settings().route {
        Route::Codex => codex_links(core, query).await?,
        Route::ApiKey => api_links(core, query).await?,
    };
    tracing::info!("photo {query:?}: {} links from web search in {:?}", links.len(), t0.elapsed());
    for url in links {
        match download(&client, &url, &key).await {
            Ok(path) => return Ok(Found { path, source: url, via: "web" }),
            Err(e) => tracing::debug!("photo link {url}: {e:#}"),
        }
    }
    anyhow::bail!("no usable photo found")
}

/// A photo from the best-matching Wikipedia article: its lead image, or (when that's a logo or
/// diagram) the article's first real photo.
async fn wikipedia(client: &reqwest::Client, query: &str) -> anyhow::Result<Option<String>> {
    let resp = client
        .get("https://en.wikipedia.org/w/api.php")
        .query(&[
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("generator", "search"),
            ("gsrsearch", query),
            ("gsrlimit", "3"),
            ("prop", "pageimages"),
            ("piprop", "thumbnail"),
            ("pithumbsize", "900"),
            ("pilicense", "any"),
        ])
        .timeout(Duration::from_secs(4))
        .send()
        .await?;
    let v: Value = resp.json().await?;
    let mut pages: Vec<&Value> = v.pointer("/query/pages").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
    pages.sort_by_key(|p| p.get("index").and_then(Value::as_i64).unwrap_or(99));
    // An exact title match wins ("Faker (gamer)"); otherwise only the top hit, since a
    // lower-ranked article's picture is usually of something else.
    let q = query.trim().to_lowercase();
    let title_of = |p: &Value| p.get("title").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let page = pages
        .iter()
        .find(|p| {
            let t = title_of(p);
            t == q || t.split(" (").next() == Some(q.as_str())
        })
        .or_else(|| pages.first().filter(|p| related(&q, &title_of(p))))
        .copied();
    let Some(page) = page else { return Ok(None) };
    if let Some(src) = page.pointer("/thumbnail/source").and_then(Value::as_str) {
        if is_photo_url(src) {
            return Ok(Some(src.to_owned()));
        }
    }
    let title = page.get("title").and_then(Value::as_str).unwrap_or("").replace(' ', "_");
    if title.is_empty() {
        return Ok(None);
    }
    let mut url = reqwest::Url::parse("https://en.wikipedia.org/api/rest_v1/page/media-list/")?;
    url.path_segments_mut().map_err(|_| anyhow::anyhow!("bad url"))?.pop_if_empty().push(&title);
    let m: Value = client.get(url).timeout(Duration::from_secs(4)).send().await?.json().await?;
    let items = m.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let best = |it: &Value| -> Option<String> {
        let set = it.get("srcset").and_then(Value::as_array)?;
        let src = set.last().or(set.first())?.get("src").and_then(Value::as_str)?;
        let src = if src.starts_with("//") { format!("https:{src}") } else { src.to_owned() };
        is_photo_url(&src).then_some(src)
    };
    let photos: Vec<&Value> = items.iter().filter(|it| it.get("type").and_then(Value::as_str) == Some("image")).collect();
    Ok(photos
        .iter()
        .find(|it| it.get("leadImage").and_then(Value::as_bool) == Some(true))
        .and_then(|it| best(it))
        .or_else(|| photos.iter().find_map(|it| best(it))))
}

/// The article title must share a real word with the query ("Keychron Q1" must not settle for
/// "Keyboard construction"); otherwise we fall through to web search.
fn related(query: &str, title: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3 && !matches!(*w, "the" | "and" | "for" | "with" | "from")).map(str::to_owned).collect()
    };
    let q = words(query);
    words(title).iter().any(|w| q.contains(w))
}

/// Skip logos, icons, maps and diagrams (SVG renders) — we want photographs.
fn is_photo_url(u: &str) -> bool {
    let l = u.to_lowercase();
    !(l.contains(".svg") || l.contains("logo") || l.contains("icon") || l.contains("flag_of") || l.contains("map"))
}

/// Route A: a warm toolless Codex thread with live web search replies with image links.
async fn codex_links(core: &Arc<Core>, query: &str) -> anyhow::Result<Vec<String>> {
    let codex = core.ensure_codex().await?;
    let pool: Arc<WarmPool> = codex.photo_pool.clone();
    let w = pool.take().await?;
    let opts = TurnOptions { model: Some(core.settings().routing.research.model.clone()), effort: Some("low".into()), service_tier: None };
    let mut st = codex.client.start_turn(&w.id, vec![text_input(query)], &opts).await?;
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, st.next()).await {
        match ev {
            TurnEvent::Delta { text: d, .. } => text.push_str(&d),
            TurnEvent::Completed { .. } => break,
            _ => {}
        }
    }
    pool.fill_in_background();
    Ok(extract_links(&text))
}

/// Route B: the Responses API with web search, same instructions.
async fn api_links(core: &Arc<Core>, query: &str) -> anyhow::Result<Vec<String>> {
    let s = core.settings();
    if s.openai_api_key.is_empty() {
        anyhow::bail!("no API key");
    }
    let api = openai_api::OpenAi::new(s.openai_api_key.clone());
    let req = openai_api::BrainRequest {
        model: s.routing.research.model.clone(),
        effort: Some("low".into()),
        instructions: FINDER.into(),
        text: query.into(),
        image: None,
        previous_response_id: None,
        web_search: true,
    };
    let mut rx = api.stream_brain(&req).await?;
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        match ev {
            openai_api::StreamEvent::Delta(d) => text.push_str(&d),
            openai_api::StreamEvent::Done { .. } => break,
            openai_api::StreamEvent::Error(e) => anyhow::bail!(e),
        }
    }
    Ok(extract_links(&text))
}

/// Pull http(s) links out of the finder's reply (plain lines, markdown, or angle brackets).
pub fn extract_links(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '"' | '\'' | '[' | ']')) {
        let t = raw.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | '*' | '`'));
        if (t.starts_with("https://") || t.starts_with("http://")) && t.len() < 2000 && !out.iter().any(|o| o == t) {
            out.push(t.to_owned());
        }
        if out.len() >= 6 {
            break;
        }
    }
    out
}

/// Only fetch from public hosts (no localhost / private / link-local addresses).
pub fn allowed_url(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.to_ascii_lowercase();
            !(d == "localhost" || d.ends_with(".local") || d.ends_with(".localhost") || d.ends_with(".internal"))
        }
        Some(url::Host::Ipv4(ip)) => !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast()),
        Some(url::Host::Ipv6(ip)) => !(ip.is_loopback() || ip.is_unspecified() || (ip.segments()[0] & 0xfe00) == 0xfc00 || (ip.segments()[0] & 0xffc0) == 0xfe80),
        None => false,
    }
}

/// Image type from the file's first bytes (we never trust the server's content type alone).
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("gif")
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("webp")
    } else if b.len() > 12 && &b[4..8] == b"ftyp" && (&b[8..12] == b"avif" || &b[8..12] == b"avis") {
        Some("avif")
    } else {
        None
    }
}

async fn download(client: &reqwest::Client, url: &str, key: &str) -> anyhow::Result<PathBuf> {
    if !allowed_url(url) {
        anyhow::bail!("blocked url");
    }
    let mut resp = client.get(url).header("Accept", "image/avif,image/webp,image/png,image/jpeg,image/*;q=0.8").send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {}", resp.status());
    }
    if !allowed_url(resp.url().as_str()) {
        anyhow::bail!("redirected to a blocked url");
    }
    if resp.content_length().is_some_and(|n| n as usize > MAX_BYTES) {
        anyhow::bail!("too large");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_BYTES {
            anyhow::bail!("too large");
        }
    }
    if bytes.len() < MIN_BYTES {
        anyhow::bail!("too small to be a photo");
    }
    let ext = sniff(&bytes).ok_or_else(|| anyhow::anyhow!("not an image"))?;
    std::fs::create_dir_all(dir())?;
    let path = dir().join(format!("{key}.{ext}"));
    std::fs::write(&path, &bytes)?;
    Ok(path)
}

fn cache_key(query: &str) -> String {
    // FNV-1a over the normalized query.
    let norm = query.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in norm.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn cached(key: &str) -> Option<PathBuf> {
    ["jpg", "png", "gif", "webp", "avif"].iter().map(|e| dir().join(format!("{key}.{e}"))).find(|p| p.exists())
}

/// Keep the cache small: drop photos older than a week (runs at startup).
pub fn prune() {
    let Ok(rd) = std::fs::read_dir(dir()) else { return };
    for e in rd.flatten() {
        if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(7 * 86_400)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Start finding a photo for a `photo` op; the overlay shows a placeholder until we report back.
pub fn start(core: &Arc<Core>, op: &Value) {
    let core = core.clone();
    let id = op["id"].as_str().unwrap_or("photo").to_owned();
    let query = op["query"].as_str().unwrap_or("").trim().to_owned();
    tokio::spawn(async move {
        if query.is_empty() {
            core.emit(json!({"type": "photo_failed", "id": id}));
            return;
        }
        let t0 = Instant::now();
        match find(&core, &query).await {
            Ok(f) => {
                let host = reqwest::Url::parse(&f.source).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_owned())).unwrap_or_default();
                core.emit(json!({"type": "photo_ready", "id": id, "path": f.path, "source": host, "via": f.via, "ms": t0.elapsed().as_millis() as u64}));
            }
            Err(e) => {
                tracing::warn!("photo {query:?}: {e:#}");
                core.emit(json!({"type": "photo_failed", "id": id}));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        let t = "1. https://upload.wikimedia.org/a/b.jpg\n- [x](https://ex.com/p.png).\n<https://ex.com/p.png>\nNONE";
        assert_eq!(extract_links(t), vec!["https://upload.wikimedia.org/a/b.jpg", "https://ex.com/p.png"]);
    }

    #[test]
    fn blocks_private_hosts() {
        assert!(allowed_url("https://upload.wikimedia.org/x.jpg"));
        assert!(!allowed_url("http://localhost:8080/x.jpg"));
        assert!(!allowed_url("http://192.168.1.4/x.jpg"));
        assert!(!allowed_url("http://127.0.0.1/x.jpg"));
        assert!(!allowed_url("http://[::1]/x.jpg"));
        assert!(!allowed_url("file:///etc/passwd"));
    }

    #[test]
    fn relevance() {
        assert!(related("tesla model 3", "tesla model 3"));
        assert!(related("red panda eating", "red panda"));
        assert!(!related("keychron q1", "keyboard construction"));
    }

    #[test]
    fn photo_urls() {
        assert!(!is_photo_url("https://thumb.wikimedia.org/x/Eiffel_Tower_logo.svg/960px-Eiffel_Tower_logo.svg.png"));
        assert!(is_photo_url("https://upload.wikimedia.org/wikipedia/commons/a/a3/Paris.jpg"));
    }

    #[test]
    fn sniffs() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nxxxx"), Some("png"));
        assert_eq!(sniff(b"<html>"), None);
    }
}
