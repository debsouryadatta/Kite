# Contracts between workstreams

> If you need to change a contract, write the change under "Change log" at the bottom.

## Global rules for every crate
1. **Rust edition 2024, workspace deps.** Add new deps only if needed, using a version already in `Cargo.lock` where possible.
2. **macOS FFI:**
   - use `objc2`, `objc2-foundation`, `objc2-app-kit`, `objc2-core-foundation`, `objc2-core-graphics` (0.3), `objc2-application-services` if needed;
   - or raw `extern "C"`, as in `app/src/mac/native.rs`.
3. **No panics on bad input.** Return `anyhow::Result` or a typed error. Never block the tokio runtime for more than 5 ms; put blocking AX/AppleScript calls behind `spawn_blocking` or in plain sync fns that the app calls from blocking threads.
4. **Coordinates:** global macOS points, origin at the top-left of the main display (the CG coordinate space). This matches `core.cursor`.
5. **Logs:** `tracing` only. Never log secrets, tokens, typed text over 40 chars, or file contents.
6. **Each crate ships:**
   - unit tests;
   - `examples/probe.rs`, a safe manual check;
   - a `README.md` (10–30 lines: API and how to test).
7. **Paths:**
   - app data `~/Library/Application Support/Kite/` (`settings::dir()`);
   - user-visible jobs `~/Kite/Jobs/`.
   - Crates take paths as parameters; they never hardcode them.

## WS1 `crates/drive` (package `drive`)
```rust
pub const KITE_EVENT_TAG: i64 = 0x4B49_5445; // "KITE" in kCGEventSourceUserData
pub enum Button { Left, Right, Middle }
pub enum Action {
    Click { x: f64, y: f64, button: Button, count: u8 },   // count 1..3
    Move { x: f64, y: f64 },
    Drag { path: Vec<(f64, f64)>, button: Button },         // >= 2 points
    Scroll { x: f64, y: f64, dx: f64, dy: f64 },            // lines; +dy = down
    Type { text: String },                                  // unicode, any layout
    Key { combo: String },                                  // "cmd+shift+s", "return", "esc", "f5", "cmd+space"
    HoldKey { combo: String, ms: u64 },
    MouseDown { x: f64, y: f64, button: Button },
    MouseUp { x: f64, y: f64, button: Button },
    Wait { ms: u64 },
}
pub struct Opts { pub glide_ms: u64 /* default 220 */, pub type_cps: f64 /* default 60 */ }
pub fn perform(a: &Action, o: &Opts) -> anyhow::Result<()>;   // sync; call from spawn_blocking
pub fn parse_action(v: &serde_json::Value) -> anyhow::Result<Action>; // {"t":"click","x":..,"y":..,"button":"left","count":1} …
pub fn is_kite_event(ev: CGEventRef-ish) -> bool;             // for other taps: reads the user-data field
pub fn tag_value_of_event_ptr(ptr: *const c_void) -> i64;    // helper for app/src/mac/hotkey.rs

pub enum Handback { Paused, Resumed, Stop(StopReason) }
pub enum StopReason { Escape, UserClick, UserKey, UserScroll, Hotkey, Cancelled }
pub struct Watcher; // listen-only CGEventTap on its own thread, ignores tagged events
impl Watcher {
    pub fn start(cfg: WatchCfg) -> anyhow::Result<(Watcher, std::sync::mpsc::Receiver<Handback>)>;
    pub fn stop(self);
}
pub struct WatchCfg { pub pause_move_pt: f64 /*150*/, pub pause_window_ms: u64 /*3000*/, pub rest_ms: u64 /*1200*/ }

pub fn open_url(url: &str) -> anyhow::Result<()>;            // http(s), mailto, app URL schemes only
pub fn open_app(name_or_bundle: &str) -> anyhow::Result<()>; // also activate
pub fn app_control(bundle: &str, cmd: AppCmd) -> anyhow::Result<()>; // Activate | Hide | Quit
pub fn run_applescript(src: &str, timeout_ms: u64) -> anyhow::Result<String>; // /usr/bin/osascript
pub enum MusicCmd { Play, Pause, Toggle, Next, Previous, PlaySearch(String) }
pub fn music(app: MusicApp /* Spotify | Music */, cmd: MusicCmd) -> anyhow::Result<String>;
```

