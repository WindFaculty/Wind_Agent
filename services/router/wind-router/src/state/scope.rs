//! Per-request DTOs shared by admission, dispatch and recovery.

use wind_model::domain::{CancelToken, ModelRequest, Timestamp, TokenBudget};

use crate::protocol::CreateRequest;

/// Everything the runner needs to dispatch one logical request.
pub struct RunInput {
    pub model_request: ModelRequest,
    pub cancel: CancelToken,
    pub time_budget_ms: Option<u64>,
    /// Fencing token this dispatch writes under.
    pub generation: u64,
}

/// Immutable routing scope of one logical request, read once per runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestScope {
    pub model_id: String,
    pub provider_id: Option<String>,
    /// Session that submitted the request; drives the Phase 4 fairness gate.
    pub session_id: String,
    /// Absolute logical request deadline (starts at acceptance, never resets).
    pub deadline_utc: Timestamp,
    /// Wind-supplied task deadline from above, when present. The effective
    /// deadline is the earlier of this and `deadline_utc` (Phase 5).
    pub task_deadline_utc: Option<Timestamp>,
    /// Original time budget, used to arm the expiry supervisor.
    pub time_budget_ms: Option<u64>,
    /// Token budget of the request; the budget ledger reserves against
    /// `max_input_tokens`/`max_output_tokens` before dispatch (WP02).
    pub token_budget: TokenBudget,
}

impl RequestScope {
    /// The effective logical deadline: the earlier of the request budget and
    /// the task deadline supplied from above.
    pub fn effective_deadline_utc(&self) -> Timestamp {
        match self.task_deadline_utc {
            Some(task) if task < self.deadline_utc => task,
            _ => self.deadline_utc,
        }
    }
}

pub(super) fn deadline_for(create: &CreateRequest, now: Timestamp) -> Timestamp {
    let logical = match create.budget.time_budget_ms {
        Some(ms) if ms > 0 => now
            .plus_millis(ms.min(i64::MAX as u64) as i64)
            .unwrap_or_else(far_future),
        _ => far_future(),
    };
    let task = match create.budget.task_deadline_ms {
        Some(ms) if ms > 0 => Some(
            now.plus_millis(ms.min(i64::MAX as u64) as i64)
                .unwrap_or_else(far_future),
        ),
        _ => None,
    };
    match task {
        Some(task) if task < logical => task,
        _ => logical,
    }
}

pub(super) fn far_future() -> Timestamp {
    Timestamp::parse("9999-12-31T23:59:59Z").expect("sentinel timestamp parses")
}
