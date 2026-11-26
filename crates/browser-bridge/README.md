# browser-bridge

Local end of Kite's browser control (WS4). A tokio server on `127.0.0.1:47823`
(fallbacks 47824–47826, written to `<data>/browser.addr`) that the **Kite Browser Bridge**
Chrome extension (`browser/extension`) connects to over WebSocket at `/ext`.

```rust
let b = Bridge::start(data_dir).await?;              // Arc<Bridge>
b.status();                                          // Status { connected, ext_version, browser, port }
b.call("job-42", "navigate", json!({"url": u}), Duration::from_secs(30)).await?; // raw JSON data
Bridge::tool_specs();                                // Codex dynamic tools: browser_navigate, …
b.handle_tool("job-42", "browser_snapshot", args).await; // {"success", "contentItems":[…]}
```
- Install and how it connects: [browser/README.md](../../browser/README.md).
- `KITE_EXT_ID` = `alenhaegjfinnodeieajaamlnbglcoef`. A unit test recomputes it from the
  manifest `key`.
- Origin must equal `chrome-extension://KITE_EXT_ID` (else 403). Host must be loopback.
  One active extension: the connection that holds the bridge keeps it while alive; a
  newcomer gets `busy` + close 4002 (stand by) unless its hello says `takeover: true` (the
  popup's Reconnect) or the holder has been silent 30 s; the replaced one gets close 4001.
- `handle_tool_with(session, name, args, trusted)`: like `handle_tool` plus Kite's own
  `kite_*` arguments (approved user tabs). Model args starting with `kite_` are dropped.
- Replies are correlated by id, with per-call timeouts. A late reply is dropped. `call` waits
  up to 4 s for a reconnecting extension, then returns `NotConnected`.
- `screenshot` and `save_as_pdf` write to `<data>/browser/` (pruned after 7 days). The
  result carries `path`. `handle_tool` adds the screenshot as an `inputImage`.
- Uploads are screened here: absolute paths only, at most 10 files of 100 MB each, and no
  keys, secrets, shell histories, `~/.git-credentials`, `~/.config/gh`, app containers,
  Kite's own data folder or browser profiles.
- `GET /status` returns JSON with no secrets: `{app, protocol, connected, ext_version, browser, port}`.

How to test:
- `cargo test -p browser-bridge`: WebSocket framing, origin and host gate, correlation,
  timeouts, one-owner/takeover, trusted args, tool spec shape, and the extension ID.
- `cargo run -p browser-bridge --example probe -- <data_dir>`, then load the extension. This
  drives a local test page through every action, checks that password, card and OTP fills
  are refused, and exits non-zero on any failure.
