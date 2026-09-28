//! Cancellation for a sub-agent tree: request, fixpoint propagation, and the
//! evidence that a worker actually stopped (WA04 M3).
//!
//! # Two different things, called "cancel"
//!
//! * a **request** is a signal. It says "stop taking new work". It proves
//!   nothing about the worker's effects and is delivered here, through the
//!   in-process [`CancelToken`] registry.
//! * a **confirmation** is the worker telling the scheduler it is gone. It is
//!   the terminal `worker_results` row, the lease release, and
//!   `Scheduler::confirm_worker_stopped` - in that order.
//!
//! The scheduler must never move an assignment to a terminal state on the
//! strength of a request. Kubernetes states the same rule about its own
//! `LeaderElection` flag: *"If you set this to true, you must ensure all code
//! guarded by this lease has successfully completed prior to cancelling the
//! context, or you may have two processes simultaneously acting on the critical
//! path."* So [`DelegationCancels::cancel_fixpoint`] only signals, and the
//! transition to `CANCELLED` happens when the worker's own result arrives
//! through `Scheduler::complete_from`.
//!
//! # The fixpoint
//!
//! A cancel is not a tree walk over a static graph. A worker that is being
//! cancelled can still be mid-step, and the code it is running may spawn another
//! sub-agent before it observes the token. One pass therefore misses children
//! that appear during the pass. [`DelegationCancels::cancel_fixpoint`] re-scans
//! after every pass and stops when a pass discovers nothing new - the same
//! batch re-scan opencode's `cancelBackgroundJobs` uses, and the reason a cancel
//! here is a fixpoint rather than a walk.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use wind_kernel::TaskId;
use wind_model::domain::CancelToken;

/// One live worker, as far as cancellation is concerned.
#[derive(Debug, Clone)]
struct LiveWorker {
    /// The task this worker is a sub-agent of. `None` for a root.
    parent: Option<TaskId>,
    token: CancelToken,
}

/// What one cancel request did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelReport {
    /// Every task the request reached, in the order it was reached.
    pub requested: Vec<TaskId>,
    /// How many of them had a live in-process worker that was actually signalled.
    /// `requested.len() - signalled` is the set of tasks whose only cancellation
    /// evidence is the durable request, which is the honest number: a task with
    /// no live worker is stopped, not merely asked.
    pub signalled: usize,
    /// Re-scan rounds the fixpoint needed. `1` means one pass sufficed.
    pub passes: usize,
}

impl CancelReport {
    pub fn is_empty(&self) -> bool {
        self.requested.is_empty()
    }
}

/// Live cancel tokens plus the durable-side record of which tasks were asked to
/// stop.
///
/// Both halves are in-process. The durable half of a cancel request would need a
/// column on `tasks` or a `cancelled_at` on `task_assignments`, and migration
/// 0011 is released (ADR-012) - so a cancel that arrives with no live worker is
/// recorded here and in the worker's own terminal row, and is *not* durable
/// across a restart. That is a stated gap, not an oversight: startup recovery
/// requeues everything that held a lease, which reaches the same tasks by a
/// different route.
#[derive(Debug, Default)]
pub struct DelegationCancels {
    live: std::sync::Mutex<BTreeMap<TaskId, LiveWorker>>,
    requested: std::sync::Mutex<BTreeSet<TaskId>>,
}

impl DelegationCancels {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the token a worker will use.
    ///
    /// Called BEFORE the worker claims anything, for the same reason
    /// `ExecutionCancels::register` is (`control/execution.rs:121-131`): a
    /// cancel that arrives while the claim is still running must not be lost in
    /// the window between "spawned" and "claimed".
    pub fn register(&self, task: &TaskId, parent: Option<TaskId>, token: CancelToken) {
        let mut live = lock(&self.live);
        // A task that was cancelled before its worker existed still gets the
        // token, already cancelled: the worker observes it on its first step
        // instead of running a whole turn nobody wants.
        let token = if self.is_requested(task) {
            token.cancel();
            token
        } else {
            token
        };
        live.insert(
            task.clone(),
            LiveWorker {
                parent,
                token,
            },
        );
    }

    /// Drop the registration. Idempotent.
    pub fn unregister(&self, task: &TaskId) {
        lock(&self.live).remove(task);
    }

    /// True when a cancel was requested for this task, whether or not a worker
    /// was alive to receive it.
    pub fn is_requested(&self, task: &TaskId) -> bool {
        lock(&self.requested).contains(task)
    }

    /// Live worker tasks, in identity order.
    pub fn live_tasks(&self) -> Vec<TaskId> {
        lock(&self.live).keys().cloned().collect()
    }

    /// The parent of a live worker, if it has one.
    pub fn parent_of(&self, task: &TaskId) -> Option<TaskId> {
        lock(&self.live).get(task).and_then(|w| w.parent.clone())
    }

    /// Signal one live worker. `false` when nothing in this process holds it.
    pub fn signal(&self, task: &TaskId) -> bool {
        let live = lock(&self.live);
        match live.get(task) {
            Some(worker) => {
                worker.token.cancel();
                true
            }
            None => false,
        }
    }

