//! Task, edge, assignment and worker-result contracts (WA04.P1).
//!
//! The planner only *proposes* a graph; the scheduler validates and persists it
//! through [`super::dag`]. A worker returns artifacts and evidence tied to the
//! assignment generation — it never writes the parent terminal state itself.

use crate::budget::BudgetAmount;
use crate::domain::state::TaskState;
use serde::{Deserialize, Serialize};
use std::fmt;
use wind_kernel::{ArtifactId, SessionId, TaskAttemptId, TaskId};

/// Maximum supported task-tree depth. Deeper graphs are rejected before any
/// scheduling so a runaway planner cannot spawn unbounded workers.
pub const MAX_TASK_DEPTH: u32 = 8;

wind_kernel::string_enum!(
    /// Resource access mode.
    ResourceMode {
        Shared => "SHARED",
        Exclusive => "EXCLUSIVE",
    }
);

wind_kernel::string_enum!(
    /// Recovery action when a worker disappears or an attempt fails.
    RecoveryAction {
        Retry => "RETRY",
        Replace => "REPLACE",
        AcceptPartial => "ACCEPT_PARTIAL",
        SkipOptional => "SKIP_OPTIONAL",
        Escalate => "ESCALATE",
        FailParent => "FAIL_PARENT",
    }
);

wind_kernel::string_enum!(
    /// Role a worker plays for one assignment.
    WorkerRole {
        Implementer => "IMPLEMENTER",
        Verifier => "VERIFIER",
        Integrator => "INTEGRATOR",
    }
);

wind_kernel::string_enum!(
    /// Outcome a worker reports. The scheduler maps this to a task transition.
    WorkerStatus {
        Succeeded => "SUCCEEDED",
        Failed => "FAILED",
        Partial => "PARTIAL",
        Cancelled => "CANCELLED",
        Unknown => "UNKNOWN",
    }
);

wind_kernel::string_enum!(
    /// Assignment lease lifecycle.
    LeaseState {
        Active => "ACTIVE",
        Released => "RELEASED",
        Expired => "EXPIRED",
        Fenced => "FENCED",
    }
);

wind_kernel::string_enum!(
    /// One attempt of a task.
    AttemptState {
        Created => "CREATED",
        Dispatched => "DISPATCHED",
        Running => "RUNNING",
        Completed => "COMPLETED",
        Failed => "FAILED",
        Cancelled => "CANCELLED",
        Superseded => "SUPERSEDED",
    }
);

/// Opaque assignment identifier (capability-owned).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssignmentId(String);

impl AssignmentId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssignmentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A pinned artifact input or output of a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputRef {
    pub artifact_id: ArtifactId,
    pub kind: String,
    pub content_hash: String,
}

/// A named artifact contract on an edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputContract {
    pub name: String,
    pub kind: String,
    pub required: bool,
}

/// A version pin that a task must respect (model, schema, tool).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionPin {
    pub name: String,
    pub version: String,
}

impl VersionPin {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
        }
    }
}

/// A resource this task needs, keyed by canonical identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRequirement {
    pub key: String,
    pub mode: ResourceMode,
}

/// Recovery policy attached to a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryPolicy {
    pub on_worker_death: RecoveryAction,
    pub max_attempts: u32,
}

impl Default for RecoveryPolicy {
    fn default() -> Self {
        Self {
            on_worker_death: RecoveryAction::Retry,
            max_attempts: 2,
        }
    }
}

/// The durable specification of one task node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSpec {
    pub task_id: TaskId,
    pub session_id: SessionId,
    pub parent_id: Option<TaskId>,
    pub goal: String,
    pub constraints: Vec<String>,
    pub criteria: Vec<String>,
    pub inputs: Vec<InputRef>,
    pub resources: Vec<ResourceRequirement>,
    pub budget: BudgetAmount,
    pub deadline_ms: Option<u64>,
    pub revision: u64,
    pub release_manifest: Option<String>,
    pub recovery_policy: RecoveryPolicy,
}

impl TaskSpec {
    /// Minimal spec used by tests and the planner proposal bridge.
    pub fn new(task_id: TaskId, session_id: SessionId, goal: impl Into<String>) -> Self {
        Self {
            task_id,
            session_id,
            parent_id: None,
            goal: goal.into(),
            constraints: Vec::new(),
            criteria: Vec::new(),
            inputs: Vec::new(),
            resources: Vec::new(),
            budget: BudgetAmount::ZERO,
            deadline_ms: None,
            revision: 1,
            release_manifest: None,
            recovery_policy: RecoveryPolicy::default(),
        }
    }

    pub fn with_parent(mut self, parent: TaskId) -> Self {
        self.parent_id = Some(parent);
        self
    }
}

/// A directed edge: `from` produces `output`, `to` consumes it as `input`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskEdge {
    pub from: TaskId,
    pub to: TaskId,
    pub optional: bool,
    pub output: OutputContract,
    pub input: OutputContract,
}

/// Artifact a worker produced for an assignment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerOutput {
    pub name: String,
    pub artifact_id: ArtifactId,
    pub kind: String,
    pub content_hash: String,
    pub bytes: u64,
}

/// Evidence a worker attaches to a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRef {
    pub kind: String,
    pub reference: String,
}

