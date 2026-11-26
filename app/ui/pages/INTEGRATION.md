# WS8 UI: integration guide

> For the WS9 integrator. WS8 owns only `app/ui/pages/**`, `app/ui/overlay-agency.{js,css}` and
> `app/ui/overlay-agency-demo.html`. Nothing in `settings.*` or `overlay.*` was edited. The steps below
> are the only edits those files need.

## 1. Files

| File | What it is |
|---|---|
| `pages/pages.css` | Styles for all six pages. Uses the `settings.css` tokens; every class is `kp-` prefixed. |
| `pages/kit.js` | Shared helpers (`window.KitePagesKit`): DOM builder (text only, never `innerHTML` with data), icons, time formatting, toast, `<dialog>` modal and confirm. |
| `pages/host.js` | `window.KitePagesHost`: builds the `api` object and lazily mounts pages into `section.page[data-page=…]`. |
| `pages/mock.js` | An in-browser fake backend. Used **only** when `window.__TAURI__` is absent (demo, or `settings.html` opened in a browser). Safe to ship; it is inert inside Tauri. |
| `pages/{jobs,routines,memory,connectors,browser,actions}.js` | One page each: `window.KitePages.<name> = { title, icon, render(rootEl, api) }`. |
| `pages/demo.html` | Harness: `settings.css` + all pages on the mock backend, with streaming fake job events. |
| `overlay-agency.js` / `overlay-agency.css` | `window.KiteAgency = { mount, onEvent, hitRects }`: job chips and cards, consent card, drive glow and pill, side cards, meeting and quiet chips. |
| `overlay-agency-demo.html` | Harness for the overlay parts on a fake desktop (`?scene=all|consent|risky|drive|paused|result|more|question|live`, `&notch=1`). |

## 2. `settings.html`

**a. Stylesheet:** add this right after the existing `settings.css` link.
```html
<link rel="stylesheet" href="pages/pages.css">
```

**b. Nav entries:** add these to `<nav class="nav">`. Suggested place: after Home, before Voice (the agency pages are used most). The icons match the existing set (24×24, stroke only).
```html
      <a href="#jobs" data-page="jobs">
        <svg class="ico" viewBox="0 0 24 24"><path d="M4 8.5 12 4.5l8 4-8 4z"/><path d="m4 12.5 8 4 8-4"/><path d="m4 16.5 8 4 8-4"/></svg>
        <span>Jobs</span>
        <span class="nav-badge hidden" id="navJobsBadge"></span>
      </a>
      <a href="#routines" data-page="routines">
        <svg class="ico" viewBox="0 0 24 24"><path d="M20 12a8 8 0 1 1-2.34-5.66"/><path d="M20 4.5v4h-4"/><path d="M12 8v4.2l2.6 1.6"/></svg>
        <span>Routines</span>
      </a>
      <a href="#memory" data-page="memory">
        <svg class="ico" viewBox="0 0 24 24"><path d="M6 4.5h9.5L19 8v11a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 19V6a1.5 1.5 0 0 1 1-1.5z"/><path d="M15 4.5V8.5h4"/><path d="M8.5 12.5h7M8.5 16h5"/></svg>
        <span>Memory</span>
      </a>
      <a href="#connectors" data-page="connectors">
        <svg class="ico" viewBox="0 0 24 24"><rect x="3.5" y="3.5" width="7" height="7" rx="2"/><rect x="13.5" y="3.5" width="7" height="7" rx="2"/><rect x="3.5" y="13.5" width="7" height="7" rx="2"/><path d="M17 14v6M14 17h6"/></svg>
        <span>Connectors</span>
      </a>
      <a href="#browser" data-page="browser">
        <svg class="ico" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17"/><path d="M12 3.5c2.4 2.4 3.5 5.3 3.5 8.5s-1.1 6.1-3.5 8.5c-2.4-2.4-3.5-5.3-3.5-8.5s1.1-6.1 3.5-8.5z"/></svg>
        <span>Browser</span>
      </a>
      <a href="#actions" data-page="actions">
        <svg class="ico" viewBox="0 0 24 24"><path d="M7 4.2 18.2 12l-5 .9-2.8 4.6z"/><path d="m13.2 12.9 3.6 5.6"/><path d="M4 9.5 2.8 9M5.2 5.2 4.4 4.4M9.5 4 9 2.8"/></svg>
        <span>Actions</span>
      </a>
```
`#navJobsBadge` shows how many jobs need you. `host.js` fills it in, using the existing `.nav-badge` style.

