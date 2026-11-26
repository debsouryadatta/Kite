//! connectors: Kite's connector layer (see docs/plan/CONTRACTS.md, WS6).
//!
//! - [`Store`]: `<data>/connectors.json` with Kite's own MCP entries (tokens in the Keychain),
//!   the per-thread Codex `mcp_servers` table, and suggest-connect snoozes.
//! - [`suggestion_for`]: front app / site → the Codex app or Kite skill to suggest.
//! - [`bundled_skills_dir`], [`skill_roots`], [`list_skills`]: Kite's skill playbooks.
//!
//! The Codex side (app/list, plugin/install, mcpServerStatus/list, OAuth…) is in
//! `codex_rpc::apps`.

pub mod secrets;
pub mod skills;
pub mod store;
pub mod suggest;

pub use secrets::{KEYCHAIN_SERVICE, Keychain, MemorySecrets, SecretStore};
pub use skills::{SkillDoc, bundled_skills_dir, list_skills, parse_skill, skill_roots};
pub use store::{
    HttpAuth, McpEntry, McpKind, Store, SuggestAnswer, TOKEN_ENV_PREFIX, check_name_free, resolve_command, token_env_var,
    validate_url,
};
pub use suggest::{Suggest, catalog_hints, known_keys, suggestion_for};