/// What a worker returns. It carries the generation it was dispatched under so
/// a late result can be fenced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerResult {
    pub assignment_id: AssignmentId,
    pub task_id: TaskId,
    pub attempt_id: TaskAttemptId,
    pub generation: u64,
    pub status: WorkerStatus,
    pub artifacts: Vec<WorkerOutput>,
    pub evidence: Vec<EvidenceRef>,
}

impl WorkerResult {
    /// A worker success is a claim, not an authority: the scheduler still runs
    /// integration verification before the parent reaches a terminal state.
    pub fn is_success_claim(&self) -> bool {
        self.status == WorkerStatus::Succeeded
    }
}

/// One assignment of a task to a worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub assignment_id: AssignmentId,
    pub task_id: TaskId,
    pub attempt_id: TaskAttemptId,
    pub role: WorkerRole,
    pub scope: Vec<String>,
    pub artifacts: Vec<OutputContract>,
    pub grants: Vec<String>,
    pub deadline_ms: Option<u64>,
    pub reservation: BudgetAmount,
    pub pins: Vec<VersionPin>,
    pub generation: u64,
}

/// A transition was requested but is not allowed by the task state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionError {
    pub from: TaskState,
    pub to: TaskState,
}

impl fmt::Display for TransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "illegal task transition {} -> {}", self.from, self.to)
    }
}

impl std::error::Error for TransitionError {}

/// Explicit task transition table. `PAUSED` and `VERIFYING` are first-class
/// non-terminal states; terminal tasks have no outgoing edge, so they can never
/// be resumed.
///
/// `Pending` and `Queued` may also reach `FAILED`: a task whose required
/// producer is terminal-failed can never run, and leaving it `PENDING`
/// forever would be a silent dead end in the graph.
pub const fn can_transition(from: TaskState, to: TaskState) -> bool {
    use TaskState::*;
    match from {
        Pending => matches!(to, Queued | Failed | Cancelled),
        Queued => matches!(to, Claimed | Paused | Failed | Cancelled),
        Claimed => matches!(to, Running | RetryPending | WaitingApproval | Cancelled),
        Running => matches!(
            to,
            Blocked
                | WaitingApproval
                | WaitingChildren
                | Verifying
                | Ready
                | RetryPending
                | Paused
                | Completed
                | Failed
                | Cancelled
        ),
        Blocked => matches!(to, Running | RetryPending | Failed | Cancelled),
        Ready => matches!(to, Running | Queued | Cancelled),
        WaitingApproval => matches!(to, Running | Blocked | Failed | Cancelled),
        WaitingChildren => matches!(to, Verifying | Running | RetryPending | Failed | Cancelled),
        Verifying => matches!(to, Completed | Failed | RetryPending | Blocked | Cancelled),
        RetryPending => matches!(to, Queued | Failed | Cancelled),
        Paused => matches!(to, Queued | Running | Cancelled),
        Completed | Failed | Cancelled => false,
    }
}

/// Apply a transition, rejecting terminal resumption and any illegal edge.
pub fn transition(from: TaskState, to: TaskState) -> Result<TaskState, TransitionError> {
    if can_transition(from, to) {
        Ok(to)
    } else {
        Err(TransitionError { from, to })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_tasks_cannot_resume() {
        for terminal in [
            TaskState::Completed,
            TaskState::Failed,
            TaskState::Cancelled,
        ] {
            for target in TaskState::ALL {
                assert!(
                    !can_transition(terminal, *target),
                    "{terminal} must not transition to {target}"
                );
            }
            assert!(transition(terminal, TaskState::Running).is_err());
        }
    }

    #[test]
    fn waiting_and_paused_and_verifying_are_wired() {
        assert!(can_transition(TaskState::Running, TaskState::Paused));
        assert!(can_transition(TaskState::Paused, TaskState::Running));
        assert!(can_transition(TaskState::Running, TaskState::Verifying));
        assert!(can_transition(TaskState::Verifying, TaskState::Completed));
        assert!(can_transition(
            TaskState::Running,
            TaskState::WaitingChildren
        ));
        assert!(can_transition(
            TaskState::WaitingChildren,
            TaskState::Verifying
        ));
        assert!(can_transition(
            TaskState::Running,
            TaskState::WaitingApproval
        ));
        assert!(can_transition(
            TaskState::WaitingApproval,
            TaskState::Running
        ));
        assert!(!can_transition(TaskState::Pending, TaskState::Completed));
    }

    #[test]
    fn a_task_that_can_never_run_can_still_fail() {
        // A consumer of a terminal-failed producer is not cancelled by anyone
        // and cannot be dispatched; the table must let it reach a terminal
        // state so the graph never dead-ends in Pending.
        assert!(can_transition(TaskState::Pending, TaskState::Failed));
        assert!(can_transition(TaskState::Queued, TaskState::Failed));
        assert!(TaskState::Failed.is_terminal());
        // It still must not be completed by that path.
        assert!(!can_transition(TaskState::Pending, TaskState::Completed));
        assert!(!can_transition(TaskState::Queued, TaskState::Completed));
    }

    #[test]
    fn worker_success_is_only_a_claim() {
        let result = WorkerResult {
            assignment_id: AssignmentId::new("asn_1"),
            task_id: TaskId::new("tsk_1").unwrap(),
            attempt_id: TaskAttemptId::new("tatt_1").unwrap(),
            generation: 3,
            status: WorkerStatus::Succeeded,
            artifacts: Vec::new(),
            evidence: Vec::new(),
        };
        assert!(result.is_success_claim());
    }
}
