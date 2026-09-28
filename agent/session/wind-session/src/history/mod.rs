//! Derived session state: projections and snapshot-backed restoration.
//!
//! # "history" here does NOT mean the event log
//!
//! The name is misleading and has caused wrong guesses before, so:
//!
//! * THIS module holds the *derived read model* — a projection rebuilt from
//!   snapshots plus the event log, used by recovery and `doctor`.
//! * The event log itself is a port ([`crate::ports::SessionEventLog`]) and is
//!   read by [`crate::lifecycle::SessionService::history`], which lives in
//!   `lifecycle/query.rs` — not here.
//! * A "snapshot" is a derived JSON file under `.wind/snapshots/`; it is never
//!   authority. The authoritative tables are the `sessions`/`events` rows.
//!
//! The module is not renamed to `derived` because `README.md` and
//! `ARCHITECTURE.md` route readers here and `tests/architecture/ai_navigation.rs`
//! fails when a routing target moves. A rename is a docs-and-gate change, not a
//! silent refactor.

mod projection;
mod snapshot;

pub use projection::{SessionProjection, SnapshotPayload, SNAPSHOT_VERSION};
pub use snapshot::{ProjectionReport, SnapshotLoad, SnapshotReport, SnapshotService};
