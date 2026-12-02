<p align="center">
  <img src="docs/assets/logo.png" width="112" alt="Kite logo">
</p>

<h1 align="center">Kite</h1>

<p align="center">
  <b>A voice-first screen buddy for macOS.</b><br>
  Hold a key, ask out loud, and Kite answers by talking and drawing right on your screen.
</p>

<p align="center">
  <img alt="macOS 14.2+" src="https://img.shields.io/badge/macOS-14.2%2B-000?logo=apple&logoColor=white">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-b7410e?logo=rust&logoColor=white">
  <img alt="Tauri" src="https://img.shields.io/badge/Tauri-2-24c8db?logo=tauri&logoColor=white">
  <a href="https://github.com/debsouryadatta/Kite/releases"><img alt="Release" src="https://img.shields.io/github/v/release/debsouryadatta/Kite"></a>
</p>

<p align="center">
  <img src="docs/assets/explain.jpg" alt="Kite circling code on screen and explaining it on a hand-drawn card">
</p>

## Features

- **Push-to-talk.** Hold <kbd>⌃ Control</kbd> + <kbd>⌥ Option</kbd>, ask, let go. <kbd>Esc</kbd> stops it.
- **Draws on your screen.** It puts rings around what you asked about, flies a pointer to the right button, and leaves notes and arrows.
- **Whiteboard cards.** It builds hand-drawn explanations with flows, tables, charts, code, math and real photos.
- **3D models.** It drops in a spinning model you can drag to orbit when shape matters.
- **Walkthroughs.** It shows one step at a time, waits for your click, looks at the new screen, and gives the next step.
- **Background agents.** Hand off longer jobs (research, files, your signed-in Chrome). It asks before anything risky.
- **No API keys needed.** It runs on your ChatGPT sign-in through the local Codex CLI. You can also use your own OpenAI key.
- **Natural voices.** Pick an on-device voice (Supertonic), the Mac voice, or OpenAI's live voice.

<table>
  <tr>
    <td><img src="docs/assets/whiteboard.jpg" alt="Whiteboard card"></td>
    <td><img src="docs/assets/3d.jpg" alt="3D models on screen"></td>
  </tr>
  <tr>
    <td><img src="docs/assets/agents.jpg" alt="Background agents asking for approval"></td>
    <td><img src="docs/assets/jobs.jpg" alt="Job result in the Kite window"></td>
  </tr>
</table>

## Install

Download `Kite-0.1.0.dmg` from [Releases](https://github.com/debsouryadatta/Kite/releases), drag Kite into
Applications, and open it. The build isn't notarized, so macOS asks you to confirm the first launch.

Kite talks to the [Codex CLI](https://github.com/openai/codex), so install it and sign in once:

```bash
npm i -g @openai/codex && codex
```

On first launch, grant **Screen Recording**, **Input Monitoring**, **Microphone + Speech Recognition**
and **Accessibility** on the Permissions page.

## Build from source

```bash
brew install opus               # libopus for the live voice
scripts/make-dev-cert.sh        # optional: a self-signed cert so permissions survive rebuilds
scripts/bundle.sh --install     # build, install to /Applications and open
```

`scripts/bundle.sh debug` makes a faster dev build in `dist/`. `cargo test --workspace` runs the tests.

## How it works

```
key-down ── capture the screen ─► pre-warmed Codex thread      (while you're still talking)
         └─ on-device speech-to-text
key-up ──── transcript ─► router ─► Codex streams a tiny JS program
                                    ├─ say("…")       ─► voice
                                    └─ ring()/card()… ─► sandboxed QuickJS ─► overlay, in sync with speech
```

The first spoken line usually arrives **1.2–2.6 s** after you let go (M1).

| Path | What |
|---|---|
| `app/` | Tauri app: hotkey, capture, speech-to-text, orchestration, overlay and settings UI, skills |
| `crates/codex-rpc` | Codex App Server client: JSON-RPC, threads, streamed turns, warm pool |
| `crates/brain` | System prompt, router, streaming scanner, sandboxed QuickJS drawing engine |
| `crates/live-voice` · `local-tts` · `openai-api` | Live WebRTC voice, on-device voice, OpenAI API route |
| `crates/agents` · `drive` · `memory` · `connectors` | Background jobs, computer use, local Markdown memory, app connectors |
| `browser/` | Chrome MV3 extension and bridge for agents working in your signed-in browser |
