//! Parent restart reconciliation (WA04.P2.T4).
//!
//! After a parent restart the scheduler reconstructs the graph and the lease
//! table, then reconciles every child that was running before it issues a new
//! assignment. An unobserved or still-running child is never treated as gone:
//! its lease is kept and a replacement would create a second writer.

use std::collections::BTreeMap;
use wind_kernel::TaskId;

/// What the restarted parent observed about a previously running child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildObservation {
    Running,
    Stopped,
    Missing,
    Completed,
}

/// The action the scheduler must take before dispatching anything new.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartAction {
    /// Keep the lease and wait for the in-flight result (or its expiry).
    KeepLease,
    /// The child is confirmed stopped: re-queue it on a fresh generation.
    Requeue,
    /// The child vanished without a result: retry on a fresh generation.
    Retry,
    /// A receipt exists; no new assignment is created.
    AwaitVerification,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartDecision {
    pub task_id: TaskId,
    pub observation: ChildObservation,
    pub action: RestartAction,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestartPlan {
    pub decisions: Vec<RestartDecision>,
}

impl RestartPlan {
    /// True when no child is still running; only then may the scheduler
    /// dispatch a new assignment.
    pub fn reconciliation_complete(&self) -> bool {
        self.decisions
            .iter()
            .all(|decision| decision.action != RestartAction::KeepLease)
    }

    pub fn decision_for(&self, task: &TaskId) -> Option<&RestartDecision> {
        self.decisions
            .iter()
            .find(|decision| &decision.task_id == task)
    }
}

/// Reconcile previously running children against their observations.
pub fn reconcile(observed: &BTreeMap<TaskId, ChildObservation>) -> RestartPlan {
    let mut decisions = Vec::new();
    for (task_id, observation) in observed {
        let (action, reason) = match observation {
            ChildObservation::Running => (
                RestartAction::KeepLease,
                "child is still running; its lease is reconstructed instead of replaced"
                    .to_string(),
            ),
            ChildObservation::Stopped => (
                RestartAction::Requeue,
                "child confirmed stopped; re-queue on a fresh generation".to_string(),
            ),
            ChildObservation::Missing => (
                RestartAction::Retry,
                "child has no result; retry on a fresh generation".to_string(),
            ),
            ChildObservation::Completed => (
                RestartAction::AwaitVerification,
                "child already produced a receipt; integration verification decides".to_string(),
            ),
        };
        decisions.push(RestartDecision {
            task_id: task_id.clone(),
            observation: *observation,
            action,
            reason,
        });
    }
    RestartPlan { decisions }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    #[test]
    fn a_running_child_blocks_new_assignments_until_observed() {
        let mut observed = BTreeMap::new();
        observed.insert(task("tsk_child"), ChildObservation::Running);
        let plan = reconcile(&observed);
        assert!(!plan.reconciliation_complete());
        assert_eq!(
            plan.decision_for(&task("tsk_child")).unwrap().action,
            RestartAction::KeepLease
        );
    }

    #[test]
    fn stopped_and_missing_children_are_recovered_on_fresh_generations() {
        let mut observed = BTreeMap::new();
        observed.insert(task("tsk_a"), ChildObservation::Stopped);
        observed.insert(task("tsk_b"), ChildObservation::Missing);
        observed.insert(task("tsk_c"), ChildObservation::Completed);
        let plan = reconcile(&observed);
        assert!(plan.reconciliation_complete());
        assert_eq!(
            plan.decision_for(&task("tsk_a")).unwrap().action,
            RestartAction::Requeue
        );
        assert_eq!(
            plan.decision_for(&task("tsk_b")).unwrap().action,
            RestartAction::Retry
        );
        assert_eq!(
            plan.decision_for(&task("tsk_c")).unwrap().action,
            RestartAction::AwaitVerification
        );
    }
}
