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
    decide_status(&result.status, &result.task_id, policy, attempt, optional)
}

/// Decision for a worker that vanished without reporting (lease expiry).
///
/// A lost worker is exactly the `Unknown` outcome, so it routes through the
/// *same* code as a reported [`WorkerStatus::Unknown`]. This is what keeps the
/// promise in this module's doc: no way a task's attempt can end — report,
/// silence or expiry — escapes `RecoveryPolicy::max_attempts`.
pub fn decide_worker_death(
    task: &TaskId,
    policy: &RecoveryPolicy,
    attempt: u32,
    optional: bool,
) -> LifecycleDecision {
    decide_status(&WorkerStatus::Unknown, task, policy, attempt, optional)
}

fn decide_status(
    status: &WorkerStatus,
    task: &TaskId,
    policy: &RecoveryPolicy,
    attempt: u32,
    optional: bool,
) -> LifecycleDecision {
    let can_retry = attempt < policy.max_attempts;
    let (next, action, reason) = match status {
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
            format!(
                "attempt {attempt} of {task} ended without a report; \
                 replace on a fresh lease"
            ),
        ),
        WorkerStatus::Unknown => (
            TaskState::Failed,
            RecoveryAction::Escalate,
            format!("attempt {attempt} of {task} ended without a report and no retries remain"),
        ),
        WorkerStatus::Cancelled => (
            TaskState::Cancelled,
            RecoveryAction::SkipOptional,
            "worker reported cancellation".to_string(),
        ),
    };

    LifecycleDecision {
        task: task.clone(),
        next,
        action,
        reason,
        settle_budget: matches!(status, WorkerStatus::Succeeded),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::contract::{AssignmentId, WorkerStatus};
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
    fn worker_death_is_bounded_by_the_same_policy_as_a_reported_failure() {
        let task = TaskId::new("tsk_1").unwrap();
        // A silent worker is the Unknown outcome, so it must be bounded exactly
        // the same way: retry while the policy allows, then stop.
        let first = decide_worker_death(&task, &policy(2), 1, false);
        assert_eq!(first.next, TaskState::RetryPending);
        assert_eq!(first.action, RecoveryAction::Replace);

        let exhausted = decide_worker_death(&task, &policy(2), 2, false);
        assert_eq!(
            exhausted.next,
            TaskState::Failed,
            "module doc promises the scheduler never loops forever on a task \
             that keeps failing; a lost worker must not be the loophole"
        );
        assert_eq!(exhausted.action, RecoveryAction::Escalate);

        // Exhaustive: no attempt number may ever yield a non-terminal state
        // once the policy is spent.
        for attempt in 2..50 {
            assert!(
                decide_worker_death(&task, &policy(2), attempt, false)
                    .next
                    .is_terminal(),
                "attempt {attempt} must not be retried under max_attempts = 2"
            );
        }
    }

    #[test]
    fn worker_death_and_unknown_report_agree() {
        let task = TaskId::new("tsk_1").unwrap();
        for attempt in 1..5 {
            let silence = decide_worker_death(&task, &policy(2), attempt, false);
            let reported = decide(&result(WorkerStatus::Unknown), &policy(2), attempt, false);
            assert_eq!(
                silence.next, reported.next,
                "attempt {attempt}: silence and an unknown report must not diverge"
            );
        }
    }

    #[test]
    fn no_worker_report_can_complete_a_task() {
        // Guard against a worker writing the parent terminal state directly.
        // `decide` never returns Completed for any status, policy or attempt:
        // integration verification is the only path there, so a worker cannot
        // finish its parent by claiming success.
        for status in WorkerStatus::ALL {
            for max_attempts in [0, 1, 2, 7] {
                for attempt in 1..4 {
                    for optional in [false, true] {
                        let decision =
                            decide(&result(*status), &policy(max_attempts), attempt, optional);
                        assert_ne!(
                            decision.next,
                            TaskState::Completed,
                            "status {status} with max_attempts {max_attempts} \
                             at attempt {attempt} must not complete the task"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_claimed_success_settles_budget_but_a_lost_worker_does_not() {
        let task = TaskId::new("tsk_1").unwrap();
        assert!(decide_worker_death(&task, &policy(2), 1, false).settle_budget == false);
        assert!(!decide(&result(WorkerStatus::Failed), &policy(2), 1, false).settle_budget);
    }
}
