//! Kite's client for the local Codex App Server: the "Route A" door to OpenAI models
//! through the user's ChatGPT sign-in. Codex owns login and tokens; we never read them.

pub mod apps;
pub mod client;
pub mod discover;
pub mod pool;
pub mod realtime;
pub mod thread;

pub use client::{AccountInfo, CodexClient, Notification, RpcError, ServerRequest, SpawnOptions, local_image, text_input};
pub use discover::{CodexBinary, find_codex};
pub use pool::{WarmPool, WarmThread};
pub use realtime::{RealtimeEvent, RealtimeStart, explain_realtime_error, sanitize_voice};
pub use thread::{ThreadOptions, TurnEvent, TurnOptions, TurnStream, WebSearch};
