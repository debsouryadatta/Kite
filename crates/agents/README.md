# agents

Kite's background jobs on the Codex App Server (WS5 in `docs/plan/CONTRACTS.md`).

Each job runs on a **non-ephemeral Codex thread**:
- **Folder and sandbox:**
  - cwd is `<jobs_root>/<YYYY-MM-DD> <title>/`;
  - the sandbox is `workspace-write` with the job folder (plus tmp) writable and the network on;
  - `approvalPolicy: on-request`.
- **Tools:**
  - shell, apply_patch, view_image and live web search;
  - Kite's MCP servers from `AgentCfg`. The user's own Codex MCP servers are switched off, and so are screen-control plugins;
  - Codex apps when `apps_enabled` is on;
  - the host's dynamic tools, plus two built-in tools: `ask_user` and `set_plan`.
- **Results:** the agent ends with `ANSWER:`, `ARTIFACTS:` and `NEXT_ACTIONS:` blocks, which are parsed into `JobSummary.result`.

## API
- `JobManager::new(host, jobs_root, state_dir, cfg)`.
- Jobs:
  - `spawn`, `cancel`, `follow_up` (steers the turn, otherwise runs it as the next turn), `answer`, `resume`;
  - `list`, `get`, `search`, `delete` / `delete_with_folder`;
  - `restore`, which marks running jobs `cut_off` and starts the routine scheduler.
- Other calls: `prune`, `flush`, `set_cfg`, `add_need` / `resolve_need` (for host-owned needs such as `mac_step` and `folder`), and `daily_suggestions`.
- `handle_server_request(req) -> Option<ServerRequest>` takes job requests and hands back anything else. `route_server_requests` is for apps that don't own a request loop.
- `routines()` returns `Routines`, with `list`, `get`, `save`, `remove`, `set_enabled`, `run_now`, `tick` and `start`. They are stored in `<state_dir>/routines.json`.
- `Host` is the app side: `emit`, `dynamic_tools`, `call_tool` and `codex`, plus the optional `memory_block` and `on_answer`.
- `JobEvent::to_json()` produces the UI events `{"type":"job"|"job_log"|"jobs"|"routines",…}`.
- Job state is saved to `<state_dir>/<id>.json`, written atomically 250 ms after each change.

## Test
```
cargo test -p agents                                   # unit tests (no Codex needed)
cargo run -p agents --example probe                     # real Codex
KITE_AGENTS_E2E=1 cargo test -p agents --test e2e -- --nocapture
```
The probe needs your Codex sign-in and uses the cheap `gpt-6-luna` model (`KITE_PROBE_MODEL` overrides it). It checks four things:
1. A job writes `hello.md` inside its folder.
2. A follow-up after a simulated restart works (`thread/resume`).
3. A write to `~/Desktop/kite-test.txt` triggers an approval, the probe answers Deny, and nothing is written.
4. `daily_suggestions` returns three ideas.
