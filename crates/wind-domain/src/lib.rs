//! Canonical domain vocabulary for WindAgent.
//!
//! P02: runtime primitives (typed IDs, error taxonomy, `Timestamp`, `Clock`,
//! `CancelToken`) moved to `core/kernel/wind-kernel` and are re-exported here
//! as a compatibility bridge. `wind-domain` keeps the domain state machines
//! and value objects (schema/protocol versions, idempotency, capabilities,
//! turn/session/task states).
//!
//! It MUST NOT depend on infrastructure: no SQLite, HTTP, filesystem adapters,
//! provider SDKs, Python or UI crates (see
//! `docs/adr/ADR-001-authority-and-dependency.md`,
//! `docs/13-dependency-model.md`, invariant 88).

pub mod error;
pub mod ids;
pub mod state;
pub mod value;

pub use error::{
    DomainError, ErrorCategory, ErrorCode, InternalErrorKind, RuntimeError, MAX_MESSAGE_SAFE_LEN,
};
pub use ids::{
    AgentId, AgentRunId, ArtifactId, CommandId, CorrelationId, EventId, IdError, OperationId,
    PrincipalId, RepositoryId, RequestId, SessionId, SnapshotId, TaskAttemptId, TaskId, ToolCallId,
    TurnId, WorkspaceId, ID_SPECS, MAX_ID_LEN,
};
pub use state::{
    session_transition, AgentState, AgentStrategy, ApprovalState, ModelRequestState,
    SessionCommand, SessionMode, SessionState, SessionTransition, TaskState, ToolAttemptState,
    ToolOperationState, TurnPhase, TurnState, VerificationState,
};
pub use value::{
    Capability, IdempotencyKey, ProtocolVersion, ResourceVersion, SchemaVersion, Timestamp,
    CURRENT_PROTOCOL_VERSION, CURRENT_SCHEMA_VERSION,
};
