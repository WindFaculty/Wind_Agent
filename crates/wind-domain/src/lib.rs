//! Canonical domain vocabulary for WindAgent.
//!
//! `wind-domain` owns typed identifiers, the error taxonomy and the core value
//! objects shared across the runtime. It MUST NOT depend on infrastructure:
//! no SQLite, HTTP, filesystem adapters, provider SDKs, Python or UI crates
//! (see `docs/adr/ADR-001-authority-and-dependency.md`,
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
