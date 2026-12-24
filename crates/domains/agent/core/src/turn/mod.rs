//! Turn state machine and cancellation (DES-G3-004, ADR-G1-002).

use tokio_util::sync::CancellationToken;
use windagent_session_api::TurnState;
use windagent_types::{ModelRef, TurnId};

/// Persisted view of one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRecord {
    pub turn_id: TurnId,
    pub parent_turn_id: Option<TurnId>,
    pub state: TurnState,
    pub stop_reason: Option<String>,
    pub model_ref: ModelRef,
    pub started_seq: u64,
    pub ended_seq: Option<u64>,
}

impl TurnRecord {
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            TurnState::Cancelled
                | TurnState::Completed
                | TurnState::Failed
                | TurnState::Interrupted
                | TurnState::FailedCleanup
        )
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(self.state, TurnState::Queued | TurnState::Running)
    }
}

/// The single turn currently owned by the loop.
#[derive(Debug, Clone)]
pub struct ActiveTurn {
    pub turn_id: TurnId,
    /// Model captured at prompt time; `set_model` applies to the next call.
    pub model_ref: ModelRef,
    pub cancel: CancellationToken,
}

/// `stop_reason` của lượt dừng giữa chừng vì `Session::pause_turn`.
pub const STOP_REASON_PAUSED: &str = "paused";

/// Final result of running one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutcome {
    pub turn_id: TurnId,
    pub state: TurnState,
    pub stop_reason: String,
    pub error: Option<String>,
}

impl TurnOutcome {
    #[must_use]
    pub fn completed(turn_id: TurnId) -> Self {
        Self {
            turn_id,
            state: TurnState::Completed,
            stop_reason: "end_turn".to_string(),
            error: None,
        }
    }

    #[must_use]
    pub fn cancelled(turn_id: TurnId) -> Self {
        Self {
            turn_id,
            state: TurnState::Cancelled,
            stop_reason: "cancelled".to_string(),
            error: None,
        }
    }
}
