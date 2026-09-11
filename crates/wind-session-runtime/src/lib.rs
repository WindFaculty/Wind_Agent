//! Session runtime (G02-04/05/09): lifecycle orchestration, history reads,
//! derived snapshots and projection rebuild.

pub mod error;
pub mod history;
pub mod service;
pub mod snapshot;

pub use error::SessionError;
pub use history::{SessionProjection, SnapshotPayload, SNAPSHOT_VERSION};
pub use service::{SessionMutation, SessionService, SessionSummary, SessionView, TurnFixture};
pub use snapshot::{ProjectionReport, SnapshotLoad, SnapshotReport, SnapshotService};
