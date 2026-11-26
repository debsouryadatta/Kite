# connectors

Kite's connector layer (WS6). The Codex calls live in `codex_rpc::apps`. This crate covers the
parts Kite owns.

- `Store::open(<data>/connectors.json)` holds Kite's own MCP entries and the suggest-connect state.
  - Entries are `stdio` (command, args, env, cwd) or `http` (url, headers, auth = none | token | env_var | oauth).
  - Writes are atomic and the file is 0600. Bearer tokens go in the Keychain (service `Kite MCP token`) and never in the JSON.
  - `add` / `update` / `remove` / `set_enabled` / `set_token` / `list` / `get`.
- `Store::to_codex_mcp_config()` builds the `config.mcp_servers` table for `thread/start`.
  - Stored tokens are sent as `bearer_token_env_var = KITE_MCP_TOKEN_<NAME>`. Spawn the Codex app-server with `Store::secret_env()` in its environment.
  - `to_codex_mcp_config_inline()` puts `Authorization: Bearer …` in `http_headers` instead, so no respawn is needed.
- Suggest-connect state:
  - `snooze` / `never` / `allow_again` / `may_suggest` / `mark_suggested` / `try_suggest` / `answer(key, Connect|NotNow|Never)`;
  - a global limit of 1 card per day; Not now = 7 days, Connect = 30 days quiet.
- `suggestion_for(bundle, host_or_url)` returns `Suggest { key, title, app_hint, plugin_hint, skill }`. Use `Suggest::matches_app_name(&app.name)` against `app/list`.
- Skills:
  - `bundled_skills_dir(resources)` is `Kite.app/Contents/Resources/skills`;
  - `skill_roots(bundled, home)` gives the roots for `skills/extraRoots/set`;
  - `list_skills` / `parse_skill` read them.
- Checks: `check_name_free(name, user_server_names)`, `validate_url`, `resolve_command`.

Test:
```sh
cargo test -p connectors
cargo run -p connectors --example probe   # live and read-only: real codex app-server, prints counts and names
```
The unit tests cover the store (atomic writes, a Keychain mocked by `MemorySecrets`, corrupt files, token rules), the exact Codex config shape, the suggestion map, and every `app/skills/*/SKILL.md`.