## WS2 `crates/machine-context` (package `machine-context`)
```rust
pub struct GatherOpts { pub max_doc_chars: usize /*6000*/, pub max_page_chars: usize /*6000*/, pub budget_ms: u64 /*250*/ }
pub struct MachineContext {
    pub front_app: Option<String>, pub front_bundle: Option<String>, pub front_pid: Option<i32>,
    pub window_title: Option<String>,
    pub document: Option<Doc>,          // Doc { path, kind, chars_total, text }
    pub page: Option<Page>,             // Page { browser, url, title, text }
    pub selection: Option<Selection>,   // Selection { text, before, after, secure: bool }
    pub apps_open: Vec<String>,         // newest first, regular apps only
    pub secure_field_focused: bool,
}
pub fn gather(o: &GatherOpts, skip_pid: Option<i32>) -> MachineContext;   // sync, bounded by budget_ms
pub fn render_for_prompt(c: &MachineContext, max_chars: usize) -> Vec<String>; // lines for TurnContext.extra
pub struct ElementInfo { pub role: String, pub label: String, pub value: Option<String>, pub url: Option<String>, pub frame: (f64,f64,f64,f64) }
pub fn elements_in_rect(rect: (f64,f64,f64,f64), max: usize) -> Vec<ElementInfo>;
pub struct RecentApps; // JSON file, 30-day rolling
impl RecentApps { pub fn open(path: PathBuf) -> Self; pub fn record(&self, bundle: &str, name: &str); pub fn top(&self, n: usize) -> Vec<String>; }
pub fn secure_field_focused() -> bool;
pub fn read_document(path: &Path, max_chars: usize) -> anyhow::Result<Doc>; // PDF (PDFKit), txt/md/code, rtf/doc/docx (NSAttributedString), xlsx/csv (first sheets as TSV), pages/numbers → skip
```

## WS3 `crates/memory` (package `memory`)
Folder layout under `root` (the app passes `settings::dir().join("memory")`):
```
profile.md      # About you (preferences, role, name only if the user typed it)
notes.md        # Things you asked Kite to remember
howtos.md       # Learned how-tos (agents add, user can edit)
dictionary.md   # Words/names for speech recognition, one per line ("- word")
history/2026-11-26.md   # Conversation log: "### 14:03 · push-to-talk" + Q / A
```
Each fact is one line, `- text  ·  2026-11-26`.
```rust
pub enum Kind { Profile, Note, Howto, Dictionary }
pub struct Memory { /* root */ }
impl Memory {
    pub fn open(root: PathBuf) -> anyhow::Result<Self>;           // creates files with headers
    pub fn remember(&self, kind: Kind, text: &str) -> anyhow::Result<bool>;  // false if duplicate
    pub fn forget(&self, query: &str) -> anyhow::Result<Vec<String>>;        // removes matching lines (all kinds except history)
    pub fn recall(&self, query: &str, max: usize) -> Vec<String>;            // keyword match, ranked
    pub fn prompt_block(&self, max_chars: usize) -> String;                  // profile + notes (+ top howtos), newest kept
    pub fn dictionary(&self) -> Vec<String>;
    pub fn append_history(&self, mode: &str, q: &str, a: &str) -> anyhow::Result<()>;
    pub fn recent_history(&self, max_pairs: usize, within: Duration) -> Vec<(String, String)>;
    pub fn search_history(&self, query: &str, max: usize) -> Vec<HistoryHit>;
    pub fn files(&self) -> Vec<FileInfo>;                                    // for the Memory page
    pub fn read_file(&self, name: &str) -> anyhow::Result<String>;           // name relative to root; no ".."
    pub fn write_file(&self, name: &str, text: &str) -> anyhow::Result<()>;
    pub fn prune_history(&self, keep_days: u32) -> anyhow::Result<usize>;
}
pub fn job_memory_path(job_dir: &Path) -> PathBuf; // <job>/.kite/memory.md
```

