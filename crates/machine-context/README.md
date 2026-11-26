# machine-context (WS2)

What is on the Mac right now, for the model's turn context. Private; see `docs/plan/CONTRACTS.md`.
Everything is **sync** (AX IPC + file IO): call it from `spawn_blocking`. Needs **Accessibility**
(without it, only the front app, the app list and `read_document` work).

## API
- `gather(&GatherOpts, skip_pid) -> MachineContext` — front app (skips `skip_pid`/self → next app by
  window order), window title, `document` (AXDocument → `read_document`), `page` (browsers: AXURL or
  address bar, title, page text via AX text markers, else a budgeted tree walk), `selection` (+300 chars
  around), `secure_field_focused`, `apps_open` (newest first). AX work bounded by `budget_ms`
  (per-call messaging timeouts ≤150 ms; gives up after 2 timeouts). Extra fields: `document_path`,
  `document_error`, `document_access_denied` (→ folder-access card), `ax_trusted`, `elapsed_ms`.
- `gather_for_pid(&GatherOpts, pid)` — same for a specific app.
- `render_for_prompt(&ctx, max_chars) -> Vec<String>` — labelled lines, total ≤ `max_chars`; never
  includes text from a secure field.
- `read_document(path, max_chars) -> Result<Doc>` — PDF (PDFKit), text/Markdown/code/CSV/JSON (UTF-8
  lossy, UTF-16 BOM), RTF/RTFD/DOC/DOCX/ODT (NSAttributedString), HTML (own stripper, no WebKit),
  xlsx (built-in zip + XML → TSV). Refuses > 50 MB, iWork, binaries and credential files
  (`.env`, keys…). LRU cache by (path, mtime, size). Errors downcast to `ReadError`.
- `elements_in_rect((x,y,w,h), max) -> Vec<ElementInfo>` — AX role/label/value/url/frame in a region
  (global top-left points), ≤ ~300 ms. Secure values are never read.
- `RecentApps::open(path)`, `.record(bundle, name)`, `.top(n)` — 30-day rolling JSON store.
- `secure_field_focused()` — AX role/subrole, falling back to `IsSecureEventInputEnabled`.

## Test
- `cargo test -p machine-context` — rendering, truncation, recent apps, documents (generated txt, md,
  csv, json, rtf, html, xlsx, pdf), zip/xml, URL parsing, budget.
- `cargo run -p machine-context --example selftest` — live AX on its own window (no permission needed).
- `cargo run -p machine-context --example probe -- [--delay 3] [--render] [--rect x,y,w,h] [--doc path]`
  — run from a terminal that has Accessibility to see real apps (prints ≤ 80 chars of any text).
