//! agents: Kite's background jobs on the Codex App Server (see docs/plan/CONTRACTS.md, WS5).
//!
//! - [`JobManager`]: sandboxed, non-ephemeral Codex threads, one folder per job, a FIFO queue
//!   capped at `max_running`, live status/plan/log, "needs you" approvals and questions,
//!   follow-ups (steer or next turn), persistence with cut-off/resume, pruning.
//! - [`Routines`]: scheduled jobs (hourly/daily/weekdays/weekly).
//! - [`JobManager::daily_suggestions`]: three task ideas from the user's memory.
//!
//! Server requests: the app owns `CodexClient::take_server_requests()`; pass each request to
//! [`JobManager::handle_server_request`] first and handle whatever it hands back as before.

pub mod approvals;
pub mod folder;
pub mod manager;
pub mod prompt;
pub mod result;
pub mod routines;
pub mod rpc;
pub mod status;
pub mod store;
pub mod suggest;
pub mod types;

pub use folder::{job_memory_path, safe_title};
pub use manager::{JobManager, route_server_requests};
pub use result::{build_result, parse_blocks};
pub use routines::{Routine, Routines, RunKind, Schedule, ScheduleKind, next_after};
pub use types::*;