## WS4 `browser/extension` + `crates/browser-bridge` (package `browser-bridge`)
- **Server:** the bridge listens on `127.0.0.1:47823` (fallback ports 47824–47826, written to `<data>/browser.addr`).
  - It accepts a WebSocket at `/ext` **only** with `Origin: chrome-extension://<KITE_EXT_ID>`. The ID is pinned by a `key` in the manifest.
- **Protocol:** JSON `{id, action, args, session}` → `{id, ok, data | error:{code,message}}`. Heartbeat ping every 20 s.
- **Rust API:**
```rust
pub struct Bridge;
impl Bridge {
    pub async fn start(data_dir: PathBuf) -> anyhow::Result<Arc<Bridge>>;
    pub fn status(&self) -> Status;                 // Status { connected, ext_version, browser, port }
    pub async fn call(&self, session: &str, action: &str, args: Value, timeout: Duration) -> Result<Value, BridgeError>;
    pub fn tool_specs() -> Vec<Value>;             // Codex dynamic tool specs, names "browser_navigate", …
    pub async fn handle_tool(&self, session: &str, name: &str, args: Value) -> Value; // returns tool output JSON text
}
```
- **Actions:** navigate, find_tab, list_tabs, list_browser_tabs, attach_tab, snapshot, click, fill, press, scroll, evaluate, screenshot (to a file path), upload, save_as_pdf, close_tab, close_session.
  - Snapshot returns an AX-like tree with `@eN` refs.
  - The extension refuses to fill password, OTP or credit-card fields.
- **Install:** the extension folder ships in `Kite.app/Contents/Resources/browser-extension/`. Settings shows "Load unpacked" steps and a live "Connected" status.

## WS5 `crates/agents` (package `agents`)
```rust
pub trait Host: Send + Sync + 'static {
    fn emit(&self, ev: JobEvent);                                           // to UI
    fn dynamic_tools(&self) -> Vec<Value>;                                  // kite.* + browser_* specs
    fn call_tool(&self, job: &JobId, name: &str, args: Value) -> BoxFuture<'static, Value>; // returns contentItems-ready JSON
    fn codex(&self) -> BoxFuture<'static, anyhow::Result<Arc<codex_rpc::CodexClient>>>;
}
pub struct JobSpec { pub title: String, pub task: String, pub context: Option<String>, pub images: Vec<PathBuf>,
                     pub routine: Option<RoutineId>, pub model: Option<String>, pub effort: Option<String> }
pub struct JobManager;
impl JobManager {
    pub fn new(host: Arc<dyn Host>, jobs_root: PathBuf /* ~/Kite/Jobs */, state_dir: PathBuf /* <data>/jobs */, cfg: AgentCfg) -> Arc<Self>;
    pub async fn spawn(&self, spec: JobSpec) -> anyhow::Result<JobId>;     // queued → running
    pub async fn cancel(&self, id: &JobId);
    pub async fn follow_up(&self, id: &JobId, text: String) -> anyhow::Result<()>;
    pub async fn answer(&self, id: &JobId, request: &str, answer: Answer);  // Answer::Approve | ApproveAlways | Deny | Text(String) | Choice(String)
    pub async fn resume(&self, id: &JobId) -> anyhow::Result<()>;          // cut_off → running (thread/resume)
    pub fn list(&self) -> Vec<JobSummary>;
    pub fn get(&self, id: &JobId) -> Option<JobDetail>;
    pub async fn delete(&self, id: &JobId);
    pub async fn restore(&self);                                            // at startup: running → cut_off
    pub fn routines(&self) -> Arc<Routines>;                                // add/update/remove/list/run_now, scheduler loop
    pub async fn daily_suggestions(&self, memory_block: String) -> anyhow::Result<Vec<Suggestion>>;
}
pub struct AgentCfg { pub max_running: usize /*4*/, pub model: String, pub effort: String, pub mcp_servers: serde_json::Map<String,Value>, pub apps_enabled: bool, pub skills_roots: Vec<PathBuf>, pub developer_instructions_extra: String, pub keep_days: u32 /*30*/ }
```
- **Thread config:**
  - `sandbox: workspaceWrite { writableRoots: [job_dir], networkAccess: true }`;
  - `approvalPolicy: "on-request"`;
  - shell, apply_patch, view_image and web_search=live on; `ephemeral: false`; cwd = job_dir.
