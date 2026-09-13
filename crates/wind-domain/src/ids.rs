//! Compatibility bridge (P02): canonical typed identifiers moved to
//! `wind-kernel`. Existing `wind_domain::ids::*` and `wind_domain::*` imports
//! keep working unchanged. Re-exports are explicit (no glob) on purpose:
//! `tests/architecture/public_surface.rs` forbids cross-crate glob re-exports.

pub use wind_kernel::identity::{
    AgentId, AgentRunId, ArtifactId, CommandId, CorrelationId, EventId, IdError, OperationId,
    PrincipalId, RepositoryId, RequestId, SessionId, SnapshotId, TaskAttemptId, TaskId, ToolCallId,
    TurnId, WorkspaceId, ID_SPECS, MAX_ID_LEN,
};
