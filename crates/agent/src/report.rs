//! Model-call report persisted with `model_call_finished`.

use windagent_gateway::Usage;

/// Report persisted as `model_call_finished`.
#[derive(Debug, Clone)]
pub struct ModelCallReport {
    pub usage: Option<Usage>,
    pub stop_reason: String,
    pub error: Option<String>,
    /// Stable error name of a failed call, kept in the usage ledger.
    pub error_code: Option<String>,
    pub started: i64,
    pub ended: i64,
    pub first_byte_ms: Option<u64>,
    /// Ước lượng token của request đã gửi tại call này (M4 P1.5, chỉ
    /// trong bộ nhớ: không đổi store schema).
    pub context_tokens: u64,
    /// Số tool result đang bị projection che tại call này (M4 P1.5).
    pub masked_results: u64,
    /// Kind of task the auto model classified the turn as.
    pub task_kind: Option<String>,
    /// Why the call used its model (`auto`, `failover`, `budget_downgrade`).
    pub routing_cause: Option<String>,
    pub routing_note: Option<String>,
    /// Models tried by the call, in order.
    pub attempts: Vec<windagent_protocol::v3::ModelRef>,
}
