use wind_agent::ReservationId;
use wind_kernel::TaskId;

use super::SubAgentTicket;

/// What one [`DelegationRuntime::pump`](super::runtime::DelegationRuntime::pump) did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PumpReport {
    /// One ticket per worker thread started, in dispatch order.
    pub dispatched: Vec<SubAgentTicket>,
    /// Tasks the pool had no room for. Queued, never rejected.
    pub queued: usize,
    /// Assignments this runtime refused, with the reason. Any budget taken for
    /// one was returned before the refusal was reported.
    pub refused: Vec<(TaskId, String)>,
    /// Tasks a cancel had already reached when the pool reached them. They were
    /// not started; their lease was fenced instead.
    pub cancelled_before_start: Vec<TaskId>,
}

/// What [`DelegationRuntime::submit_child`](super::runtime::DelegationRuntime::submit_child) admitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildAdmission {
    pub task_id: TaskId,
    /// The computed child capability set, for the operator log.
    pub grants: Vec<String>,
    pub reservation_id: Option<ReservationId>,
    /// Always false today, and stated rather than implied: the scheduler's graph
    /// is fixed at `open`, so a runtime-spawned child needs its own plan.
    pub dispatched: bool,
}
