//! Read models returned by session lifecycle operations.

use super::rows::{AgentRow, TaskRow, TurnRow};
use super::{SessionMode, SessionState};
use wind_kernel::{AgentId, PrincipalId, SessionId, TaskId, Timestamp, TurnId, WorkspaceId};
use wind_platform::messaging::EventPointer;

/// Result of one accepted session mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMutation {
    pub session_id: SessionId,
    pub state: SessionState,
    pub revision: u64,
    pub archived_at: Option<Timestamp>,
    pub event: EventPointer,
}

/// Session summary for `session list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub session_id: SessionId,
    pub state: SessionState,
    pub revision: u64,
    pub workspace_id: WorkspaceId,
    pub archived_at: Option<Timestamp>,
    pub last_sequence: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Full session view for `session show`.
///
/// The first ten fields mirror [`SessionRow`] one for one; only the five
/// collections and the two counts are new. That duplication is deliberate and
/// has to change in pairs: `SessionRow` is what the store returns, `SessionView`
/// is what a caller reads, and they are built independently in
/// `lifecycle::query::show_session`. If you add a field to one, add it to the
/// other or a stored value will silently stop being visible.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionView {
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
    pub last_sequence: u64,
    pub turns: Vec<TurnRow>,
    pub tasks: Vec<TaskRow>,
    pub agents: Vec<AgentRow>,
    pub nonterminal_turns: u64,
    /// ALWAYS `0`. A placeholder, not a count.
    ///
    /// This capability has no access to the artifact store, so nothing ever
    /// increments it. The value is copied verbatim into the control-plane
    /// `TaskView` (`runtime/wind-runtime/src/control/contract.rs`), which is a
    /// published wire shape — so it cannot be deleted from here alone. Treat a
    /// read of this field as "unknown", never as "this session produced no
    /// artifacts". Removing it needs the runtime and the desktop client
    /// changed in the same commit.
    pub artifacts: u64,
}

/// Turn/task/agent fixture created for later phases (G02 does not run work).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFixture {
    pub turn_id: TurnId,
    pub task_id: TaskId,
    pub agent_id: AgentId,
    pub events: Vec<EventPointer>,
}
