//! Pure transition decisions made by the agent authority.
//!
//! `domain::turn_state::TurnStateMachine` owns state validity; this module maps
//! a model response / stream failure onto the intent the repository applies
//! atomically.

use crate::domain::state::TurnState;
use crate::ports::model_port::ModelError;
use crate::ports::turn_repository::FailOutcome;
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

/// Phase A: what a failed model step does to the turn.
///
/// A request that died *before* committing anything left no content behind, so
/// a coding turn can simply try again — finalizing it there is what turned one
/// provider timeout into a lost turn. Three gates stay closed:
///
/// * a cancellation is never recovered (the caller asked for the end),
/// * a request that already streamed visible content is never recovered (the
///   user saw it; hiding it and pretending nothing happened is a lie),
/// * a direct turn is never recovered (there is no loop behind it to continue).
pub(crate) fn failure_outcome(coding_step: bool, error: &ModelError) -> FailOutcome {
    let terminal = failure_terminal_state(error);
    if coding_step && !error.committed && terminal != TurnState::Cancelled {
        FailOutcome::KeepRunning
    } else {
        FailOutcome::Finish(terminal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_model::domain::{ProviderError, ProviderErrorKind};

    fn failure(kind: ProviderErrorKind, committed: bool) -> ModelError {
        ModelError {
            error: ProviderError::new(kind, "scripted failure"),
            committed,
            commitment_reason: None,
            attempts: Vec::new(),
        }
    }

    /// The gate that gives Phase A its value: a coding request that died before
    /// committing leaves the turn alive.
    #[test]
    fn an_uncommitted_coding_request_failure_keeps_the_turn_running() {
        for kind in [
            ProviderErrorKind::Timeout,
            ProviderErrorKind::Connection,
            ProviderErrorKind::RateLimit,
        ] {
            assert_eq!(
                failure_outcome(true, &failure(kind, false)),
                FailOutcome::KeepRunning,
                "{kind:?} before any content must not finalize the turn"
            );
        }
    }

    #[test]
    fn a_committed_cancellation_or_direct_turn_still_finalizes() {
        assert_eq!(
            failure_outcome(true, &failure(ProviderErrorKind::Timeout, true)),
            FailOutcome::Finish(TurnState::Failed),
            "content the user already saw cannot be hidden"
        );
        assert_eq!(
            failure_outcome(true, &failure(ProviderErrorKind::Cancelled, false)),
            FailOutcome::Finish(TurnState::Cancelled),
            "a cancellation still cancels"
        );
        assert_eq!(
            failure_outcome(false, &failure(ProviderErrorKind::Timeout, false)),
            FailOutcome::Finish(TurnState::Failed),
            "a direct turn has no loop to continue it"
        );
    }
}
