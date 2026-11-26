# Kite Browser Bridge (Chrome extension)

A Chrome MV3 extension that lets the Kite app on this Mac use your signed-in Chrome:
open pages, read them as an accessibility tree, click, fill, press keys, scroll, run JS,
take screenshots, upload files and save PDFs.

## Install
1. Open `chrome://extensions` and turn on **Developer mode** (top right).
2. Click **Load unpacked** and pick the `extension/` folder (in the app bundle:
   `Kite.app/Contents/Resources/browser-extension/`).
3. Pin the kite icon if you like. The popup shows **Connected to Kite** while the app runs.

The extension ID is always `alenhaegjfinnodeieajaamlnbglcoef` (pinned by `key` in
`manifest.json`; the Rust side has the same value as `browser_bridge::KITE_EXT_ID`).

## How it connects
- The service worker opens `ws://127.0.0.1:47823/ext` (then 47824–47826), says `hello`, and
  waits for the bridge's `welcome`. Requests are `{id, action, args, session, timeout_ms}`;
  replies are `{id, ok, data | error:{code,message}}`.
- Keep-alive: an app-level ping every 20 s keeps the MV3 worker alive while connected; a
  30 s `chrome.alarms` alarm wakes a stopped worker to reconnect (backoff 1 s → 30 s).
  Sessions and `@eN` refs live in `chrome.storage.session`, so a worker restart loses nothing.
- One owner at a time. The profile that holds the bridge keeps it while it is alive; another
  profile (or Chrome for Testing, Brave, Edge) that connects is told `busy` (close code 4002)
  and stands by. Standby is kept in `chrome.storage.session`, so a standby worker that Chrome
  stops and restarts stays on standby: it only connects once `GET /status` says the bridge is
  free. The popup's **Reconnect** takes the bridge over (`takeover` in the hello; the old
  owner gets close code 4001 and stands by).

## Design
- One task = one `session` = one tab set. Tabs it opens go into a cyan **Kite** tab group
  and are closed by `close_session` (Kite calls it when the job ends: at once for routine
  jobs, after 15 minutes for others). Tabs taken with `attach_tab`/`find_tab {active:true}`
  are *borrowed*: never navigated away, never closed.
- Borrowing a user tab, and running `evaluate` in a borrowed tab, need the user's OK: the
  extension refuses (`needs_tab_ok` / `needs_eval_ok`) unless Kite passes the approved tab
  ids (`kite_tabs` / `kite_eval_tabs`). Kite shows a needs-you card, once per tab per job;
  `kite_peek: true` only describes the tab for that card. The bridge drops any `kite_*`
  argument the model sends, so only Kite can set them.
- Page control is CDP through `chrome.debugger` (attached on first use, detached after 90 s
  idle). Focus emulation lets background tabs render and take real input.
- `snapshot` renders `Accessibility.getFullAXTree` as compact text; interactive elements get
  `@eN` refs bound to DOM `backendNodeId`s (stable until the page navigates). Long pages
  are paged with `max_chars` + `cursor`; `query` filters lines; `ref` reads a subtree.
- `click` sends real mouse events at the element's center (DOM click if covered);
  `fill` uses trusted `Input.insertText`, then a value-setter fallback.

## Security model
- The bridge accepts `/ext` only with `Origin: chrome-extension://alenhaegjfinnodeieajaamlnbglcoef`,
  only on 127.0.0.1, and checks `Host` (anti DNS-rebinding). Web pages cannot connect.
- The extension pins the bridge's random id on first contact (trust on first use). If a
  different program answers later, it refuses and the popup asks you to **Trust this Kite**.
- Never types into password, one-time-code or payment-card fields (`type=password`,
  `autocomplete` `*-password`/`one-time-code`/`cc-*`, names like card/cvv/cvc/otp): `fill`
  refuses them; `press` only allows Tab, Shift+Tab, Escape and Enter while one has focus (no
  typing, pasting or editing); `evaluate` refuses any page that has such a field (top
  document and same-origin frames). JS dialogs are never confirmed (confirm/prompt are
  cancelled).
- These refusals guard against mistakes and prompt-injected pages; they are not a security
  boundary (a script can add a field after the check, or a site can name its fields oddly).
  The boundary is that jobs only act in their own tabs unless the user said yes.
- Uploads are screened by the bridge (no keys, keychains, `.env`, browser profiles).
- Press **Cancel** on Chrome's "started debugging this browser" bar to take a tab back; Kite
  drops it from every session. Incognito tabs are never touched; only http(s) URLs open.
- Limits: `evaluate` runs arbitrary page JS in the job's own tabs (the model is told not to
  misuse it). `list_browser_tabs` shows every tab's title and URL (read-only). Iframe
  contents are not in snapshots.

## Test
- Unit (pure helpers): `node --test browser/tests/extension.test.mjs`
- End to end: `cargo run -p browser-bridge --example probe -- <data_dir>`, then load the
  extension in Chrome (or Playwright's Chrome for Testing with `--load-extension`).
