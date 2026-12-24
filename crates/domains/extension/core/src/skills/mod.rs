//! Agent Skills: discovery from workspace/profile/bundled sources, parsing
//! and rendering `SKILL.md`, staged Git install, version history, bindings
//! and per-workspace switches.

mod catalog;
mod discovery;
mod format;
mod install;
mod manager;
mod ops;
mod store;

pub use catalog::*;
pub use discovery::*;
pub use format::*;
pub use manager::{ConfirmedSkillInstall, DEFAULT_STAGING_TTL, SkillManager};
pub use store::SkillRestoreOutcome;
