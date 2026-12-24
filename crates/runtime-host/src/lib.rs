//! The process of the host: reads the command line, picks the protocol of the
//! client and serves it.
//!
//! Protocols v2 and v3 live here until they are removed; API v4 and everything
//! the host does live in `crates/host`.

pub mod exec;
pub mod host;
pub mod memory;
pub mod model;
pub mod profile_lock;
pub mod rpc;
pub mod stdio;
pub mod tool;
pub mod win32;

pub use windagent_clock::cron;
pub use windagent_code::codegraph;
pub use windagent_host_base::{
    acp, auto_routing, base, checkpoints, models, provider_probes, safety, session_config,
    settings_check, usage_ledger, work,
};
pub use windagent_host_core::{boot, conversation, git_sessions, recovery, setting, state};
pub use windagent_host_machines::{guest_io, maintenance, vm};
pub use windagent_host_orchestration::{desktop, orchestration, runs};
pub use windagent_host_schedules::{look_around, scheduler};
pub use windagent_host_sessions::{browser, changeset, files, lsp, sessions, subagents, workspace};
pub use windagent_host_v4 as v4;
pub use windagent_platform::supervisor;

/// What the domains and services ask of the host.
pub mod ports {
    pub use windagent_host_base::ports::scm;
    pub use windagent_host_sessions::ports::code;
}
