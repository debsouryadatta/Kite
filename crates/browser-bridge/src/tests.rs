//! Bridge tests with a fake extension speaking raw WebSocket.

use super::*;
use std::collections::HashSet;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

fn temp_dir(tag: &str) -> PathBuf {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("kite-bb-{tag}-{}-{n}", std::process::id()))
}

async fn bridge(tag: &str) -> (Arc<Bridge>, PathBuf) {
    let dir = temp_dir(tag);
    (Bridge::start_on(dir.clone(), &[0]).await.unwrap(), dir)
}

async fn raw_request(port: u16, req: String) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), s.read_to_string(&mut out)).await;
    out
}

fn upgrade_req(port: u16, origin: Option<&str>) -> String {
    let o = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
    format!(
        "GET /ext HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{o}\r\n"
    )
}

struct FakeExt {
    rd: ws::Reader<OwnedReadHalf>,
    wr: OwnedWriteHalf,
    welcome: Value,
}

impl FakeExt {
    async fn connect(port: u16, version: &str) -> FakeExt {
        Self::connect_with(port, version, false).await
    }
    async fn connect_with(port: u16, version: &str, takeover: bool) -> FakeExt {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(upgrade_req(port, Some(&http::expected_origin(KITE_EXT_ID))).as_bytes()).await.unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            assert_eq!(s.read(&mut byte).await.unwrap(), 1, "eof in response head");
            head.push(byte[0]);
        }
        assert!(head.starts_with(b"HTTP/1.1 101"), "upgrade refused: {}", String::from_utf8_lossy(&head));
        let (rd, wr) = s.into_split();
        let mut f = FakeExt { rd: ws::Reader::new(rd, 1 << 24, false), wr, welcome: Value::Null };
        f.send(json!({"type": "hello", "version": version, "browser": "TestChrome 1", "protocol": 1, "takeover": takeover})).await;
        f.welcome = f.recv().await;
        f
    }
    async fn send(&mut self, v: Value) {
        ws::write_message(&mut self.wr, &ws::Message::Text(v.to_string()), Some([1, 2, 3, 4])).await.unwrap();
    }
    async fn recv_msg(&mut self) -> ws::Message {
        tokio::time::timeout(Duration::from_secs(5), self.rd.next(&mut None)).await.expect("recv timed out").unwrap()
    }
    async fn recv(&mut self) -> Value {
        match self.recv_msg().await {
            ws::Message::Text(t) => serde_json::from_str(&t).unwrap(),
            other => panic!("expected text, got {other:?}"),
        }
    }
}

#[test]
fn ext_id_matches_manifest_key() {
    use sha2::{Digest, Sha256};
    let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../browser/extension/manifest.json")).unwrap();
    let v: Value = serde_json::from_str(&manifest).unwrap();
    let der = base64::engine::general_purpose::STANDARD.decode(v["key"].as_str().unwrap()).unwrap();
    let hash = Sha256::digest(&der);
    let id: String = hash[..16].iter().flat_map(|b| [b >> 4, b & 0xF]).map(|n| (b'a' + n) as char).collect();
    assert_eq!(id, KITE_EXT_ID);
    assert_eq!(v["manifest_version"], 3);
}

