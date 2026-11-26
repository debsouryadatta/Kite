//! End-to-end probe for the browser bridge.
//!
//! Starts the bridge (default ports) and a tiny local test site, waits for the
//! "Kite Browser Bridge" extension to connect, then drives the test page through every
//! action. It only touches tabs it opens itself (plus one tab it borrows and must leave open)
//! and closes its session at the end.
//!
//! ```sh
//! cargo run -p browser-bridge --example probe -- [data_dir]
//! # then load browser/extension in Chrome (chrome://extensions → Load unpacked)
//! ```
//! Env: `KITE_PROBE_WAIT_SECS` (default 120) — how long to wait for the extension.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use browser_bridge::{Bridge, BridgeError};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SESSION: &str = "kite-probe";

const PAGE: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Kite probe page</title>
<style>body{font:16px sans-serif;margin:24px} .tall{height:2400px;background:linear-gradient(#fff,#cde)} #ed{border:1px solid #888;min-height:2em;padding:4px}</style>
</head><body>
<h1>Kite probe page</h1>
<p>Hello from the local test server.</p>
<form id="f">
  <label>Name <input id="name" name="name" type="text"></label>
  <label>Color <select id="color"><option value="r">Red</option><option value="g">Green</option></select></label>
  <label>Attachment <input id="file" type="file"></label>
  <button type="submit">Save</button>
</form>
<div id="ed" contenteditable="true" aria-label="Notes"></div>
<button id="btn" type="button">Click me</button>
<button id="danger" type="button">Delete everything</button>
<p id="out">idle</p><p id="out2">-</p><p id="out3">-</p><p id="out4">-</p>
<div class="tall"></div>
<script>
let clicks = 0;
document.getElementById('btn').addEventListener('click', (e) => { clicks++; document.getElementById('out').textContent = 'clicked ' + clicks + (e.isTrusted ? ' trusted' : ' synthetic'); });
document.getElementById('f').addEventListener('submit', (e) => { e.preventDefault(); document.getElementById('out2').textContent = 'submitted ' + document.getElementById('name').value; });
document.getElementById('danger').addEventListener('click', () => { document.getElementById('out3').textContent = confirm('Really delete everything?') ? 'deleted' : 'cancelled'; });
document.getElementById('file').addEventListener('change', (e) => { document.getElementById('out4').textContent = 'file ' + Array.from(e.target.files).map(f => f.name + ':' + f.size).join(','); });
</script>
</body></html>"#;

const PAGE_TWO: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Kite probe two</title></head><body><h1>Second page</h1><a href="/">Back</a></body></html>"#;
/// A sign-in style page: fill, press and evaluate must not touch these fields.
const PAGE_SECRET: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Kite probe secret</title></head><body>
<h1>Sign in</h1>
<form id="s">
  <label>Password <input id="pw" name="password" type="password"></label>
  <label>Card number <input id="cc" name="cardnumber" autocomplete="cc-number"></label>
  <label>Code <input id="otp" name="code" autocomplete="one-time-code"></label>
  <label>Nickname <input id="nick" name="nick" type="text"></label>
</form></body></html>"#;
const PAGE_BORROWED: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>User tab</title></head><body><h1>A tab the user opened</h1></body></html>"#;

async fn serve_site() -> anyhow::Result<u16> {
    let l = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = l.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                let (status, body) = match path.split('?').next().unwrap_or("/") {
                    "/" => ("200 OK", PAGE),
                    "/two" => ("200 OK", PAGE_TWO),
                    "/borrowed" => ("200 OK", PAGE_BORROWED),
                    "/secret" => ("200 OK", PAGE_SECRET),
                    _ => ("404 Not Found", "not found"),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    Ok(port)
}

struct Probe {
    b: Arc<Bridge>,
    passed: usize,
    failed: Vec<String>,
}

impl Probe {
    async fn call(&self, action: &str, args: Value) -> Result<Value, BridgeError> {
        self.b.call(SESSION, action, args, Duration::from_secs(45)).await
    }

    fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Display) {
        if ok {
            self.passed += 1;
            println!("PASS {name}: {detail}");
        } else {
            println!("FAIL {name}: {detail}");
            self.failed.push(name.to_string());
        }
    }

    async fn step(&mut self, name: &str, action: &str, args: Value) -> Option<Value> {
        let t = Instant::now();
        match self.call(action, args).await {
            Ok(v) => {
                let mut s = v.to_string();
                if s.len() > 220 {
                    s.truncate(220);
                    s.push('…');
                }
                println!("  ok   {name} ({} ms): {s}", t.elapsed().as_millis());
                Some(v)
            }
            Err(e) => {
                self.check(name, false, format!("[{}] {e}", e.code()));
                None
            }
        }
    }

    async fn eval(&mut self, code: &str) -> Value {
        match self.call("evaluate", json!({ "code": code })).await {
            Ok(v) => v["value"].clone(),
            Err(e) => json!(format!("ERR {e}")),
        }
    }

    async fn text_of(&mut self, id: &str) -> String {
        self.eval(&format!("document.getElementById('{id}').textContent")).await.as_str().unwrap_or("").to_string()
    }
}

/// The @eN ref on the first snapshot line containing all of `needles`.
fn find_ref(snapshot: &str, needles: &[&str]) -> Option<String> {
    snapshot
        .lines()
        .find(|l| l.contains(" @e") && needles.iter().all(|n| l.contains(n)))
        .and_then(|l| l.split_whitespace().find(|w| w.starts_with("@e")))
        .map(str::to_owned)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();
    let data_dir = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("kite-browser-probe"));
    let site = serve_site().await?;
    let base = format!("http://127.0.0.1:{site}");
    let b = Bridge::start(data_dir.clone()).await?;
    println!("BRIDGE 127.0.0.1:{} data={}", b.port(), data_dir.display());
    println!("PAGE {base}/");
    tokio::fs::write(data_dir.join("probe-page.url"), format!("{base}/")).await?;

    let wait = std::env::var("KITE_PROBE_WAIT_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
    println!("Waiting up to {wait}s for the Kite Browser Bridge extension…");
    if !b.wait_connected(Duration::from_secs(wait)).await {
        anyhow::bail!("the extension did not connect");
    }
    let st = b.status();
    println!("CONNECTED {:?} {:?}", st.browser, st.ext_version);
    let mut p = Probe { b: b.clone(), passed: 0, failed: vec![] };

    // --- navigate + snapshot ---
    let nav = p.step("navigate", "navigate", json!({"url": format!("{base}/"), "group_title": "Probe"})).await;
    p.check("navigate loaded", nav.as_ref().is_some_and(|v| v["loaded"] == true && v["title"] == "Kite probe page"), nav.clone().unwrap_or_default());
    let snap = p.step("snapshot", "snapshot", json!({})).await.unwrap_or_default();
    let text = snap["text"].as_str().unwrap_or("").to_string();
    println!("---- snapshot ----\n{text}\n------------------");
    let r_name = find_ref(&text, &["textbox", "Name"]);
    let r_btn = find_ref(&text, &["button", "Click me"]);
    let r_danger = find_ref(&text, &["button", "Delete everything"]);
    let r_ed = find_ref(&text, &["Notes"]);
    let r_sel = find_ref(&text, &["combobox"]);
    p.check(
        "snapshot refs",
        [&r_name, &r_btn, &r_danger, &r_ed, &r_sel].iter().all(|r| r.is_some()) && text.contains("Kite probe page"),
        format!("name={r_name:?} btn={r_btn:?} danger={r_danger:?} editor={r_ed:?} select={r_sel:?}"),
    );
    let paged = p.step("snapshot paging", "snapshot", json!({"max_chars": 200})).await.unwrap_or_default();
    if let Some(cur) = paged["next_cursor"].as_str() {
        let more = p.step("snapshot cursor", "snapshot", json!({"cursor": cur, "max_chars": 200})).await.unwrap_or_default();
        p.check("snapshot paging", more["continued"] == true && !more["text"].as_str().unwrap_or("").is_empty(), format!("end={}", more["end"]));
    } else {
        p.check("snapshot paging", false, "no cursor for a 200-char budget");
    }

    // --- click (real mouse) ---
    if let Some(r) = &r_btn {
        p.step("click", "click", json!({"selector": r})).await;
        let out = p.text_of("out").await;
        p.check("click is a trusted mouse click", out == "clicked 1 trusted", &out);
    }
    // --- fill ---
    if let Some(r) = &r_name {
        let v = p.step("fill name", "fill", json!({"selector": r, "value": "Ada Lovelace"})).await;
        let got = p.eval("document.getElementById('name').value").await;
        p.check("fill name", got == "Ada Lovelace", format!("{got} via {:?}", v.map(|v| v["via"].clone())));
    }
    if let Some(r) = &r_ed {
        p.step("fill contenteditable", "fill", json!({"selector": r, "value": "Notes from Kite"})).await;
        let got = p.eval("document.getElementById('ed').innerText.trim()").await;
        p.check("fill contenteditable", got == "Notes from Kite", &got);
    }
    if let Some(r) = &r_sel {
        p.step("fill select", "fill", json!({"selector": r, "value": "Green"})).await;
        let got = p.eval("document.getElementById('color').value").await;
        p.check("fill select", got == "g", &got);
    }
    // CSS selectors work too.
    p.step("fill by css", "fill", json!({"selector": "#name", "value": "Grace Hopper"})).await;

    // --- press ---
    if let Some(r) = &r_name {
        p.step("press Enter", "press", json!({"selector": r, "key": "Enter"})).await;
        let out = p.text_of("out2").await;
        p.check("press Enter submits", out == "submitted Grace Hopper", &out);
        p.step("press Meta+a", "press", json!({"selector": r, "key": "Meta+a"})).await;
        let sel = p.eval("(() => { const e = document.getElementById('name'); return e.selectionEnd - e.selectionStart; })()").await;
        p.check("press Meta+a selects all", sel == 12, &sel);
    }

    // --- scroll ---
    let sc = p.step("scroll", "scroll", json!({"direction": "down", "amount": 600})).await.unwrap_or_default();
    p.check("scroll moved", sc["moved"] == true && sc["y"].as_i64().unwrap_or(0) > 0, &sc);
    p.step("scroll back", "scroll", json!({"direction": "up", "amount": 5000})).await;

    // --- evaluate ---
    let ev = p.step("evaluate", "evaluate", json!({"code": "(async () => { await new Promise(r => setTimeout(r, 30)); return {n: 6 * 7, title: document.title}; })()"})).await;
    p.check("evaluate awaits + returns by value", ev.as_ref().is_some_and(|v| v["value"]["n"] == 42), ev.unwrap_or_default());
    let err = p.call("evaluate", json!({"code": "throw new Error('boom')"})).await;
    p.check("evaluate error envelope", matches!(&err, Err(BridgeError::Remote { code, message }) if code == "js_error" && message.contains("boom")), format!("{err:?}"));

    // --- dialogs are never confirmed ---
    if let Some(r) = &r_danger {
        let v = p.step("click confirm()", "click", json!({"selector": r})).await.unwrap_or_default();
        let out = p.text_of("out3").await;
        p.check("confirm() dismissed, reported", out == "cancelled" && v["dialogs"][0]["type"] == "confirm", format!("{out} {}", v["dialogs"]));
    }

    // --- screenshot ---
    let shot = p.step("screenshot", "screenshot", json!({})).await.unwrap_or_default();
    let path = shot["path"].as_str().unwrap_or("");
    let png = std::fs::read(path).unwrap_or_default();
    p.check("screenshot file is a PNG", png.starts_with(b"\x89PNG"), format!("{path} {} bytes", png.len()));
    if let Some(r) = &r_btn {
        let el = p.step("element screenshot", "screenshot", json!({"selector": r, "format": "jpeg", "quality": 70})).await.unwrap_or_default();
        let jpg = std::fs::read(el["path"].as_str().unwrap_or("")).unwrap_or_default();
        p.check("element screenshot is a JPEG", jpg.starts_with(&[0xFF, 0xD8]), format!("{} {}x{}", el["path"], el["width"], el["height"]));
    }

    // --- upload ---
    let up = data_dir.join("probe-upload.txt");
    std::fs::write(&up, b"hello from kite")?;
    p.step("upload", "upload", json!({"selector": "#file", "files": [up.to_string_lossy()]})).await;
    let out = p.text_of("out4").await;
    p.check("upload sets the file", out == "file probe-upload.txt:15", &out);
    let bad = p.call("upload", json!({"selector": "#file", "files": [format!("{}/.ssh/id_ed25519", std::env::var("HOME").unwrap_or_default())]})).await;
    p.check("upload refuses keys", matches!(&bad, Err(BridgeError::Remote { code, .. }) if code == "upload_refused"), format!("{bad:?}"));

    // --- PDF ---
    let pdf = p.step("save_as_pdf", "save_as_pdf", json!({"paper_format": "a4"})).await.unwrap_or_default();
    let bytes = std::fs::read(pdf["path"].as_str().unwrap_or("")).unwrap_or_default();
    p.check("PDF file", bytes.starts_with(b"%PDF"), format!("{} ({} bytes)", pdf["path"], bytes.len()));

    // --- password / card / one-time-code fields: never filled, typed, pasted or scripted ---
    p.step("navigate secret page", "navigate", json!({"url": format!("{base}/secret")})).await;
    let snap = p.step("snapshot secret", "snapshot", json!({})).await.unwrap_or_default();
    let text = snap["text"].as_str().unwrap_or("").to_string();
    let r_pw = find_ref(&text, &["textbox", "Password"]);
    let r_cc = find_ref(&text, &["Card number"]);
    let r_otp = find_ref(&text, &["Code"]);
    let refused = |res: &Result<Value, BridgeError>| matches!(res, Err(BridgeError::Remote { code, .. }) if code == "refused_sensitive");
    for (label, r) in [("password", &r_pw), ("card", &r_cc), ("otp", &r_otp)] {
        match r {
            Some(r) => {
                let res = p.call("fill", json!({"selector": r, "value": "1234"})).await;
                p.check(&format!("refuse fill {label}"), refused(&res), format!("{res:?}"));
            }
            None => p.check(&format!("ref for {label}"), false, &text),
        }
    }
    if let Some(r) = &r_pw {
        let res = p.call("press", json!({"selector": r, "key": "a"})).await;
        p.check("refuse typing into password via press", refused(&res), format!("{res:?}"));
        let res = p.call("press", json!({"selector": r, "key": "Meta+v"})).await;
        p.check("refuse pasting into password via press", refused(&res), format!("{res:?}"));
        let res = p.call("press", json!({"selector": r, "key": "Tab"})).await;
        p.check("Tab still moves on from a password field", res.is_ok(), format!("{res:?}"));
    }
    let res = p.call("evaluate", json!({"code": "document.getElementById('pw').value = 'x'; 1"})).await;
    p.check("refuse evaluate on a page with secret fields", refused(&res), format!("{res:?}"));
    let after = p.step("snapshot secret after", "snapshot", json!({"query": "textbox"})).await.unwrap_or_default();
    let t = after["text"].as_str().unwrap_or("");
    p.check("sensitive fields untouched", !t.contains("value=\"1234\"") && !t.contains("value=\"x\""), t);

    // --- tabs ---
    p.step("back to the probe page", "navigate", json!({"url": format!("{base}/")})).await;
    p.step("navigate new tab", "navigate", json!({"url": format!("{base}/two"), "new_tab": true})).await;
    let tabs = p.step("list_tabs", "list_tabs", json!({})).await.unwrap_or_default();
    p.check("list_tabs has 2 owned tabs", tabs["tabs"].as_array().map(|a| a.len()) == Some(2), &tabs);
    let found = p.step("find_tab", "find_tab", json!({"url": "127.0.0.1"})).await.unwrap_or_default();
    p.check("find_tab", found["tab_id"].is_number(), &found);
    let all = p.step("list_browser_tabs", "list_browser_tabs", json!({})).await.unwrap_or_default();
    let borrowed_id = all["tabs"].as_array().and_then(|a| a.iter().find(|t| t["url"].as_str().is_some_and(|u| u.ends_with("/borrowed")))).map(|t| t["tab_id"].clone());
    let in_group = all["tabs"].as_array().map(|a| a.iter().filter(|t| t["group"] == "Kite · Probe").count()).unwrap_or(0);
    p.check("tabs are in the Kite group", in_group == 2, format!("{in_group} grouped"));
    if let Some(id) = &borrowed_id {
        // The user's own tab: only with their OK (Kite passes the approved ids as kite_tabs).
        let res = p.call("attach_tab", json!({"tab_id": id})).await;
        p.check("attach_tab needs the user's OK", matches!(&res, Err(BridgeError::Remote { code, .. }) if code == "needs_tab_ok"), format!("{res:?}"));
        let peek = p.step("attach_tab peek", "attach_tab", json!({"tab_id": id, "kite_peek": true})).await.unwrap_or_default();
        p.check("attach_tab peek names the tab", peek["peek"] == true && peek["title"] == "User tab", &peek);
        let a = p.step("attach_tab (borrow)", "attach_tab", json!({"tab_id": id, "kite_tabs": [id]})).await.unwrap_or_default();
        p.check("attach_tab borrowed", a["borrowed"] == true, &a);
        let s = p.step("snapshot borrowed", "snapshot", json!({})).await.unwrap_or_default();
        p.check("snapshot of borrowed tab", s["text"].as_str().unwrap_or("").contains("A tab the user opened"), s["text"].clone());
        let res = p.call("evaluate", json!({"code": "document.title"})).await;
        p.check("evaluate in a borrowed tab needs the user's OK", matches!(&res, Err(BridgeError::Remote { code, .. }) if code == "needs_eval_ok"), format!("{res:?}"));
        let ok = p.call("evaluate", json!({"code": "document.title", "kite_eval_tabs": [id]})).await;
        p.check("evaluate in a borrowed tab after the OK", ok.as_ref().is_ok_and(|v| v["value"] == "User tab"), format!("{ok:?}"));
        let act = p.call("find_tab", json!({"active": true, "kite_peek": true})).await;
        p.check("find_tab active peek", act.as_ref().is_ok_and(|v| v["peek"] == true && v["tab_id"].is_number()), format!("{act:?}"));
    } else {
        println!("  (no /borrowed tab open; skipping attach_tab)");
    }

    // --- model-facing tool call ---
    let out = b.handle_tool(SESSION, "browser_list_tabs", json!({})).await;
    p.check("handle_tool", out["success"] == true && out["contentItems"][0]["type"] == "inputText", out["contentItems"][0]["text"].as_str().unwrap_or(""));

    // --- close ---
    let cs = p.step("close_session", "close_session", json!({})).await.unwrap_or_default();
    p.check("close_session closes owned, releases borrowed", cs["closed"] == 2 && cs["released"] == json!(if borrowed_id.is_some() { 1 } else { 0 }), &cs);
    let after = p.step("list_tabs after", "list_tabs", json!({})).await.unwrap_or_default();
    p.check("session empty", after["tabs"].as_array().is_some_and(|a| a.is_empty()), &after);
    if let Some(id) = &borrowed_id {
        let all = p.call("list_browser_tabs", json!({})).await.unwrap_or_default();
        let alive = all["tabs"].as_array().is_some_and(|a| a.iter().any(|t| &t["tab_id"] == id));
        p.check("borrowed tab still open", alive, id);
    }
    let _ = std::fs::remove_file(&up);

    println!("\nRESULT: {} passed, {} failed {:?}", p.passed, p.failed.len(), p.failed);
    if p.failed.is_empty() { Ok(()) } else { std::process::exit(1) }
}