**c. Sections:** add these empty sections inside `<main class="scroll" id="scroll">`, next to the others. Pages render into them the first time they are shown.
```html
      <section class="page" data-page="jobs"></section>
      <section class="page" data-page="routines"></section>
      <section class="page" data-page="memory"></section>
      <section class="page" data-page="connectors"></section>
      <section class="page" data-page="browser"></section>
      <section class="page" data-page="actions"></section>
```

**d. Scripts:** add these after `<script src="settings.js"></script>`. Keep this order.
```html
<script src="pages/kit.js"></script>
<script src="pages/mock.js"></script>
<script src="pages/host.js"></script>
<script src="pages/jobs.js"></script>
<script src="pages/routines.js"></script>
<script src="pages/memory.js"></script>
<script src="pages/connectors.js"></script>
<script src="pages/browser.js"></script>
<script src="pages/actions.js"></script>
<script>KitePagesHost.autoMount();</script>
```

## 3. `settings.js` (one line)
Add the six names to `PAGES`, or `go()` sends those hashes back to Home:
```js
const PAGES = ["home", "jobs", "routines", "memory", "connectors", "browser", "actions", "voice", "models", "connection", "permissions", "shortcuts", "advanced"];
```
Nothing else is required:
- **Events:** `host.js` makes its own `api`. In Tauri it calls `__TAURI__.core.invoke`, and it subscribes once to the `"ra"` channel with `__TAURI__.event.listen` (allowed by `core:default`). So **settings.js does not need to forward events**.
- **Already listening to `"ra"` in settings.js?** If you would rather keep a single listener, forward each payload with `KitePagesHost.api().emit(payload)`, and delete the listen call in `createApi()`.
- **Navigation and visibility:** `autoMount()` watches `hashchange`. It calls `render(section, api)` once per page, then the page's `show()` and `hide()` hooks on later visits. The hooks re-fetch data and pause timers and polls.
- **Manual control:** use `KitePagesHost.mount(name, el)`. It returns the page handle `{show, hide, destroy, …}`. The Jobs handle also has `open(jobId)`.
- **Toasts:** pages use the existing `#toast` element and its `.toast.show` / `.error` styles.
- **Layout:** pages respect `.page { max-width: 640px }` and work down to the 640 px window minimum.

## 4. `overlay.html` and `overlay.js`

**a. `overlay.html`:** add the stylesheet after `overlay.css`, add the root element (anywhere in `<body>`, e.g. after `#pills`), and load the script **before** `overlay.js`.
```html
<link rel="stylesheet" href="overlay-agency.css">
…
<div id="agency"></div>
…
<script src="sounds.js"></script>
<script src="sketch.js"></script>
<script src="overlay-agency.js"></script>
<script src="overlay.js"></script>
```
`.ka` sits at z-index 56: above cards and trails, below `#notch` (60). The drive pill is at z 3 inside `.ka`, which puts it above the chips.

**b. `overlay.js`:** make three small edits.
```js
// 1) in reportHits(), before invoke("overlay_hit_rects", …): merge our clickable rects
if (window.KiteAgency) rects.push(...window.KiteAgency.hitRects());

// 2) at the top of handle(ev): forward every event (KiteAgency ignores types it doesn't know)
if (window.KiteAgency) window.KiteAgency.onEvent(ev);

// 3) in init(), after the "ra" listen line: mount, wired to the existing click-through mechanism
if (window.KiteAgency) window.KiteAgency.mount($("agency"), invoke, {
  onHitsChanged: reportHits,                       // re-report rects whenever chips/cards move
  onOpenJob: (id) => invoke("open_settings", { page: "jobs", job: id }),   // optional, see §5
  onWantsKeyboard: (on) => invoke("overlay_keyboard", { on }),             // optional, see §5
});
```
**How click-through works:**
- The overlay window ignores the mouse except inside the rects reported through `overlay_hit_rects`. Rust checks them on every cursor move in `core.update_click_through`.
- `overlay_hit_rects` **replaces** the whole set, which is why our rects must be merged inside `reportHits()`, not reported separately.
- Every clickable chip, card and button in `.ka` has the class `.ka-hit`. `hitRects()` returns their bounding rects in overlay-local CSS px.
- `onHitsChanged` fires on the next frame and again after ~360 ms, once enter/leave transitions settle.
- The drive glow and quiet indicator are `pointer-events: none`, so they never block clicks. The exception is the icon-only quiet chip, which is a hit only so its tooltip shows.

