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
    /// Holders the driver told to stop because they stopped renewing their
    /// lease. Fenced durably and in memory; their slot stays held until the
    /// quarantine backstop frees it.
    pub fenced_workers: Vec<TaskId>,
    /// One line per durable inbox row this tick applied, refused or recorded.
    /// A result that arrived early is reported here even when the scheduler
    /// itself left no receipt for it.
    pub inbox: Vec<String>,
    /// One line per decision a parent-side join made this tick. The operator's
    /// answer to "why is this parent still `VERIFYING`", which is otherwise only
    /// in a log.
    pub joins: Vec<String>,
}

impl PumpReport {
    /// Whether this tick changed anything. The driver loop's hot/idle decision,
    /// exactly like `Driver::TickReport::idle`: spin while there is work, sleep
    /// only when the tick proved it did nothing.
    pub fn did_work(&self) -> bool {
        !self.dispatched.is_empty()
            || !self.refused.is_empty()
            || !self.cancelled_before_start.is_empty()
            || !self.fenced_workers.is_empty()
            || !self.inbox.is_empty()
            || !self.joins.is_empty()
    }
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
