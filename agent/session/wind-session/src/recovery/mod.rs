//! Session recovery orchestration (G02-10, P07).
//!
//! Recovery never replays a tool, calls a model or runs a shell; it classifies
//! durable session state only. Startup order owned here: load authoritative
//! non-terminal sessions → validate derived snapshots → rebuild projections →
//! mark unsafe in-flight turns `RECOVERY_HOLD` (budgets/attempts are never
//! reset).

mod coordinator;
#[cfg(test)]
mod tests;

pub use coordinator::{SessionRecovery, SessionRecoveryReport};
