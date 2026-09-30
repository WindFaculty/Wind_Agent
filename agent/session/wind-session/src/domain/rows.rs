//! Durable projection rows owned by the session capability (P13).
//!
//! Moved from `wind-adapters::persistence`: the session read models
//! (`SessionView`) and lifecycle code consume these records directly, so the
//! capability owns their shape. The adapter keeps the SQL mapping and
//! implements [`crate::ports::store::SessionStore`] over them.

use crate::domain::state::{SessionMode, SessionState};
use wind_agent::{AgentState, TaskState, TurnPhase, TurnState};
use wind_kernel::{
    AgentId, AgentRunId, PrincipalId, SessionId, SnapshotId, TaskId, Timestamp, TurnId, WorkspaceId,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub session_id: SessionId,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub state: SessionState,
    pub revision: u64,
    pub mode: SessionMode,
    pub forked_from_session_id: Option<SessionId>,
    pub archived_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRow {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub ordinal: u64,
    pub state: TurnState,
    pub execution_phase: Option<TurnPhase>,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// P2.1a: when a cancellation was asked for. `None` means no request was
    /// ever made, not "reason unknown" - see migration 0014.
    pub cancel_requested_at: Option<Timestamp>,
    pub cancel_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub task_id: TaskId,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub state: TaskState,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub agent_id: AgentId,
    pub session_id: SessionId,
    pub state: AgentState,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRunRow {
    pub run_id: AgentRunId,
    pub agent_id: AgentId,
    pub turn_id: Option<TurnId>,
    pub state: AgentState,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    pub snapshot_id: SnapshotId,
    pub session_id: SessionId,
    pub snapshot_version: u32,
    pub schema_version: u32,
    pub event_cursor: u64,
    pub checksum: String,
    pub rel_path: String,
    pub created_at: Timestamp,
}
