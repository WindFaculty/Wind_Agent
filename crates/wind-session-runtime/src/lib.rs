//! Session runtime compatibility bridge (P07).
//!
//! The session capability moved to `core/session/wind-session`. This crate only
//! re-exports the same API so pre-P07 callers keep compiling; it is removed at
//! P13 once every caller imports `wind-session` directly.
//!
//! Explicit re-exports only: no logic, no glob re-exports.

pub use wind_session::{
    ProjectionReport, SessionError, SessionMutation, SessionProjection, SessionRecovery,
    SessionRecoveryReport, SessionService, SessionSummary, SessionView, SnapshotLoad,
    SnapshotPayload, SnapshotReport, SnapshotService, TurnFixture, SNAPSHOT_VERSION,
};

/// Compatibility module path for pre-P07 `wind_session_runtime::error`.
pub mod error {
    pub use wind_session::SessionError;
}

/// Compatibility module path for pre-P07 `wind_session_runtime::history`.
pub mod history {
    pub use wind_session::{SessionProjection, SnapshotPayload, SNAPSHOT_VERSION};
}

/// Compatibility module path for pre-P07 `wind_session_runtime::service`.
pub mod service {
    pub use wind_session::{
        SessionMutation, SessionService, SessionSummary, SessionView, TurnFixture,
    };
}

/// Compatibility module path for pre-P07 `wind_session_runtime::snapshot`.
pub mod snapshot {
    pub use wind_session::{ProjectionReport, SnapshotLoad, SnapshotReport, SnapshotService};
}