- **JobEvent** goes to the UI as `{"type":"job", "job": JobSummary}`, and `{"type":"job_log","id","text"}` for the live log. A JobSummary has:
  - `{ id, title, status: "queued"|"running"|"needs_you"|"done"|"failed"|"cancelled"|"cut_off", created_at, started_at, finished_at }`;
  - `{ status_line, plan: [{step, status: "pending"|"in_progress"|"completed"}], folder }`;
  - `needs: [{ request, kind: "command"|"file_change"|"permissions"|"question"|"mac_step"|"elicitation"|"folder", text, detail, options: [..] }]`;
  - `result: { answer, artifacts: [path], next_actions: [..] } | null`;
  - `routine: id|null, error: string|null`.
- **Final message format:** the agent ends with these blocks, which the parser reads into `result`:
```
ANSWER: one or two sentences
ARTIFACTS:
- relative/or/absolute/path
NEXT_ACTIONS:
- short suggestion
```
- **Routines** (`<data>/jobs/routines.json`):
  - fields: `{id, title, task, schedule: {kind:"hourly"|"daily"|"weekdays"|"weekly", at:"HH:MM", weekday:0-6}, enabled, last_run, next_run, fails, paused_reason}`.
  - Scheduler: tick every 30 s; catch up once after sleep; pause after 3 consecutive non-offline failures.

## WS6 `crates/codex-rpc/src/apps.rs` + `crates/connectors` (package `connectors`)
```rust
// codex-rpc/src/apps.rs (methods on CodexClient, thin wrappers; verify shapes against the generated TS)
pub async fn apps_list(&self) -> Result<Vec<AppInfo>, RpcError>;          // app/list
pub async fn apps_installed(&self) -> Result<Vec<AppInfo>, RpcError>;     // app/installed
pub async fn plugins_list(&self) -> Result<Vec<Value>, RpcError>;         // plugin/list
pub async fn plugin_install(&self, id: &str) -> Result<Value, RpcError>;
pub async fn mcp_status(&self) -> Result<Vec<McpStatus>, RpcError>;       // mcpServerStatus/list
pub async fn mcp_oauth_login(&self, name: &str) -> Result<Value, RpcError>; // returns an auth URL to open
pub async fn mcp_reload(&self) -> Result<(), RpcError>;
pub async fn skills_list(&self) -> Result<Vec<Value>, RpcError>;
pub async fn skills_extra_roots(&self, roots: &[PathBuf]) -> Result<(), RpcError>;
pub async fn mcp_tool_call(&self, server: &str, tool: &str, args: Value) -> Result<Value, RpcError>; // direct call, no model
```
`connectors` crate:
```rust
pub struct McpEntry { pub name: String, pub kind: Stdio{command, args, env} | Http{url, headers, bearer_env}, pub enabled: bool }
pub struct Store; // <data>/connectors.json: Kite's MCP entries + suggest-connect snoozes
impl Store { open, list, add, remove, set_enabled, to_codex_mcp_config() -> Map<String,Value>, snooze(key, days), never(key), may_suggest(key) -> bool }
pub fn suggestion_for(bundle: Option<&str>, url_host: Option<&str>) -> Option<Suggest>; // {key, title, app_hint}
pub fn bundled_skills_dir(resources: &Path) -> PathBuf; // Kite.app/Contents/Resources/skills
```
Skills: `app/skills/<name>/SKILL.md`, with frontmatter `name` and `description`, and a body of 40–150 lines in our own words.