#[test]
fn tool_specs_are_valid() {
    let specs = Bridge::tool_specs();
    assert_eq!(specs.len(), ACTIONS.len());
    let mut names = HashSet::new();
    for s in &specs {
        assert_eq!(s["type"], "function");
        let name = s["name"].as_str().unwrap();
        assert!(names.insert(name.to_string()), "duplicate {name}");
        assert!(name.len() <= 64 && name.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "{name}");
        let action = action_for_tool(name).unwrap_or_else(|| panic!("{name} maps to no action"));
        assert!(ACTIONS.contains(&action));
        assert!(s["description"].as_str().unwrap().len() > 20);
        let schema = &s["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        let props = schema["properties"].as_object().unwrap();
        for r in schema["required"].as_array().unwrap() {
            assert!(props.contains_key(r.as_str().unwrap()), "{name}: required {r} not in properties");
        }
        for (k, p) in props {
            assert!(p.get("type").is_some(), "{name}.{k} has no type");
        }
    }
    for a in ACTIONS {
        assert!(names.contains(&format!("browser_{a}")), "no tool for {a}");
    }
}

#[tokio::test]
async fn http_routes_and_origin_gate() {
    let (b, dir) = bridge("routes").await;
    let port = b.port();
    let addr = std::fs::read_to_string(dir.join("browser.addr")).unwrap();
    assert_eq!(addr.trim(), format!("127.0.0.1:{port}"));

    let st = raw_request(port, format!("GET /status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n")).await;
    assert!(st.starts_with("HTTP/1.1 200"), "{st}");
    assert!(st.contains("\"app\":\"kite-bridge\"") && st.contains("\"connected\":false"));
    assert!(!st.contains("Access-Control-Allow-Origin"), "no CORS for unknown origins");
    let st = raw_request(port, format!("GET /status HTTP/1.1\r\nHost: localhost:{port}\r\nOrigin: chrome-extension://{KITE_EXT_ID}\r\n\r\n")).await;
    assert!(st.contains(&format!("Access-Control-Allow-Origin: chrome-extension://{KITE_EXT_ID}")), "{st}");
    // DNS rebinding: wrong Host.
    let st = raw_request(port, "GET /status HTTP/1.1\r\nHost: evil.example\r\n\r\n".into()).await;
    assert!(st.starts_with("HTTP/1.1 403"), "{st}");

    for bad in [None, Some("https://evil.example"), Some("chrome-extension://bphdnlcghkpiaoiplkhfofpfboddahce"), Some("null")] {
        let r = raw_request(port, upgrade_req(port, bad)).await;
        assert!(r.starts_with("HTTP/1.1 403"), "{bad:?}: {r}");
    }
    let r = raw_request(port, format!("GET /nope HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 404"));
    // A plain GET /ext from the right origin without the upgrade headers.
    let r = raw_request(port, format!("GET /ext HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: chrome-extension://{KITE_EXT_ID}\r\n\r\n")).await;
    assert!(r.starts_with("HTTP/1.1 400"), "{r}");
    assert!(!b.status().connected);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn correlation_by_id_out_of_order() {
    let (b, dir) = bridge("corr").await;
    let mut ext = FakeExt::connect(b.port(), "0.1.0").await;
    assert_eq!(ext.welcome["app"], "kite-bridge");
    assert_eq!(ext.welcome["bridge_id"].as_str().unwrap().len(), 32);
    let st = b.status();
    assert!(st.connected);
    assert_eq!(st.ext_version.as_deref(), Some("0.1.0"));
    assert_eq!(st.browser.as_deref(), Some("TestChrome 1"));

    let b1 = b.clone();
    let c1 = tokio::spawn(async move { b1.call("job-1", "list_tabs", json!({}), Duration::from_secs(5)).await });
    let r1 = ext.recv().await;
    let b2 = b.clone();
    let c2 = tokio::spawn(async move { b2.call("job-2", "evaluate", json!({"code": "1+1"}), Duration::from_secs(5)).await });
    let r2 = ext.recv().await;
    assert_eq!(r1["session"], "job-1");
    assert_eq!(r2["action"], "evaluate");
    assert!(r2["timeout_ms"].as_u64().unwrap() > 0);
    // Reply out of order, plus junk and an unknown id that must be ignored.
    ext.send(json!({"id": 999_999, "ok": true, "data": 1})).await;
    ext.send(json!({"type": "ping"})).await;
    assert_eq!(ext.recv().await["type"], "pong");
    ext.send(json!({"id": r2["id"], "ok": true, "data": {"type": "number", "value": 2}})).await;
    ext.send(json!({"id": r1["id"], "ok": false, "error": {"code": "no_tab", "message": "no tab yet"}})).await;
    assert_eq!(c2.await.unwrap().unwrap()["value"], 2);
    assert_eq!(c1.await.unwrap(), Err(BridgeError::Remote { code: "no_tab".into(), message: "no tab yet".into() }));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn timeout_cleans_up_and_late_reply_is_dropped() {
    let (b, dir) = bridge("timeout").await;
    let mut ext = FakeExt::connect(b.port(), "0.1.0").await;
    let r = b.call("s", "snapshot", json!({}), Duration::from_millis(300)).await;
    assert_eq!(r, Err(BridgeError::Timeout(300)));
    assert!(lock(&b.inner.pending).is_empty());
    let req = ext.recv().await;
    ext.send(json!({"id": req["id"], "ok": true, "data": {}})).await; // late: ignored
    // Still healthy afterwards.
    let b1 = b.clone();
    let c = tokio::spawn(async move { b1.call("s", "list_tabs", json!({}), Duration::from_secs(5)).await });
    let req = ext.recv().await;
    ext.send(json!({"id": req["id"], "ok": true, "data": {"tabs": []}})).await;
    assert_eq!(c.await.unwrap().unwrap(), json!({"tabs": []}));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn not_connected_and_bad_requests() {
    let (b, dir) = bridge("nc").await;
    let t0 = tokio::time::Instant::now();
    assert_eq!(b.call("s", "list_tabs", json!({}), Duration::from_millis(200)).await, Err(BridgeError::NotConnected));
    assert!(t0.elapsed() < Duration::from_secs(2));
    assert!(matches!(b.call("s", "format_disk", json!({}), Duration::from_secs(1)).await, Err(BridgeError::BadRequest(_))));
    assert!(matches!(b.call("", "list_tabs", json!({}), Duration::from_secs(1)).await, Err(BridgeError::BadRequest(_))));
    assert!(matches!(b.call("s", "click", json!([1]), Duration::from_secs(1)).await, Err(BridgeError::BadRequest(_))));
    let r = b.call("s", "upload", json!({"selector": "@e1", "files": ["/etc/../Users/x/.ssh/id_rsa"]}), Duration::from_secs(1)).await;
    assert!(matches!(r, Err(BridgeError::Remote { ref code, .. }) if code == "upload_refused"), "{r:?}");
    let out = b.handle_tool("s", "browser_list_tabs", Value::Null).await;
    assert_eq!(out["success"], false);
    assert!(out["contentItems"][0]["text"].as_str().unwrap().contains("not_connected"));
    let out = b.handle_tool("s", "browser_nope", json!({})).await;
    assert_eq!(out["success"], false);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn call_waits_briefly_for_a_connecting_extension() {
    let (b, dir) = bridge("grace").await;
    let port = b.port();
    let ext = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut e = FakeExt::connect(port, "0.1.0").await;
        let req = e.recv().await;
        e.send(json!({"id": req["id"], "ok": true, "data": {"tabs": []}})).await;
        e
    });
    let r = b.call("s", "list_tabs", json!({}), Duration::from_secs(5)).await;
    assert_eq!(r.unwrap(), json!({"tabs": []}));
    drop(ext.await.unwrap());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_second_profile_stands_by_instead_of_stealing() {
    let (b, dir) = bridge("busy").await;
    let mut first = FakeExt::connect(b.port(), "first").await;
    let b1 = b.clone();
    let pending = tokio::spawn(async move { b1.call("s", "list_tabs", json!({}), Duration::from_secs(5)).await });
    let req = first.recv().await;
    // Another profile connects on its own (worker restart, alarm): it is told to stand by.
    let mut second = FakeExt::connect(b.port(), "second").await;
    assert_eq!(second.welcome["type"], "busy");
    match second.recv_msg().await {
        ws::Message::Close(Some(code), _) => assert_eq!(code, CLOSE_BUSY),
        other => panic!("expected close, got {other:?}"),
    }
    // The first keeps the bridge, and its in-flight call still completes.
    assert_eq!(b.status().ext_version.as_deref(), Some("first"));
    first.send(json!({"id": req["id"], "ok": true, "data": {"tabs": [7]}})).await;
    assert_eq!(pending.await.unwrap().unwrap(), json!({"tabs": [7]}));
    // Once the first goes away, a newcomer gets the bridge.
    drop(first);
    for _ in 0..50 {
        if !b.status().connected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let third = FakeExt::connect(b.port(), "third").await;
    assert_eq!(third.welcome["type"], "welcome");
    assert_eq!(b.status().ext_version.as_deref(), Some("third"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn takeover_wins_and_old_pending_fail() {
    let (b, dir) = bridge("newest").await;
    let mut old = FakeExt::connect(b.port(), "old").await;
    let b1 = b.clone();
    let pending = tokio::spawn(async move { b1.call("s", "list_tabs", json!({}), Duration::from_secs(5)).await });
    let _req = old.recv().await;
    // The user pressed Reconnect in the other profile's popup.
    let mut new = FakeExt::connect_with(b.port(), "new", true).await;
    assert_eq!(pending.await.unwrap(), Err(BridgeError::Disconnected));
    match old.recv_msg().await {
        ws::Message::Close(Some(code), _) => assert_eq!(code, CLOSE_REPLACED),
        other => panic!("expected close, got {other:?}"),
    }
    assert_eq!(b.status().ext_version.as_deref(), Some("new"));
    // Requests now go to the new one.
    let b1 = b.clone();
    let c = tokio::spawn(async move { b1.call("s", "list_tabs", json!({}), Duration::from_secs(5)).await });
    let req = new.recv().await;
    new.send(json!({"id": req["id"], "ok": true, "data": {"tabs": [1]}})).await;
    assert_eq!(c.await.unwrap().unwrap(), json!({"tabs": [1]}));
    // The old socket closing must not disconnect the new one.
    drop(old);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(b.status().connected);
    // When the new one goes away, status flips.
    drop(new);
    for _ in 0..50 {
        if !b.status().connected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!b.status().connected);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn model_cannot_set_trusted_args() {
    let (b, dir) = bridge("trusted").await;
    let mut ext = FakeExt::connect(b.port(), "0.1.0").await;
    let b1 = b.clone();
    let mut trusted = serde_json::Map::new();
    trusted.insert("kite_tabs".into(), json!([5]));
    trusted.insert("not_ours".into(), json!(1));
    let c = tokio::spawn(async move { b1.handle_tool_with("job", "browser_attach_tab", json!({"tab_id": 9, "kite_tabs": [9], "kite_eval_tabs": [9]}), trusted).await });
    let req = ext.recv().await;
    assert_eq!(req["args"]["tab_id"], 9);
    assert_eq!(req["args"]["kite_tabs"], json!([5]), "Kite's value, not the model's");
    assert!(req["args"].get("kite_eval_tabs").is_none());
    assert!(req["args"].get("not_ours").is_none());
    ext.send(json!({"id": req["id"], "ok": true, "data": {}})).await;
    c.await.unwrap();
    // Plain handle_tool strips them too.
    let b1 = b.clone();
    let c = tokio::spawn(async move { b1.handle_tool("job", "browser_evaluate", json!({"code": "1", "kite_eval_tabs": [1]})).await });
    let req = ext.recv().await;
    assert!(req["args"].get("kite_eval_tabs").is_none());
    ext.send(json!({"id": req["id"], "ok": true, "data": {"type": "number", "value": 1}})).await;
    c.await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn screenshot_is_written_to_a_file() {
    let (b, dir) = bridge("shot").await;
    let mut ext = FakeExt::connect(b.port(), "0.1.0").await;
    let png = b"\x89PNG\r\n\x1a\nfake";
    let b64 = base64::engine::general_purpose::STANDARD.encode(png);
    let b1 = b.clone();
    let c = tokio::spawn(async move { b1.handle_tool("job", "browser_screenshot", json!({})).await });
    let req = ext.recv().await;
    assert_eq!(req["action"], "screenshot");
    ext.send(json!({"id": req["id"], "ok": true, "data": {"data": b64, "format": "png", "width": 10, "height": 5}})).await;
    let out = c.await.unwrap();
    assert_eq!(out["success"], true, "{out}");
    let text = out["contentItems"][0]["text"].as_str().unwrap();
    assert!(!text.contains(&b64));
    let v: Value = serde_json::from_str(text.trim_start_matches("Screenshot saved: ")).unwrap();
    let path = PathBuf::from(v["path"].as_str().unwrap());
    assert!(path.starts_with(dir.join("browser")));
    assert_eq!(std::fs::read(&path).unwrap(), png);
    assert_eq!(out["contentItems"][1]["type"], "inputImage");
    assert!(out["contentItems"][1]["imageUrl"].as_str().unwrap().starts_with("data:image/png;base64,"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn bridge_id_is_stable_across_restarts() {
    let dir = temp_dir("id");
    let b = Bridge::start_on(dir.clone(), &[0]).await.unwrap();
    let e1 = FakeExt::connect(b.port(), "x").await.welcome;
    drop(b);
    let b = Bridge::start_on(dir.clone(), &[0]).await.unwrap();
    let e2 = FakeExt::connect(b.port(), "x").await.welcome;
    assert_eq!(e1["bridge_id"], e2["bridge_id"]);
    let _ = std::fs::remove_dir_all(dir);
}
