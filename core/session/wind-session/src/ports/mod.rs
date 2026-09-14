//! Persistence and event ports owned by the session capability (P13).
//!
//! The adapter crate implements these traits over SQLite and the durable event
//! store; the capability keeps the lifecycle logic and only ever sees the
//! ports. Transaction control (`Storage`) stays with the composition root, so
//! every port method receives the caller's [`wind_platform::database::WriteTx`]
//! or [`wind_platform::database::ReadConn`].

pub mod event_log;
pub mod store;

pub use event_log::SessionEventLog;
pub use store::SessionStore;