## WS7 `crates/mac-extras` (package `mac-extras`)
```rust
pub fn insert_text(text: &str) -> anyhow::Result<InsertMethod>; // AX set selected text, else clipboard paste (restore after 400 ms), events tagged with drive::KITE_EVENT_TAG value 0x4B495445
pub fn focused_is_secure() -> bool;
pub struct Quiet { pub on_call: bool, pub screen_sharing: bool, pub focus_mode: bool }
pub fn quiet_state(own_pid: i32, own_mic_active: bool) -> Quiet; // mic in use by another process; known call apps; screen-share heuristics; Focus (best-effort)
pub fn login_item_enabled() -> bool;
pub fn set_login_item(on: bool) -> anyhow::Result<()>; // SMAppService.mainApp
```

## WS8 UI files (no backend edits)
- **Settings pages:** `app/ui/pages/{jobs,routines,memory,connectors,browser,actions}.js` plus `pages.css`. Each exports `window.KitePages.<name> = { title, icon, render(rootEl, api) }`.
  - `api.invoke(cmd, args)` and `api.on(type, fn)` wrap Tauri; mocks are used when Tauri is absent.
- **Overlay:** `app/ui/overlay-agency.js` and `overlay-agency.css`. They expose `window.KiteAgency = { onEvent(ev), mount(rootEl, invoke) }` and handle the events below. Integration adds the script tags and forwards events.
- **Events (backend → UI, on the "ra" channel):**
  - `job`, `job_log`, `jobs` (full list);
  - `consent {id, title, detail, risky: bool, expires_ms}`, `consent_end {id, answer}`;
  - `drive {state: "driving"|"paused"|"stopped", text, step, max_steps}`;
  - `folder_access {folder}`;
  - `suggest_connect {key, title}`;
  - `suggestions [{id, title, task}]`;
  - `meeting {title, starts_at, join_url}`;
  - `quiet {on, reason}`;
  - `memory_changed {file}`.
- **Commands (UI → backend, invoke):**
  - jobs: `jobs_list`, `job_get{id}`, `job_cancel{id}`, `job_delete{id}`, `job_follow_up{id,text}`, `job_answer{id,request,answer}`, `job_resume{id}`, `job_open{id,path?}`, `job_spawn{title,task}`;
  - routines: `routines_list`, `routine_save{routine}`, `routine_delete{id}`, `routine_run{id}`;
  - memory: `memory_files`, `memory_read{name}`, `memory_write{name,text}`, `memory_forget{query}`;
  - connectors: `connectors_state` (→ {apps, plugins, mcp:[{name,kind,status,auth}], kite_mcp}), `connector_open{url}`, `mcp_add{entry}`, `mcp_remove{name}`, `mcp_login{name}`, `plugin_install{id}`, `suggest_answer{key,answer}`;
  - browser: `browser_status`, `browser_reveal_extension`;
  - consent and folders: `consent_answer{id,answer:"yes"|"always"|"no"}`, `drive_stop`, `folder_grant{folder}`.

## Change log
- 2026-11-26 v1.
- 2026-11-26 I1 (integration step 1):
  - Brain ops `remember(text, kind)` → `{t:"remember", text, kind: note|profile|dictionary|howto}` and `forget(query)` → `{t:"forget", query}`; handled in `app/src/core.rs`, never drawn.
  - New commands: `overlay_keyboard{on}`, `open_settings{page, job?}`, `folder_deny{folder}`, `connector_open{url}` (http/https only), `browser_reveal_extension`. Stubs with clean errors/empty results for every jobs/routines/connectors/browser/consent command until I2/I3 (`app/src/stubs.rs`).
  - `get_settings` gains `features: {memory, actions, jobs, routines, connectors, browser}` (false → the page shows a "coming" note).
  - `memory_files` items: `{name, title, kind, size, modified}` (`modified` = ms).
  - `folder_access.folder` is an absolute path (Desktop, Documents, Downloads or iCloud Drive); `folder_grant` accepts only those.
  - Codex toolless threads now default to `features.apps = false`; agent jobs and daily suggestions set `apps_enabled` explicitly.
