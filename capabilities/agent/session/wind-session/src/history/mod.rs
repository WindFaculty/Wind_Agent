//! Session history: derived projections and snapshot-backed restoration.
//!
//! The projection is a *read model*: it accelerates restoration but never
//! replaces the authoritative tables.

mod projection;
mod snapshot;

pub use projection::{SessionProjection, SnapshotPayload, SNAPSHOT_VERSION};
pub use snapshot::{ProjectionReport, SnapshotLoad, SnapshotReport, SnapshotService};
