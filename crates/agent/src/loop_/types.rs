//! Kiểu dùng chung giữa các bước của vòng lượt và báo cáo model call.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use windagent_gateway::{GatewayError, Usage};
use windagent_protocol::v3::ItemId;

use crate::session::{PersistedToolCall, SessionError};
use crate::tools::ToolOutcome;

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

/// Routing metadata of one streamed call, recorded in the usage ledger.
#[derive(Debug, Clone, Default)]
pub(super) struct StepRouting {
    pub(super) task_kind: Option<String>,
    pub(super) cause: Option<String>,
    pub(super) note: Option<String>,
}

pub(super) enum LoopEnd {
    Completed,
    HookStopped,
    Cancelled,
    Failed(String),
    BudgetExhausted(String),
    EmptyResponseLimit(String),
}

pub(super) struct ModelFailure {
    pub(super) error: GatewayError,
    pub(super) message: String,
    pub(super) partial_item_id: Option<ItemId>,
}

pub(super) struct StreamModelOutcome {
    pub(super) end: StreamEnd,
    pub(super) model: windagent_protocol::v3::ModelRef,
}

pub(super) enum DriveWait {
    Done(Result<LoopEnd, SessionError>),
    CleanupTimedOut,
}

pub(super) struct AssembledCall {
    pub(super) index: u32,
    pub(super) id: String,
    pub(super) name: String,
    pub(super) arguments: String,
}

pub(super) struct StreamEnd {
    pub(super) tool_calls: Vec<(PersistedToolCall, Option<String>)>,
    pub(super) text_empty: bool,
    pub(super) truncated: bool,
    /// Bị cắt vì hết ngân sách trả lời khi mới chỉ suy nghĩ.
    pub(super) reasoning_cut: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolBatchEnd {
    SafetyStopped(u64),
    Continue,
    Cancelled,
}

pub(super) struct CallRuntime {
    pub(super) call: PersistedToolCall,
    pub(super) tool: Option<Arc<dyn crate::tools::Tool>>,
    pub(super) args: Result<Value, String>,
}

/// Ngữ cảnh submit gate tại một step (M4 P4.3): drive_turn chụp từ state
/// finish pipeline của lượt để `execute_one` kiểm tra submit qua cùng pipeline.
pub(super) struct SubmitGateContext {
    pub(super) budget_final: bool,
    pub(super) budget_low: bool,
    pub(super) bounces: BTreeMap<String, u8>,
    pub(super) review_bounces: u8,
    pub(super) review_fired_key: Option<String>,
    /// Các lần submit bị pipeline từ chối trong đợt tool này; drive_turn cộng
    /// chúng vào cùng trần bounce với bare text (CT-9) để submit lặp lại
    /// không thể bị từ chối mãi.
    pub(super) consumed: std::sync::Mutex<Vec<SubmitBounce>>,
}

/// Một lần submit bị từ chối: khóa workflow (hard/soft) hoặc khóa review.
pub(super) enum SubmitBounce {
    Block { key: String, hard: bool },
    Review { key: String },
}

pub(super) struct ToolRunResult {
    pub(super) call: PersistedToolCall,
    pub(super) tool_name: String,
    pub(super) outcome: ToolOutcome,
}