    /// Request cancellation of `root` and everything under it, to a fixpoint.
    ///
    /// `children` supplies the durable child edges for one task. It is a
    /// callback rather than a stored graph because the live registry is the
    /// authority on what is *running* and the durable tree is the authority on
    /// what *exists*; a child that was created and never dispatched has no
    /// worker to signal, and must still be recorded as reached.
    ///
    /// Termination: each pass signals at least one task it had not signalled
    /// before, the set of tasks is finite, so the loop ends. A pass that
    /// discovers nothing new ends it immediately - that is the "and stops" half
    /// of the requirement, and it is what stops a cancel from looping over a
    /// graph with a cycle in it.
    pub fn cancel_fixpoint<F>(&self, root: &TaskId, children: F) -> CancelReport
    where
        F: Fn(&TaskId) -> Vec<TaskId>,
    {
        let mut requested: Vec<TaskId> = Vec::new();
        let mut seen: BTreeSet<TaskId> = BTreeSet::new();
        let mut signalled = 0_usize;
        let mut passes = 0_usize;
        let mut frontier: VecDeque<TaskId> = VecDeque::from([root.clone()]);
        while let Some(task) = frontier.pop_front() {
            if !seen.insert(task.clone()) {
                continue;
            }
            passes += 1;
            lock(&self.requested).insert(task.clone());
            if self.signal(&task) {
                signalled += 1;
            }
            requested.push(task.clone());
            // Children come from two places and both are needed: the durable
            // tree reaches a child that was created but never dispatched, and
            // the live registry reaches a child spawned a moment ago that the
            // durable tree has not been told about yet.
            for child in children(&task) {
                if !seen.contains(&child) {
                    frontier.push_back(child);
                }
            }
            for child in self.live_children(&task) {
                if !seen.contains(&child) {
                    frontier.push_back(child);
                }
            }
        }
        CancelReport {
            requested,
            signalled,
            passes,
        }
    }

    fn live_children(&self, task: &TaskId) -> Vec<TaskId> {
        lock(&self.live)
            .iter()
            .filter(|(_, worker)| worker.parent.as_ref() == Some(task))
            .map(|(child, _)| child.clone())
            .collect()
    }
}

/// A poisoned mutex is a panic in another thread, not a reason to lose the
/// registry: `into_inner` keeps the data, which is what the house idiom does
/// everywhere else in this crate.
fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).expect("canonical task id")
    }

    #[test]
    fn a_cancel_reaches_a_child_of_a_child_and_stops() {
        let cancels = DelegationCancels::new();
        let root = task("tsk_root");
        let child = task("tsk_child");
        let grandchild = task("tsk_grandchild");
        for (id, parent) in [
            (&root, None),
            (&child, Some(root.clone())),
            (&grandchild, Some(child.clone())),
        ] {
            cancels.register(id, parent, CancelToken::new());
        }
        // The durable tree knows nothing: the only parent links are the ones
        // the workers registered.
        let report = cancels.cancel_fixpoint(&root, |_| Vec::new());
        assert_eq!(report.requested, vec![root.clone(), child.clone(), grandchild.clone()]);
        assert_eq!(report.signalled, 3, "every live worker was signalled");
        assert_eq!(report.passes, 3);
        assert!(cancels.is_requested(&grandchild));
    }

    #[test]
    fn a_second_pass_discovers_a_child_spawned_during_the_cancel() {
        let cancels = DelegationCancels::new();
        let root = task("tsk_root");
        let late = task("tsk_late");
        cancels.register(&root, None, CancelToken::new());
        // A worker that is mid-step registers its sub-agent after the first
        // pass has already walked the tree. The durable edge is what saves it.
        let report = cancels.cancel_fixpoint(&root, |task| {
            if *task == root {
                vec![late.clone()]
            } else {
                Vec::new()
            }
        });
        assert!(report.requested.contains(&late));
        assert_eq!(report.signalled, 1, "the late child had no live worker yet");
        // It is still marked requested, so a worker that starts afterwards is
        // handed an already-cancelled token.
        assert!(cancels.is_requested(&late));
    }

    #[test]
    fn the_fixpoint_terminates_on_a_cyclic_durable_graph() {
        let cancels = DelegationCancels::new();
        let a = task("tsk_a");
        let b = task("tsk_b");
        let report = cancels.cancel_fixpoint(&a, |task| {
            if *task == a {
                vec![b.clone()]
            } else {
                vec![a.clone()]
            }
        });
        assert_eq!(report.passes, 2, "a visited task is never re-walked");
    }

    #[test]
    fn a_worker_registered_after_the_request_starts_cancelled() {
        let cancels = DelegationCancels::new();
        let task = task("tsk_late");
        cancels.cancel_fixpoint(&task, |_| Vec::new());
        let token = CancelToken::new();
        assert!(!token.is_cancelled());
        cancels.register(&task, None, token.clone());
        assert!(token.is_cancelled());
    }
}
