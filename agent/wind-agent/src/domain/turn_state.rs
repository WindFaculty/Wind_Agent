//! Turn state authority: the domain decides which transitions are legal; the
//! repository only guarantees the atomic compare-and-set.
//!
//! ```text
//! TurnStateMachine::transition(snapshot, intent) -> TransitionResult
//!        │ validates
//!        ▼
//! TransitionIntent ──► TurnRepository port ──► atomic persistence CAS
//! ```

use crate::domain::state::{TurnPhase, TurnState};
use crate::error::AgentError;
use wind_kernel::{SessionId, TurnId};

/// The fields of a turn row the runtime actually uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSnapshot {
    pub session_id: SessionId,
    pub state: TurnState,
    pub execution_phase: Option<TurnPhase>,
    /// P2.1a: someone asked for this turn to stop. The turn is *not* cancelled
    /// yet - only the runner may write that state, through `finalize`. A chat
    /// turn runs in the foreground process, so a `turn.cancel` from another
    /// process can only be recorded here; the running loop notices the flag at
    /// its next model step and stops itself, exactly as it does for an
    /// in-process cancel.
    pub cancel_requested: bool,
}

impl TurnSnapshot {
    /// A model step may only start from a non-terminal turn that is not held
    /// for recovery.
    pub fn ensure_runnable(&self, turn_id: &TurnId) -> Result<(), AgentError> {
        if self.state.is_terminal() {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: self.state.as_str().to_string(),
            });
        }
        if self.execution_phase == Some(TurnPhase::RecoveryHold) {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: "RECOVERY_HOLD".to_string(),
            });
        }
        Ok(())
    }
}

/// What the agent decided to do with a turn state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionIntent {
    /// Start (or continue) a non-terminal turn as RUNNING with a phase.
    /// Refused when the turn is terminal.
    StartRunning(Option<TurnPhase>),
    /// Update the execution phase of a RUNNING turn. Refused when the turn is
    /// not RUNNING (a terminal state is never resurrected).
    PhaseIfRunning(TurnPhase),
    /// Clear a recovery hold so the same logical turn can continue after a
    /// restart. Refused unless the turn is non-terminal and currently held.
    ClearHold,
    /// Move a non-terminal turn to a terminal state. Refused when the turn is
    /// already terminal.
    Finish(TurnState),
}

/// Result of the repository's atomic compare-and-set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionResult {
    pub previous: Option<TurnState>,
    pub current: Option<TurnState>,
    pub changed: bool,
}

impl TransitionResult {
    pub fn no_change(previous: Option<TurnState>) -> Self {
        Self {
            previous,
            current: previous,
            changed: false,
        }
    }
}

/// The single transition authority. Callers (including repositories) must not
/// invent transitions: they ask the state machine what is legal.
#[derive(Debug, Default, Clone, Copy)]
pub struct TurnStateMachine;

impl TurnStateMachine {
    /// Validate an intent against the current snapshot and describe the
    /// outcome. A refused intent yields `changed = false`; persistence must
    /// then skip every write.
    pub fn transition(
        previous: Option<&TurnSnapshot>,
        intent: TransitionIntent,
    ) -> TransitionResult {
        let previous_state = previous.map(|turn| turn.state);
        let current = match (previous_state, intent) {
            (Some(state), TransitionIntent::StartRunning(_)) if !state.is_terminal() => {
                Some(TurnState::Running)
            }
            (Some(TurnState::Running), TransitionIntent::PhaseIfRunning(_)) => {
                Some(TurnState::Running)
            }
            (Some(state), TransitionIntent::ClearHold)
                if !state.is_terminal()
                    && previous.and_then(|turn| turn.execution_phase)
                        == Some(TurnPhase::RecoveryHold) =>
            {
                Some(state)
            }
            (Some(state), TransitionIntent::Finish(target))
                if target.is_terminal() && !state.is_terminal() =>
            {
                Some(target)
            }
            _ => None,
        };
        match current {
            Some(current) => TransitionResult {
                previous: previous_state,
                current: Some(current),
                changed: true,
            },
            None => TransitionResult::no_change(previous_state),
        }
    }
}

/// Event kind for a finalized turn state. Every state that is neither
/// COMPLETED nor CANCELLED is reported as a failure.
///
/// This is the one place the domain layer names an event string. It lives here
/// rather than in [`crate::events`] because the mapping is a *consequence of
/// the state machine* — it is part of what "this state became terminal" means
/// — and moving it would make the caller responsible for picking the right
/// kind. The vocabulary of event names is otherwise owned by
/// [`crate::events`].
pub(crate) fn terminal_event_kind(state: TurnState) -> &'static str {
    match state {
        TurnState::Completed => "turn.completed",
        TurnState::Cancelled => "turn.cancelled",
        _ => "turn.failed",
    }
}
