//! Command hooks (DES-G5-109, DES-G5-110, SEC-G5-003, ADR-G5-004).
//!
//! Profile hooks need no approval. Workspace hooks come from
//! `.claude/settings.json` and run only once the user approved the command
//! together with every script in the workspace that it refers to.
//!
//! Every hook runs through [`ProcessSupervisor::run_short_lived`] in its own
//! Job Object with a whitelisted environment and a time limit per event.
//!
//! [`ProcessSupervisor::run_short_lived`]: windagent_platform::supervisor::ProcessSupervisor::run_short_lived

mod answer;
mod approval;
mod command;
mod hook;
mod load;
mod ops;
mod runner;
mod scripts;
mod view;

#[cfg(test)]
mod tests;

pub use answer::HookAnswer;
pub use approval::HookApprovalStore;
pub use hook::{HookEvent, NormalizedHook};
pub use load::{LoadedHooks, load_merged_hooks, load_profile_hooks, load_workspace_hooks};
pub use ops::{ApprovedHook, HookList};
pub use runner::{HookCall, HookListener, HookRan, HookRunner};
pub use scripts::{
    HOOK_SCRIPT_MAX_BYTES, ScriptAnalysis, analyze_command_scripts, compute_approval_hash,
};
pub use view::{build_hook_view, disabled_key, is_hook_disabled};
