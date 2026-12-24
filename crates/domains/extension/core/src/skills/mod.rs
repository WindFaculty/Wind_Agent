//! The skills of a profile: staged Git install, version history, bindings and
//! per-workspace switches.

mod install;
mod manager;
mod ops;
mod store;

pub use manager::{ConfirmedSkillInstall, DEFAULT_STAGING_TTL, SkillManager};
pub use store::SkillRestoreOutcome;
