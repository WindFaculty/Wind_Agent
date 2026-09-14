//! Pure transition decisions made by the agent authority.
//!
//! `domain::turn_state::TurnStateMachine` owns state validity; this module maps
//! a model response / stream failure onto the intent the repository applies
//! atomically.

use crate::domain::state::TurnState;
use crate::ports::model_port::ModelError;
use wind_model::domain::ProviderErrorKind;

/// What the agent must do after a model step produced a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompletionAction {
    /// Coding step with tool calls: wait for the tool step.
    WaitForTools,
    /// Coding step without tool calls: deterministic verification decides.
    Verify,
    /// Direct turn with an unusable response: fail with the classification.
    FailUnusable,
    /// Direct turn with a usable answer.
    Complete,
}

pub(crate) fn completion_action(
    coding_step: bool,
    has_tool_calls: bool,
    direct_unusable: bool,
) -> CompletionAction {
    if coding_step && has_tool_calls {
        CompletionAction::WaitForTools
    } else if coding_step {
        CompletionAction::Verify
    } else if direct_unusable {
        CompletionAction::FailUnusable
    } else {
        CompletionAction::Complete
    }
}

/// Terminal state for a failed model step. A provider-reported cancellation is
/// CANCELLED; everything else is FAILED.
pub(crate) fn failure_terminal_state(error: &ModelError) -> TurnState {
    if error.error.kind == ProviderErrorKind::Cancelled {
        TurnState::Cancelled
    } else {
        TurnState::Failed
    }
}
