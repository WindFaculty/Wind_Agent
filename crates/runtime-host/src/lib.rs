//! The process of the host: reads the command line, takes the profile and
//! serves API v4. Everything the host does lives in `crates/host`.

pub mod profile_lock;
pub mod stdio;

pub use windagent_clock::cron;
pub use windagent_code::codegraph;
pub use windagent_host_base::{
    acp, auto_routing, base, checkpoints, models, provider_probes, safety, settings_check,
    usage_ledger, work,
};
pub use windagent_host_core::{boot, conversation, git_sessions, recovery, setting, state};
pub use windagent_host_machines::{guest_io, maintenance, vm};
pub use windagent_host_orchestration::{desktop, orchestration, runs};
pub use windagent_host_schedules::{look_around, scheduler};
pub use windagent_host_sessions::{
    browser, changeset, code, files, sessions, subagents, workspace,
};
pub use windagent_host_v4 as v4;
pub use windagent_platform::supervisor;

/// What the domains and services ask of the host.
pub mod ports {
    pub use windagent_host_base::ports::scm;
}