**Sounds:**
- `KiteAgency` calls `window.sfx(name)` from `sounds.js`. It uses `"ping"` when a job needs you, `"done"` when a job finishes, `"error"` when one fails, `"card"` for the consent and folder cards, and `"pop"` for suggestions.
- Pass `opts.sfx` to override this.
- It plays nothing while a `quiet {on:true}` event is active. `sounds.js`'s own on/off and volume settings still apply.

**Notch:** the drive pill uses the same notch rule as `overlay.js` (aspect ratio ≈ 1.54, or `?notch=1/0`). On a notched screen it splits its content around the cut-out.

## 5. Commands the UI invokes (UI → backend)
Everything in CONTRACTS.md is used as written. **New** means it is not in CONTRACTS yet; please add it to the change log. Every **new** command is optional: if it is missing, the UI degrades gracefully. The exception is `app_set_enabled`, which the app toggle needs to work.

### Jobs
| Command | Args | Returns | Notes |
|---|---|---|---|
| `jobs_list` | — | `[JobSummary]` | Also called by `KiteAgency.mount`. |
| `job_get` | `{id}` | `JobSummary & { task: string, log: string[] \| string }` | `log` is the recent log lines (newest last). `task` is the original request. |
| `job_spawn` | `{title, task}` | `id` | The title is derived from the task (≤ 60 chars) by the UI. It is also used by "Do it" on suggestion cards. |
| `job_cancel` / `job_delete` / `job_resume` | `{id}` | — | Delete asks first in the UI. The copy promises that the job folder stays on disk. |
| `job_follow_up` | `{id, text}` | — | Used by the follow-up box and by the next-action buttons (the text is the action). |
| `job_answer` | `{id, request, answer}` | — | `answer` is `"approve"` \| `"approve_always"` \| `"deny"` \| `{"text": "…"}` \| `{"choice": "…"}`. This is serde's default external tagging of `enum Answer { Approve, ApproveAlways, Deny, Text(String), Choice(String) }` with `#[serde(rename_all = "snake_case")]`. "Always" means for this job only. For `mac_step`, "I'll do it myself" sends `"deny"`. |
| `job_open` | `{id, path?, reveal?}` | — | No `path`: open the job folder in Finder. With `path`: open the file. **New flag:** `reveal: true` means show the file in Finder (`open -R`). |
| `open_settings` *(new, optional)* | `{page, job?}` | — | Only if you pass `onOpenJob`. Focus the settings window, then emit `{type:"open_job", id}`; the Jobs page opens that job's detail view. |

### Routines
| Command | Args | Returns |
|---|---|---|
| `routines_list` | — | `[Routine]` (CONTRACTS shape; `next_run`/`last_run` as epoch s/ms or ISO) |
| `routine_save` | `{routine}` | The saved `Routine` (with `id` and a recomputed `next_run`). A new routine is sent **without** `id`. Resume = save with `enabled:true, paused_reason:null, fails:0`. Hourly routines send `at:"00:MM"` (minute past the hour). |
| `routine_delete` / `routine_run` | `{id}` | — |

### Memory
| Command | Args | Returns |
|---|---|---|
| `memory_files` | — | `[{name, size?, modified?}]`. `name` is relative to the memory root: `profile.md`, `notes.md`, `howtos.md`, `dictionary.md`, `history/YYYY-MM-DD.md` (strings are accepted too). |
| `memory_read` | `{name}` | `string` |
| `memory_write` | `{name, text}` | — |
| `memory_forget` | `{query}` | `[string]`: the removed lines (shown struck through) |

