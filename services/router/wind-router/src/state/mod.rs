//! Durable request lifecycle store (ADR-017 Phase 2).
//!
//! One logical request maps to one `router_requests` row: the state machine
//! (`Queued -> Running -> Succeeded/Failed/Cancelled/Expired`, with
//! `WaitingRetry` and `RecoveryRequired`), an append-only event log whose
//! position is the SSE sequence number, attempt provenance, the deadline and an
//! owner generation (fencing token).
//!
//! All state lives in the SQLite [`RequestStore`]; the registry only caches the
//! live cancellation tokens and the SSE wake-up handle. A write carries the
//! generation it was dispatched under: an attempt from an older generation can
//! never append an event or commit an outcome for a newer one.
//!
//! Split by seam: `registry.rs` owns the type and shared helpers, `lifecycle.rs`
//! the request state machine, `recovery.rs` the startup sweep, `attempts.rs` the
//! durable attempt projection and `scope.rs` the per-request DTOs.
//!
//! [`RequestStore`]: crate::persistence::RequestStore

mod attempts;
mod lifecycle;
mod recovery;
mod registry;
mod scope;

#[cfg(test)]
mod tests;

pub use recovery::RECOVERY_PAGE;
pub use registry::RequestRegistry;
pub use scope::{RequestScope, RunInput};
