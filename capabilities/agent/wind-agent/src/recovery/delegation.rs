//! Delegation recovery entry point (WA04.P2.T4).
//!
//! The scheduler owns the reconciliation rules ([`crate::scheduler::restart`]);
//! this module exposes them to the startup coordinator so recovery can decide
//! whether a new assignment may be issued without importing scheduler internals.

use crate::scheduler::restart::{reconcile, ChildObservation, RestartAction, RestartPlan};
use std::collections::BTreeMap;
use wind_kernel::TaskId;

pub use crate::scheduler::restart::RestartDecision;

/// Reconciliation summary produced at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationRecovery {
    pub plan: RestartPlan,
}

impl DelegationRecovery {
    pub fn from_observations(observed: &BTreeMap<TaskId, ChildObservation>) -> Self {
        Self {
            plan: reconcile(observed),
        }
    }

    /// A new assignment may only be issued once every running child has been
    /// reconciled (kept, stopped or already receipted).
    pub fn may_dispatch(&self) -> bool {
        self.plan.reconciliation_complete()
    }

    /// Children that must be re-queued on a fresh generation.
    pub fn children_to_requeue(&self) -> Vec<TaskId> {
        self.plan
            .decisions
            .iter()
            .filter(|decision| {
                matches!(
                    decision.action,
                    RestartAction::Requeue | RestartAction::Retry
                )
            })
            .map(|decision| decision.task_id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_gates_dispatch_on_reconciliation() {
        let mut observed = BTreeMap::new();
        observed.insert(TaskId::new("tsk_a").unwrap(), ChildObservation::Running);
        let recovery = DelegationRecovery::from_observations(&observed);
        assert!(!recovery.may_dispatch());
        assert!(recovery.children_to_requeue().is_empty());
    }
}
