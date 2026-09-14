//! P04 turn state authority: the state machine decides which transitions are
//! legal; the repository only applies the atomic compare-and-set.

use wind_agent::{TransitionIntent, TurnSnapshot, TurnStateMachine};
use wind_agent::{TurnPhase, TurnState};
use wind_kernel::SessionId;

fn snapshot(state: TurnState, phase: Option<TurnPhase>) -> TurnSnapshot {
    TurnSnapshot {
        session_id: SessionId::new("ses_state").unwrap(),
        state,
        execution_phase: phase,
    }
}

#[test]
fn finish_from_non_terminal_is_allowed_exactly_once() {
    for state in [TurnState::Created, TurnState::Running] {
        let turn = snapshot(state, Some(TurnPhase::WaitingModel));
        let result = TurnStateMachine::transition(
            Some(&turn),
            TransitionIntent::Finish(TurnState::Completed),
        );
        assert!(result.changed);
        assert_eq!(result.previous, Some(state));
        assert_eq!(result.current, Some(TurnState::Completed));
    }
}

#[test]
fn terminal_turn_is_never_resurrected() {
    for state in [
        TurnState::Completed,
        TurnState::Failed,
        TurnState::Cancelled,
    ] {
        let turn = snapshot(state, None);
        for intent in [
            TransitionIntent::Finish(TurnState::Completed),
            TransitionIntent::PhaseIfRunning(TurnPhase::WaitingTool),
            TransitionIntent::StartRunning(Some(TurnPhase::WaitingModel)),
        ] {
            let result = TurnStateMachine::transition(Some(&turn), intent);
            assert!(!result.changed, "terminal {state} must not change");
            assert_eq!(result.current, Some(state));
        }
    }
}

#[test]
fn phase_update_requires_running() {
    let running = snapshot(TurnState::Running, Some(TurnPhase::WaitingModel));
    let result = TurnStateMachine::transition(
        Some(&running),
        TransitionIntent::PhaseIfRunning(TurnPhase::WaitingTool),
    );
    assert!(result.changed);
    assert_eq!(result.current, Some(TurnState::Running));

    let created = snapshot(TurnState::Created, Some(TurnPhase::WaitingModel));
    let result = TurnStateMachine::transition(
        Some(&created),
        TransitionIntent::PhaseIfRunning(TurnPhase::WaitingTool),
    );
    assert!(!result.changed);
}

#[test]
fn start_running_is_allowed_for_created_and_running() {
    for state in [TurnState::Created, TurnState::Running] {
        let turn = snapshot(state, None);
        let result = TurnStateMachine::transition(
            Some(&turn),
            TransitionIntent::StartRunning(Some(TurnPhase::WaitingModel)),
        );
        assert!(result.changed);
        assert_eq!(result.current, Some(TurnState::Running));
    }
}

#[test]
fn missing_turn_never_transitions() {
    let result = TurnStateMachine::transition(None, TransitionIntent::Finish(TurnState::Completed));
    assert!(!result.changed);
    assert_eq!(result.previous, None);
    assert_eq!(result.current, None);
}
