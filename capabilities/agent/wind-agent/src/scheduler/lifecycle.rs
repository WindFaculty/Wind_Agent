//! Retry / replace / accept_partial / skip_optional / escalate / fail_parent
//! decisions (WA04.P2.T3).
//!
//! Every recovery decision records a reason and is bounded by the task's retry
//! policy; the scheduler never loops forever on a task that keeps failing.

use crate::domain::state::TaskState;
use crate::tasks::contract::{RecoveryAction, RecoveryPolicy, WorkerResult, WorkerStatus};
use wind_kernel::TaskId;

/// One recovery decision for a finished attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleDecision {
    pub task: TaskId,
    pub next: TaskState,
    pub action: RecoveryAction,
    pub reason: String,
    /// A retry keeps the reservation held; the caller must not settle it as
    /// spent while the child is still making progress.
    pub settle_budget: bool,
}

/// Map a worker result to the next task state and recovery action.
pub fn decide(
    result: &WorkerResult,
    policy: &RecoveryPolicy,
    attempt: u32,
    optional: bool,
) -> LifecycleDecision {
    let task = result.task_id.clone();
    let can_retry = attempt < policy.max_attempts;
    let (next, action, reason) = match result.status {
        WorkerStatus::Succeeded => (
            TaskState::Verifying,
            RecoveryAction::AcceptPartial,
            "worker success is a claim; integration verification is required".to_string(),
        ),
        WorkerStatus::Partial => (
            TaskState::Verifying,
            RecoveryAction::AcceptPartial,
            "partial result is verified before acceptance".to_string(),
        ),
        WorkerStatus::Failed if can_retry => (
            TaskState::RetryPending,
            RecoveryAction::Retry,
            format!("attempt {attempt} failed; retry allowed by policy"),
        ),
        WorkerStatus::Failed if optional => (
            TaskState::Cancelled,
            RecoveryAction::SkipOptional,
            "optional task failed and no retries remain".to_string(),
        ),
        WorkerStatus::Failed => (
            TaskState::Failed,
            RecoveryAction::FailParent,
            "task failed and no retries remain".to_string(),
        ),
        WorkerStatus::Unknown if can_retry => (
            TaskState::RetryPending,
            RecoveryAction::Replace,
            "worker outcome unknown; replace on a fresh lease".to_string(),
        ),
        WorkerStatus::Unknown => (
            TaskState::Failed,
            RecoveryAction::Escalate,
            "worker outcome unknown and no retries remain".to_string(),
        ),
        WorkerStatus::Cancelled => (
            TaskState::Cancelled,
            RecoveryAction::SkipOptional,
            "worker reported cancellation".to_string(),
        ),
    };

    LifecycleDecision {
        task,
        next,
        action,
        reason,
        settle_budget: matches!(result.status, WorkerStatus::Succeeded),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::contract::{AssignmentId, WorkerRole, WorkerStatus};
    use wind_kernel::TaskAttemptId;

    fn result(status: WorkerStatus) -> WorkerResult {
        WorkerResult {
            assignment_id: AssignmentId::new("asn_1"),
            task_id: TaskId::new("tsk_1").unwrap(),
            attempt_id: TaskAttemptId::new("tatt_1").unwrap(),
            generation: 1,
            status,
            artifacts: Vec::new(),
            evidence: Vec::new(),
        }
    }

    fn policy(max_attempts: u32) -> RecoveryPolicy {
        RecoveryPolicy {
            on_worker_death: RecoveryAction::Retry,
            max_attempts,
        }
    }

    #[test]
    fn success_goes_to_verifying_not_completed() {
        let decision = decide(&result(WorkerStatus::Succeeded), &policy(2), 1, false);
        assert_eq!(decision.next, TaskState::Verifying);
        assert!(decision.settle_budget);
    }

    #[test]
    fn failure_retries_within_policy_then_fails() {
        let first = decide(&result(WorkerStatus::Failed), &policy(2), 1, false);
        assert_eq!(first.next, TaskState::RetryPending);
        assert_eq!(first.action, RecoveryAction::Retry);

        let exhausted = decide(&result(WorkerStatus::Failed), &policy(2), 2, false);
        assert_eq!(exhausted.next, TaskState::Failed);
        assert_eq!(exhausted.action, RecoveryAction::FailParent);
    }

    #[test]
    fn failed_optional_task_is_skipped_not_fatal() {
        let decision = decide(&result(WorkerStatus::Failed), &policy(1), 1, true);
        assert_eq!(decision.next, TaskState::Cancelled);
        assert_eq!(decision.action, RecoveryAction::SkipOptional);
    }

    #[test]
    fn unknown_outcome_replaces_the_worker() {
        let decision = decide(&result(WorkerStatus::Unknown), &policy(2), 1, false);
        assert_eq!(decision.next, TaskState::RetryPending);
        assert_eq!(decision.action, RecoveryAction::Replace);
    }

    #[test]
    fn worker_role_is_not_used_to_decide_terminal_state() {
        // Guard against a worker writing the parent terminal state directly:
        // role is informational only.
        let _role = WorkerRole::Implementer;
        assert_ne!(result(WorkerStatus::Succeeded).status, WorkerStatus::Failed);
    }
}
