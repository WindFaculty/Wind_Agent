//! Durable row shapes of the turn store.
//!
//! These are the *records* half of [`super`]: one shape per persisted row,
//! with no behaviour. What the composition root may do with them is decided by
//! the traits in [`super::port`]; what one atomic unit of work carries is
//! decided by [`super::commits`].
//!
//! If you are looking for the repository contract itself, open
//! [`super::port::TurnRepository`] — it is two screens of methods, not four
//! hundred lines of structs.

use crate::domain::state::{TurnPhase, TurnState, VerificationState};
use wind_kernel::{CorrelationId, SessionId, TaskId, Timestamp, TurnId};

/// One durable transcript message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnMessage {
    pub message_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub ordinal: u64,
    pub role: String,
    pub blocks_json: String,
    pub partial: bool,
    pub created_at: Timestamp,
}

/// One normalized model tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelToolCall {
    pub call_id: String,
    pub request_id: String,
    pub turn_id: TurnId,
    pub provider_call_id: Option<String>,
    pub tool_name: String,
    pub arguments_json: String,
    pub status: String,
    pub created_at: Timestamp,
}

/// A model request row's reconciliation-relevant view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRequestInfo {
    pub request_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub state: String,
}

/// Durable usage for one request. `None` means UNKNOWN, never zero.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecord {
    pub request_id: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_source: Option<String>,
    pub pricing_source: Option<String>,
    pub pricing_version: Option<String>,
    pub recorded_at: Timestamp,
}

/// One durable verification run.
#[derive(Debug, Clone, PartialEq)]
pub struct VerificationRun {
    pub verification_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub task_id: Option<TaskId>,
    pub plan_version: u32,
    pub state: VerificationState,
    pub criteria_json: String,
    pub result_json: Option<String>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// A new turn row (inside a caller transaction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTurn {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub ordinal: u64,
    pub state: TurnState,
    pub execution_phase: Option<TurnPhase>,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A new model request row; the adapter records the fixed initial fields
/// (REQUESTED, attempt 1, uncommitted, no timestamps but `requested_at`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewModelRequest {
    pub request_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub provider_instance: String,
    pub provider: String,
    pub model_id: String,
    pub provider_model_id: String,
    pub strategy: String,
    pub correlation_id: CorrelationId,
    pub requested_at: Timestamp,
}

/// The route that actually served a request (a fallback candidate may differ
/// from the one persisted before dispatch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestRoute {
    pub instance_id: String,
    pub provider: String,
    pub model_id: String,
    pub provider_model_id: String,
}
