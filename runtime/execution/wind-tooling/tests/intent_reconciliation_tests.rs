//! FX03-W3: intent-receipt ledger and crash reconciliation.
//!
//! These integration tests pin the safety contract of the durable tool
//! lifecycle exposed by `wind-tooling`:
//!
//! 1. Intent is persisted (`Dispatching`) before any external side effect.
//! 2. An in-flight crash can only resolve to `OutcomeUnknown`.
//! 3. `OutcomeUnknown` is fail-closed: no automatic retry or transition.
//! 4. Terminal states are immutable.
//! 5. Attempts are budgeted and oversized output is bounded.

use wind_tooling::{
    bound_output, AttemptBudget, AttemptBudgetError, ToolOperationState, MAX_RESULT_DATA_BYTES,
};

/// 1. Intent persistence: `Dispatching` is entered before the side effect and
///    is the first state that may have produced an external effect.
#[test]
fn test_intent_persisted_before_side_effect() {
    use ToolOperationState as St;

    // The pre-dispatch progression is legal, one step at a time.
    let progression = [St::Created, St::Validated, St::Authorized, St::Dispatching];
    for window in progression.windows(2) {
        assert!(
            window[0].can_transition_to(window[1]),
            "{} -> {} must be legal",
            window[0],
            window[1]
        );
    }

    // No pre-dispatch state may have produced a side effect.
    for state in [
        St::Created,
        St::Validated,
        St::Authorized,
        St::WaitingApproval,
    ] {
        assert!(
            !state.may_have_side_effect(),
            "{state} must not be classified as post-side-effect"
        );
    }

    // `Dispatching` is the intent marker persisted *before* the effect and is
    // strictly classified as possibly having a side effect.
    assert!(
        St::Dispatching.may_have_side_effect(),
        "Dispatching must be recorded as may-have-side-effect before dispatch"
    );
    assert!(St::Dispatched.may_have_side_effect());
    assert!(St::OutcomeUnknown.may_have_side_effect());

    // Intent cannot be skipped: Authorized goes only to Dispatching/Cancelled.
    assert!(St::Authorized.can_transition_to(St::Dispatching));
    assert!(!St::Created.can_transition_to(St::Dispatching));
    assert!(!St::Validated.can_transition_to(St::Dispatching));
}

/// 2. In-flight crash: an unconfirmed operation that crashed while
///    `Dispatching` or `Dispatched` reconciles to `OutcomeUnknown`.
#[test]
fn test_in_flight_crash_resolves_to_outcome_unknown() {
    use ToolOperationState as St;

    assert!(
        St::Dispatching.can_transition_to(St::OutcomeUnknown),
        "a crash during Dispatching must resolve to OutcomeUnknown"
    );
    assert!(
        St::Dispatched.can_transition_to(St::OutcomeUnknown),
        "a crash after Dispatched must resolve to OutcomeUnknown"
    );

    // The crash transition is derived only from post-side-effect states; a
    // pre-dispatch crash can never claim an unknown external outcome.
    for state in [
        St::Created,
        St::Validated,
        St::Authorized,
        St::WaitingApproval,
    ] {
        assert!(
            !state.can_transition_to(St::OutcomeUnknown),
            "{state} -> OutcomeUnknown must be illegal (no side effect yet)"
        );
    }
}

/// 3. Fail-closed reconciliation: `OutcomeUnknown` blocks automatic retry and
///    permits no automatic transition without an explicit reconciliation.
#[test]
fn test_outcome_unknown_fail_closed_blocks_automatic_retry() {
    use ToolOperationState as St;

    assert!(!St::OutcomeUnknown.is_terminal());

    for target in St::ALL {
        assert!(
            !St::OutcomeUnknown.can_transition_to(*target),
            "OutcomeUnknown -> {target} must be blocked until reconciled"
        );
    }
}

/// 4. Terminal immutability: terminal states cannot transition anywhere.
#[test]
fn test_terminal_immutability() {
    use ToolOperationState as St;

    let terminal = [St::Succeeded, St::Failed, St::Denied, St::Cancelled];
    for state in terminal {
        assert!(state.is_terminal(), "{state} must be terminal");
        for target in St::ALL {
            assert!(
                !state.can_transition_to(*target),
                "terminal {state} -> {target} must be illegal"
            );
        }
    }

    // Non-terminal states are explicitly not terminal.
    for state in [
        St::Created,
        St::Validated,
        St::Authorized,
        St::WaitingApproval,
        St::Dispatching,
        St::Dispatched,
        St::OutcomeUnknown,
    ] {
        assert!(!state.is_terminal(), "{state} must not be terminal");
    }
}

/// 5. Attempt budgeting and bounded result normalization.
#[test]
fn test_attempt_budgeting_and_output_capping() {
    let budget = AttemptBudget::new(3);

    // Attempts are numbered until the budget is spent.
    assert_eq!(budget.next_attempt(0), Ok(1));
    assert_eq!(budget.next_attempt(1), Ok(2));
    assert_eq!(budget.next_attempt(2), Ok(3));
    assert_eq!(
        budget.next_attempt(3),
        Err(AttemptBudgetError::Exhausted { max_attempts: 3 }),
        "attempts beyond the budget must be refused"
    );

    // A zero budget refuses every attempt.
    assert_eq!(
        AttemptBudget::new(0).next_attempt(0),
        Err(AttemptBudgetError::Exhausted { max_attempts: 0 })
    );

    // Oversized outputs keep their head and tail with a marker recording the
    // original size; the inline payload never exceeds the cap.
    let oversized = serde_json::json!({ "content": "x".repeat(MAX_RESULT_DATA_BYTES + 1) });
    let bounded = bound_output(&oversized);
    assert_eq!(bounded["truncated"], serde_json::json!(true));
    assert!(
        bounded["bytes"].as_u64().expect("byte count") > MAX_RESULT_DATA_BYTES as u64,
        "the marker records the oversized length"
    );
    assert!(
        bounded["head"].as_str().is_some_and(|h| !h.is_empty()),
        "P1.3: the head is where a tool's error message lives; it must survive"
    );
    assert!(
        bounded["tail"].as_str().is_some_and(|t| !t.is_empty()),
        "P1.3: the tail carries the closing status; it must survive"
    );
    assert!(
        serde_json::to_string(&bounded).expect("serialize").len() <= MAX_RESULT_DATA_BYTES,
        "bounded output must fit under the cap"
    );

    // Outputs at or below the cap stay inline and unchanged.
    let inline = serde_json::json!({ "content": "small" });
    assert_eq!(bound_output(&inline), inline);
}