- 2026-11-26 I2 (integration step 2):
  - Brain: `Lane::Agent` (router, `brain::is_agent_request`) and the op `job(title, task)` → `{t:"job", title, task}`; both start a job after a 4 s cancel window. The turn context gains a `Background jobs: …` line while jobs are active or finished < 30 min ago.
  - `agents::AgentCfg.config_overrides` (extra top-level Codex `config`, e.g. `apps.<id>.enabled=false`; a `plugins` table is merged with the screen-control plugins the manager switches off).
  - Command approvals: `Need.text` is the agent's reason (or "Run a command: …"), `Need.detail` is the exact command. `JobResult.answer`/`next_actions` are plain text (Markdown emphasis and links stripped).
  - Job dynamic tools: one `kite` namespace with `mac_step{step, app?, why?}`, `memory_remember{text}`, `memory_recall{query}`, `howto_save{text}`, `notify{text, speak?}` and every `browser_*` tool (`browser_screenshot`/`browser_save_as_pdf` take an optional `filename`; PDFs are always copied into the job folder).
  - New command `suggestions_get` → `[Suggestion]`. `job_cancel{id}` also takes a `launch-N` placeholder id. `browser_test` → `{ok, ms, title}`.
  - New events: `sfx {name}` (overlay chime), `announce {text, spoken}` (one line outside a turn), `browser_status {status}` (extension connected/disconnected), `connectors_changed`. Launch placeholders are `job` events with `launch: true`, status `queued` and a countdown `status_line` (overlay only).
  - `connectors_state` adds `loading` and `calendar {enabled, denied, next}`; MCP rows add `kite: bool`; the user's own Codex servers have status `configured`.
  - Settings: `apps_disabled: [app id]` (Kite-side switch), `meeting_card: bool` (true). `get_settings.features.{jobs,routines,connectors,browser}` are true; on the API-key route `features.jobs_note`/`routines_note` explain that jobs need Codex.
  - `connectors::catalog_hints()` lists the app/plugin names the suggest map can use.
