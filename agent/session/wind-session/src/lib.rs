//! Session capability (G02-04/05/09, P07).
//!
//! Owns the session lifecycle (`create`/`start`/`pause`/`resume`/`fork`/
//! `archive`), startup recovery of durable session state, history reads and
//! derived snapshots/projections. Agent code never owns session lifecycle; it
//! reads session state through its own `SessionReader` port.
//!
//! The P07 compatibility bridge (`wind-session-runtime`) was removed at P13;
//! callers import `wind_session::*` directly.

pub mod domain;
pub mod error;
pub mod history;
pub mod lifecycle;
pub mod ports;
pub mod recovery;

#[cfg(test)]
mod testing;

pub use domain::state::{
    fork_is_not_an_in_place_transition, session_transition, SessionCommand, SessionMode,
    SessionState, SessionTransition,
};
pub use domain::{SessionMutation, SessionSummary, SessionView, TurnFixture};
pub use error::SessionError;
pub use history::{
    ProjectionReport, SessionProjection, SnapshotLoad, SnapshotPayload, SnapshotReport,
    SnapshotService, SNAPSHOT_VERSION,
};
pub use lifecycle::SessionService;
pub use recovery::{SessionRecovery, SessionRecoveryReport};