### Connectors
| Command | Args | Returns / notes |
|---|---|---|
| `connectors_state` | — | `{ signed_in?: bool, error?: string, apps: [AppInfo], plugins: [{id, name, description, installed}], mcp: [{name, kind:"stdio"\|"http", command?, url?, status, auth, tools?, error?}], kite_mcp: [name \| McpEntry] }`. If `signed_in:false`, the page shows "Sign in to ChatGPT in Kite first" with a button to `#connection`. **AppInfo** may use Codex's camelCase: `id, name, description, logoUrl, logoUrlDark, installUrl, isAccessible` (= connected), `isEnabled`. snake_case is accepted too. `status` ∈ connected/ready/running/starting/failed/error/disabled. `auth` containing `needs`/`login`/`required`/`expired` shows **Sign in**; `ok`/`signed_in` shows "Signed in". Only names in `kite_mcp` get a Remove button; others are labelled "from Codex config". |
| `connector_open` | `{url}` | Opens the URL in the default browser. Used for app `installUrl`, OAuth URLs and meeting join links (http/https only; the UI checks). |
| `app_set_enabled` *(new)* | `{id, enabled}` | The "use in Kite" switch for a connected app. Store it in Kite's settings and filter the apps passed to agent threads. |
| `plugin_install` | `{id}` | — |
| `mcp_add` | `{entry}` | See below. Throw a readable error string on a duplicate name or a bad entry; the dialog shows it inline. |
| `mcp_remove` | `{name}` | — |
| `mcp_login` | `{name}` | `{url}` (also accepts `auth_url` or `authorizationUrl`). The UI opens it with `connector_open`. If the backend opens the browser itself, return `null`. |
| `suggest_answer` | `{key, answer: "connect" \| "not_now" \| "never"}` | From the overlay suggest-connect card. |

`mcp_add` **entry** sent by the Add-server dialog:
```json
{ "name": "sentry", "enabled": true, "transport": "stdio", "command": "npx", "args": ["-y", "@x/server"], "env": {"KEY": "value"} }
{ "name": "sentry", "enabled": true, "transport": "http",  "url": "https://mcp.sentry.dev/mcp", "headers": {"X-Team": "design"}, "bearer_token": "…" }
```
- `name` matches `^[A-Za-z0-9_-]{1,40}$`.
- `url` is https, or http only for localhost.
- The command line is split with simple quoting.
- `bearer_token` is optional. Map it onto `McpEntry::Http { bearer_env }`: store the token in Kite's settings (never log it), and pass it to Codex through that env var.

### Browser
| Command | Args | Returns |
|---|---|---|
| `browser_status` | — | `{connected, browser?, browser_version?, ext_version?, port?, error?}`. Polled every 5 s while the page is visible, and every 2 s for a minute after "Show extension folder". |
| `browser_reveal_extension` | — | — (reveal `Kite.app/Contents/Resources/browser-extension/` in Finder) |
| `browser_test` *(new, optional)* | — | `{ok: true, ms?}` or throws. Suggested: open a `data:` page in the Kite tab group, snapshot it, close it. |

### Overlay
| Command | Args | Notes |
|---|---|---|
| `consent_answer` | `{id, answer: "yes" \| "always" \| "no"}` | "Always for 10 min" is hidden on `risky:true` cards (risky steps always need their own yes). |
| `drive_stop` | `{}` | The ■ button on the drive pill. |
| `folder_grant` | `{folder}` | "Allow access". |
| `folder_deny` *(new, optional)* | `{folder}` | "Not now". Errors are ignored. It is **never** sent as `folder_grant`. |
| `overlay_keyboard` *(new, optional)* | `{on}` | Called when an overlay text box (an answer to a question, or a follow-up) gains or loses focus. The overlay panel must become key for typing to reach it. Without this, the buttons and voice still work. |
| `job_answer`, `job_cancel`, `job_follow_up`, `job_open`, `job_spawn`, `connector_open`, `suggest_answer`, `jobs_list` | as above | |

