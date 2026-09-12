//! Foundation ports (ADR-001 §3.2). Runtime code depends on these traits; only
//! the composition root and adapters know concrete implementations. No storage
//! handle, process handle or credential ever crosses a port boundary.

use crate::dto::{CanonicalToolCall, ModelRequest, ModelResult, ToolResult};
use serde_json::Value;
use wind_domain::{RuntimeError, Timestamp};

/// Time source. Tests use the deterministic fake clock fixture.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// Entity kinds that need runtime-allocated IDs (G02). The runtime owns ID
/// creation; model/client/Python-supplied IDs are never authority (identifier
/// rule 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdKind {
    Principal,
    Workspace,
    Session,
    Turn,
    Task,
    TaskAttempt,
    Agent,
    AgentRun,
    Command,
    Event,
    Artifact,
    Snapshot,
    Correlation,
    ToolCall,
    Operation,
}

impl IdKind {
    pub const fn prefix(self) -> &'static str {
        match self {
            IdKind::Principal => wind_domain::PrincipalId::PREFIX,
            IdKind::Workspace => wind_domain::WorkspaceId::PREFIX,
            IdKind::Session => wind_domain::SessionId::PREFIX,
            IdKind::Turn => wind_domain::TurnId::PREFIX,
            IdKind::Task => wind_domain::TaskId::PREFIX,
            IdKind::TaskAttempt => wind_domain::TaskAttemptId::PREFIX,
            IdKind::Agent => wind_domain::AgentId::PREFIX,
            IdKind::AgentRun => wind_domain::AgentRunId::PREFIX,
            IdKind::Command => wind_domain::CommandId::PREFIX,
            IdKind::Event => wind_domain::EventId::PREFIX,
            IdKind::Artifact => wind_domain::ArtifactId::PREFIX,
            IdKind::Snapshot => wind_domain::SnapshotId::PREFIX,
            IdKind::Correlation => wind_domain::CorrelationId::PREFIX,
            IdKind::ToolCall => wind_domain::ToolCallId::PREFIX,
            IdKind::Operation => wind_domain::OperationId::PREFIX,
        }
    }
}

/// ID source port. Production injects a time-ordered generator; tests inject
/// the deterministic fixture so runs are reproducible.
pub trait IdSource: Send + Sync {
    fn next_id(&self, kind: IdKind) -> String;
}

/// Model gateway port. Provider credentials live behind this boundary and are
/// never part of a `ModelRequest`.
pub trait ModelGateway: Send + Sync {
    fn complete(&self, request: ModelRequest) -> Result<ModelResult, RuntimeError>;
}

/// Tool execution port. Implementations own sandboxing/approval concerns.
pub trait ToolExecutor: Send + Sync {
    fn execute(&self, call: CanonicalToolCall) -> Result<ToolResult, RuntimeError>;
}

/// Advisory Python worker port (ADR-009). The worker never receives DB paths or
/// credentials; Rust validates every response before use.
pub trait WorkerClient: Send + Sync {
    fn call(&self, method: &str, params: Value) -> Result<Value, RuntimeError>;
}

/// In-process system clock; deterministic tests should inject `Clock` instead
/// of relying on it.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now_utc()
    }
}
