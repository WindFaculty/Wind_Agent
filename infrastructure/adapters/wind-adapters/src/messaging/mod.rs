//! Messaging adapters (P13).
//!
//! `EventBus`/`EventPointer` are platform primitives (`wind_platform::messaging`).
//! This module owns the *durable* event store (append inside the caller's
//! transaction, per-session monotonic sequence, cursor replay) and command
//! dispatch with scoped idempotency — both moved here from the removed
//! `wind-event-runtime`/`wind-command-runtime` crates.

pub mod command_runtime;
pub mod error;
pub mod event_store;

pub use command_runtime::{
    CommandExecution, CommandHandler, CommandOutcome, CommandRuntime, CommandScope,
};
pub use error::EventRuntimeError;
pub use event_store::EventStore;
