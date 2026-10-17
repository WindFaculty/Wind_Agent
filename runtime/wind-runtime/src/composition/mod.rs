//! Composition root internals (P12).
//!
//! ```text
//! runtime_builder   WindRuntime + RuntimeOptions + startup order
//! core_modules      RuntimeCore + CommandDispatcher (crate-visible only)
//! delegation_service  startup recovery + live runtimes + the driver loop
//! repositories      storage ownership/paths/durability
//! providers         catalog + provider adapters + gateway + agent runtime
//! tooling           tool pipeline + approvals + sandbox + coding loop
//! adapters          port adapters (workspace handle, spill, tool dispatch)
//! recovery          startup classification of durable state
//! session_commands  session lifecycle command handler
//! chat_commands     turn.submit/turn.cancel command handler
//! ```

pub(crate) mod adapters;
pub(crate) mod chat_commands;
pub(crate) mod core_modules;
pub(crate) mod delegation_service;
pub(crate) mod film_director;
pub(crate) mod health;
pub(crate) mod integrations;
pub(crate) mod providers;
pub(crate) mod recovery;
pub(crate) mod repositories;
pub(crate) mod router_service;
pub(crate) mod runtime_builder;
pub(crate) mod session_commands;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod tooling;

pub use chat_commands::ChatCommandHandler;
pub use integrations::{
    CapabilityView, DispatchCommand, DispatchOutcomeView, IntegrationRuntime,
    IntegrationRuntimeError, IntegrationsConfig, OperationView, PluginConfig,
};
pub use runtime_builder::{RuntimeOptions, WindRuntime};
pub use session_commands::SessionCommandHandler;
