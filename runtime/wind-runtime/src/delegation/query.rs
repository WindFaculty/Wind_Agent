use wind_adapters::persistence::{DelegationWriter, WorkerResultRepository, WorkerResultRow};
use wind_agent::budget::{BudgetAccount, ReservationRecord};
use wind_agent::{Assignment, AssignmentId, AttemptReceipt, TaskState};
use wind_kernel::TaskId;

use super::runtime::DelegationRuntime;
use super::{ChildPlan, DelegationError, HeartbeatReport};

impl DelegationRuntime {
    pub fn task_state(&self, task: &TaskId) -> Option<TaskState> {
        self.core
            .with_scheduler(|scheduler| scheduler.state_of(task))
    }

    pub fn durable_task_state(&self, task: &TaskId) -> Result<Option<TaskState>, DelegationError> {
        Ok(self.core.read_task_state(task)?)
    }

    pub fn assignment_of(&self, task: &TaskId) -> Option<Assignment> {
        self.core
            .with_scheduler(|scheduler| scheduler.assignment_of(task).cloned())
    }

    /// The lease the scheduler issued for a task, if any. `expires_at_ms` is
    /// what the supervisor moves, so it is the only way to observe mechanism 2
    /// from outside: read it twice across a blocking turn and it moved.
    pub fn lease_of(&self, task: &TaskId) -> Option<wind_agent::AssignmentLease> {
        self.core
            .with_scheduler(|scheduler| scheduler.leases().current(task).cloned())
    }

    pub fn ready(&self) -> Vec<TaskId> {
        self.core
            .with_scheduler(|scheduler| scheduler.ready_queue())
    }

    pub fn occupancy(&self) -> usize {
        self.core.with_scheduler(|scheduler| scheduler.occupancy())
    }

    pub fn receipts(&self) -> Vec<AttemptReceipt> {
        self.core
            .with_scheduler(|scheduler| scheduler.receipts().to_vec())
    }

    /// Tasks with a live worker thread in this process.
    pub fn live_workers(&self) -> Vec<TaskId> {
        self.core.cancels.live_tasks()
    }

    /// What the supervisor thread of a finished worker did. `None` for a task
    /// that has not finished, and the only place the renewal count and the
    /// supervisor's own thread id are observable.
    pub fn heartbeat_report(&self, task: &TaskId) -> Option<HeartbeatReport> {
        self.core
            .heartbeats
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(task)
            .cloned()
    }

    /// The capability set a worker was actually issued, which is what a spawn
    /// request is checked against.
    pub fn issued_grants(&self, task: &TaskId) -> Vec<String> {
        self.core
            .issued_grants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(task)
            .cloned()
            .unwrap_or_default()
    }

    pub fn budget_account(&self, task: &TaskId) -> Option<BudgetAccount> {
        self.core.budget().account(task)
    }

    pub fn current_reservation(
        &self,
        parent: &TaskId,
        child: &TaskId,
    ) -> Option<ReservationRecord> {
        self.core.budget().current_reservation(parent, child)
    }

    /// The one durable record a worker turn owes, read back. `None` means the
    /// turn has not landed one yet - which, for a finished worker, is a bug and
    /// not a state.
    pub fn worker_result(
        &self,
        assignment_id: &AssignmentId,
        generation: u64,
    ) -> Result<Option<WorkerResultRow>, DelegationError> {
        let assignment_id = assignment_id.clone();
        Ok(self
            .core
            .storage
            .read(move |conn| WorkerResultRepository.get(conn, &assignment_id, generation))?)
    }

    /// Every task in this runtime's plan, in the scheduler's topological order.
    pub fn tasks(&self) -> Vec<TaskId> {
        self.core
            .with_scheduler(|scheduler| scheduler.tasks().to_vec())
    }

    /// The plan entry for one task: the role, the parent link, the budget and
    /// the verify command the worker was issued. This is the in-memory plan, not
    /// the durable row; the durable state is read through
    /// [`DelegationRuntime::durable_task_state`] and
    /// [`DelegationRuntime::worker_results`].
    pub fn plan_of(&self, task: &TaskId) -> Option<ChildPlan> {
        self.core
            .plans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(task)
            .cloned()
    }

    /// Every durable `worker_results` row of one task, generation order.
    ///
    /// Read straight from SQLite, so it is independent of any worker's own
    /// response and survives the worker being gone. `UNIQUE(assignment_id,
    /// generation)` means "exactly one" is a schema fact, not a claim.
    pub fn worker_results(&self, task: &TaskId) -> Result<Vec<WorkerResultRow>, DelegationError> {
        let task = task.clone();
        Ok(self
            .core
            .storage
            .read(move |conn| WorkerResultRepository.list_for_task(conn, &task))?)
    }

    /// The `role` a task's assignment was durably issued under, read from
    /// `task_assignments`. `worker_results` has no role column, so this is the
    /// only place the role a worker actually ran under is observable.
    pub fn durable_role(&self, task: &TaskId) -> Result<Option<String>, DelegationError> {
        let task = task.clone();
        Ok(self
            .core
            .storage
            .read(move |conn| DelegationWriter.latest_role(conn, &task))?)
    }
}