- 2026-11-26 I3 (integration step 3):
  - Brain: `Lane::Drive` (router, `brain::is_drive_request`, `brain::is_do_it_for_me`; uses the draw lane's model) and `DRIVE_PROMPT` (the drive loop's own thread). New ops: `drive(goal)` → `{t:"drive", goal}`; `open_url(url)` → `{t:"open_url", url}`; `open_app(name)` → `{t:"open_app", name}`; `music(cmd, query?, {app?})` → `{t:"music", cmd: play|pause|toggle|next|previous|search, query, app: ""|spotify|music}`. Drive-loop only: `act({t, x, y, label, text, combo, dx, dy, path, url, name, ms, button, count, risky})` → `{t:"act", a:{…}}`, `done(text)` → `{t:"drive_done", text}`, `ask(text)` → `{t:"drive_ask", text}` (ignored in normal answers). Ops are handled in core, never drawn, and only for the user's own request (never "(walkthrough)" continuations).
  - `consent.expires_ms` is an absolute epoch ms. `consent_end.answer` ∈ yes|always|no|timeout|cancelled. `drive` gains an optional `label` (pill headline override, e.g. "Waiting for your yes").
  - New events: `speak {text, spoken}` (a drive line outside a turn; the overlay's Mac voice says it when `spoken` is false), `dictation {state: listening|inserting|done|refused|off, chars?, method?, note?}`, `talk_paused {on}`. `quiet {on, reason}` uses reason `call|share|focus` and is broadcast to every window (sounds.js mutes itself).
  - Commands: `consent_answer{id, answer}` and `drive_stop` are real; new `walk_do` (the walkthrough pill's "Do it for me") and `actions_status` → `{accessibility, can_post_events, input_monitoring, screen, login_item: enabled|not_registered|requires_approval|not_found|unavailable, quiet:{on, reason, detected, forced}, driving, consent_open}`. `get_settings` adds `login_item_status`; `features.actions` is true. `save_settings` registers/unregisters the login item when `open_at_login` changes (an error refuses the save) and applies `dictation_key` live.
  - `hotkey::InputEvent` gains `DictKey(bool)` and `DictAbort` (the dictation key alone, decided after 250 ms in core).
  - Agents: `mac_step` runs through the drive loop (one goal, ≤ 15 steps, the needs-you card is the yes; risky steps still ask). Its result text carries what was done and a fresh screenshot path; a busy screen or a recent "I'll do it" fails fast.
- 2026-11-26 review fixes (agents, connectors, browser; see REVIEW-agents.md "Fix log"):
  - `Need` gains `shown_at` (Unix ms, set by the job manager when the card goes up). New `NeedKind::BrowserTab` (`"browser_tab"`, host-owned, options `approve`/`deny`): "Let this job use your tab …?" / "Let this job run scripts in your tab …?".
  - Need `options` now decide "always": approvals offer `approve_always` only when it is safe (never for a file change with `grantRoot`, or a permissions request for a broad folder); the UIs show "Always…" only when it is offered. An elicitation whose options are exactly `approve`/`deny` is an approval (Approve / Deny buttons; `{choice:"deny"}` or a typed "no" declines).
  - `Answer::kind_str()` for logs. `JobManager::spawn_with_id` + `agents::manager::new_job_id()`; `JobManager::expire_routine_needs(max_age)`.
  - Jobs: a job waiting on the user (needs_you) holds no run slot (live turns capped at 3 × `max_running`). Routine needs unanswered for 3 h are declined. A skipped routine run is recorded: `Routine.skipped` (runs skipped in a row) and `last_error`. `routines.json` entries this build can't read are kept and written back; an unreadable file is copied to `routines.json.bad-<ts>` and not overwritten until the user saves a routine.
  - Job sandbox: only the job folder is writable (`exclude_tmpdir_env_var` / `exclude_slash_tmp` true, thread and turn); `TMPDIR`/`TMP`/`TEMP` = `<job>/.kite/tmp`. The user's MCP servers and plugins are read fresh at every job start; a failed `config/read` fails the start, a failed status list switches off every configured plugin; screen/browser-control plugins are matched by names and by their tools. Daily suggestions run with `features.apps = false` and the same switch-offs; `ThreadOptions::to_params` forces `apps = false` whenever `approvalPolicy` is `never`.
  - `job_open{id, path?, reveal?}`: plain documents inside the job folder open; apps, scripts, launchers, folders and listed files outside the folder are only revealed (`open -R`, with a toast). Browser copies into the job folder never follow a link (`O_CREAT|O_EXCL|O_NOFOLLOW`; "name 2.pdf" on a collision). Job tabs are closed (`close_session`) when a job ends: at once for routine jobs, after 15 min otherwise; also on delete. Cancel/delete/failure stops the job's on-screen step (`Drive::cancel_for_job`).
  - Browser bridge: one owner at a time. A newcomer gets `{"type":"busy"}` + close 4002 unless its hello has `takeover: true` (the popup's Reconnect) or the owner has been silent 30 s; standby is persisted in `chrome.storage.session`. `Bridge::handle_tool_with(session, name, args, trusted)`: model args starting with `kite_` are dropped; Kite passes `kite_tabs` / `kite_eval_tabs` (user-approved tab ids). Extension errors `needs_tab_ok` (attach_tab / find_tab active on a user tab), `needs_eval_ok` (evaluate in a borrowed tab); `kite_peek: true` describes the tab only. `find_tab {active:true}` refuses incognito tabs. `press` allows only Tab/Shift+Tab/Escape/Enter while a password/code/card field has focus; `evaluate` refuses pages with such fields. Upload denylist adds Kite's data folder, `Library/Containers`, `~/.config/gh`, `~/.git-credentials`, shell histories and more.
  - Connectors: stdio `env` and HTTP header values whose names look secret (`looks_secret`: KEY, TOKEN, SECRET, PASS…, COOKIE, SESSION…) go to the Keychain (account `<name>/env:KEY` or `<name>/header:Name`); `McpEntry.secret_keys` lists them; only `to_codex_mcp_config_inline` puts the values back. `write_atomic` temp names are unique per write.