## 6. Events the UI listens to ("ra" channel)
| Event | Consumers | Notes |
|---|---|---|
| `job {job: JobSummary}` | Jobs page, overlay, nav badge | Merged by `id`. Overlay chips show `running`/`queued`/`needs_you`, plus `done`/`failed` for 8 s after the transition (kept while hovered or while a follow-up box is open). |
| `jobs {jobs: [JobSummary]}` | same | The full list (`list` is accepted too). Deleted jobs disappear. |
| `job_log {id, text}` | Jobs detail | Appended live (multi-line text is split); the view auto-scrolls unless you scrolled up. Logs are kept only for jobs opened in Settings, and `job_get` seeds them. |
| `consent {id, title, detail, risky, expires_ms}` | overlay | `expires_ms` may be an **absolute epoch ms** (> 1e12) or a **duration in ms**; missing means 30 s. The card removes itself 1.5 s after expiry if no `consent_end` arrives. |
| `consent_end {id, answer}` | overlay | Green flash for yes/always, fade otherwise. |
| `drive {state, text, step, max_steps}` | overlay | `driving` shows the glow and the "Kite is driving · esc to stop" pill with step `n/max`. `paused` shows the amber glow and "Paused — you moved the mouse". `stopped` shows "Done · text" for 1.8 s, then hides. |
| `folder_access {folder}` | overlay side card | |
| `suggest_connect {key, title, app_hint?, body?}` | overlay side card | The title is shown as "Connect {title}?" unless it already starts with "Connect". |
| `suggestions {items: [{id, title, task}]}` | overlay "Ideas for today" | `suggestions`/`list` keys are accepted too; max 3. |
| `meeting {title, starts_at, join_url}` | overlay chip | `starts_at` may be epoch s, epoch ms or ISO. Live countdown; turns green within 60 s; hides 10 min after start. Send `{type:"meeting"}` with no title to clear it. |
| `quiet {on, reason}` | overlay chip | `reason`: `call`, `share`/`screen_share`, `focus`/`dnd`, or free text. |
| `memory_changed {file}` | Memory page | Reloads the list. Reloads the open file, or shows "changed outside" if there are unsaved edits. |
| `settings {settings}` *(existing)* | Actions page | Refreshes, unless a control on the page has focus. |
| `connectors_changed` *(new, optional)* | Connectors page | Reload. |
| `routines {routines}` *(new, optional)* | Routines page | Replaces the list (e.g. after a scheduled run updates `last_run`). |
| `open_job {id}` *(new, optional)* | Jobs page | Opens that job's detail view (see `open_settings`). |

## 7. Settings keys (Actions page)
The page uses the same mechanism as settings.js: `get_settings` → object, and `save_settings {patch}` → full settings object, which is also broadcast as the `settings` event. Add these to `app/src/settings.rs` with `#[serde(default = …)]` so old files load, and include them in `for_ui()`.

| Key | Rust type | Default | UI |
|---|---|---|---|
| `drive_remember_yes` | `bool` | `true` | "Remember my yes for 10 minutes". "Always ask before acting" is shown locked on; it is not a setting. |
| `drive_max_steps` | `u32` | `40` | Select: 20 / 40 / 60 / 100 |
| `dictation_key` | `String` | `"right_option"` | `"right_option"` \| `"right_command"` \| `"fn"` \| `"off"`. A warning shows if it clashes with the `hotkey` `"right_command"`. |
| `quiet_on_calls` | `bool` | `true` | |
| `quiet_on_share` | `bool` | `true` | |
| `quiet_on_focus` | `bool` | `false` | |
| `open_at_login` | `bool` | `false` | The backend should call `mac_extras::set_login_item` on change. |
| `user_name` | `String` | `""` | Saved on blur or Enter. Never auto-filled. |
| `agents_max_running` | `u32` | `4` | Select 1–6 |
| `agents_keep_days` | `u32` | `30` | Select 7 / 30 / 90 / 365 |
| `agents_model` | `String` | `""` | `""` = "Same as Deep thinking". Options come from `model_choices` (already in `get_settings`). |

## 8. Testing
- **Settings pages:** open `app/ui/pages/demo.html#jobs` in a browser (any page hash works).
  - Flags: `?job=j3` opens a job's detail view, `?nostream` freezes the fake events, `?signedout`, `?browser=off`, `?jobs=empty`, `?routines=empty`, `?edit=r3`, `?mem=notes.md`, `?dialog=mcp`.
- **Overlay:** open `app/ui/overlay-agency-demo.html?scene=all`. The other scenes are `consent`, `risky`, `drive`, `paused` (add `&notch=1`), `result`, `more`, `question` and `live` (a timed sequence).
- **Light and dark:** both follow `prefers-color-scheme`, as settings.css does. Overlay parts are always dark glass, like the existing overlay.
- **Checks already run:** `node --check` passes on all JS. There are no console errors in either harness. An XSS probe (a job title, plan step or question with `<img onerror>` or `<script>`) renders as text in both the pages and the overlay.
