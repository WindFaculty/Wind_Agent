//! Session capability (G02-04/05/09, P07).
//!
//! Owns the session lifecycle (`create`/`start`/`pause`/`resume`/`fork`/
//! `archive`), startup recovery of durable session state, history reads and
//! derived snapshots/projections. Agent code never owns session lifecycle; it
//! reads session state through its own `SessionReader` port.
//!
//! Compatibility: `wind-session-runtime` re-exports this API for pre-P07
//! callers; the bridge is removed at P13.

pub mod domain;
pub mod error;
pub mod history;
pub mod lifecycle;
pub mod recovery;

pub use domain::{SessionMutation, SessionSummary, SessionView, TurnFixture};
pub use error::SessionError;
pub use history::{
    ProjectionReport, SessionProjection, SnapshotLoad, SnapshotPayload, SnapshotReport,
    SnapshotService, SNAPSHOT_VERSION,
};
pub use lifecycle::SessionService;
pub use recovery::{SessionRecovery, SessionRecoveryReport};
