# drive (WS1)

The on-screen actions for Kite Drive, plus app, URL, AppleScript and music helpers. Private, and macOS only. Every call is blocking, so run them from `spawn_blocking` or a plain thread.

- `parse_action(&json)` turns forgiving JSON into an `Action`. It accepts `t`, `type` or `action` as the key, coordinates as numbers or strings, and OpenAI- or Anthropic-style fields. Then `perform(&action, &Opts::default())` runs it.
  - Moves glide from the real cursor with easeInOutCubic at about 90 Hz.
  - Clicks set click-state (single, double, triple) on left, right or middle. Drags post dragged events. Scrolls are in lines: +dy is down, +dx is right.
  - `Type` uses unicode events, so it works on any layout: `\n` presses Return and `\t` presses Tab. Combos use US ANSI keycodes and send real modifier `flagsChanged` events.
  - Every event is posted at the HID tap and carries `KITE_EVENT_TAG` in `kCGEventSourceUserData`.
- `cancel()` aborts the `perform` that is running at its next step. Held keys and buttons are released first, and the error matches `is_cancelled(&e)`. `release_all()` frees any button a `MouseDown` left held.
- `Watcher::start(WatchCfg::default())` returns a watcher and a `Receiver<Handback>`. It runs a listen-only tap on its own thread and run loop and ignores Kite's own events.
  - Moving the mouse more than 150 pt within 3 s sends `Paused`. Resting for 1.2 s sends `Resumed`.
  - Esc, or the user's own click, key or scroll, sends one `Stop(..)`, and that also calls `cancel()`.
  - `stop()` (or drop) joins the thread within about 50 ms.
- `unsafe is_kite_event(ev)` and `tag_value_of_event_ptr(ptr)` are for other taps. In `app/src/mac/hotkey.rs`, replace the `SYNTHETIC_TAG` check with `drive::is_kite_event(ev)`, or Kite's own ⌃⌥ combos will trigger push-to-talk.
- `open_url` accepts only http, https, mailto and an allowlist of app schemes.
- `open_app` takes a name, a bundle id or an `.app` path, and activates the app. `app_control` can Activate, Hide or Quit. It never touches Kite itself, the Dock or loginwindow.
- `run_applescript(src, timeout_ms)` runs `/usr/bin/osascript -e`, kills it on timeout and returns trimmed stdout. stderr becomes the error.
- `music(Spotify | Music, cmd)` returns a state line such as `Spotify: playing · Song — Artist`.
  - Spotify can't start playback from a text search. `PlaySearch("text")` opens `spotify:search:…` and the user picks a result; a URI or an open.spotify.com link plays directly.
  - Music's search covers only the user's library.

**Permissions.**
- Posting events needs Accessibility (`can_post_events()`).
- The watcher sees mouse events without any permission. Key events, including Esc, need Input Monitoring or Accessibility (`can_listen_events()`).
- AppleScript needs the Automation prompt. Ship `NSAppleEventsUsageDescription` and the `com.apple.security.automation.apple-events` entitlement.

**Test.**
- `cargo test -p drive` covers parsing, keycodes, easing, built CGEvents, quoting, URL rules, the watcher's logic and its start/stop.
- `cargo run -p drive --example probe` runs the TextEdit check. It refuses to type unless focus is a TextEdit text area, closes the document without saving and restores the cursor.
- `cargo run -p drive --example probe -- --watch` prints handback events for 10 s.
