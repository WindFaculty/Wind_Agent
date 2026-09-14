//! Composition root internals (P12).
//!
//! ```text
//! runtime_builder   WindRuntime + RuntimeOptions + startup order
//! core_modules      RuntimeCore + CommandDispatcher (crate-visible only)
//! repositories      storage ownership/paths/durability
//! providers         catalog + provider adapters + gateway + agent runtime
//! tooling           tool pipeline + approvals + sandbox + coding loop
//! adapters          port adapters (workspace handle, spill, tool dispatch)
//! recovery          startup classification of durable state
//! session_commands  session lifecycle command handler
//! chat_commands     turn.submit/turn.cancel command handler
//! legacy            transitional pre-P12 handle (removed at P13)
//! ```

pub(crate) mod adapters;
pub(crate) mod chat_commands;
pub(crate) mod core_modules;
pub(crate) mod legacy;
pub(crate) mod providers;
pub(crate) mod recovery;
pub(crate) mod repositories;
pub(crate) mod runtime_builder;
pub(crate) mod session_commands;
pub(crate) mod tooling;

pub use chat_commands::ChatCommandHandler;
pub use runtime_builder::{Runtime, RuntimeOptions, WindRuntime};
pub use session_commands::SessionCommandHandler;
