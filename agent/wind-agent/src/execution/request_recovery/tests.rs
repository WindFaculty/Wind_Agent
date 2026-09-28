//! Request-recovery decisions: the two-tier budget verdict, the deadline a
//! failed request hands the next attempt, and the committed/uncommitted
//! rules that decide between ending the turn and nudging the model.
//!
//! Split out of `request_recovery.rs` so the production file reads as the
//! decision itself and this file reads as the proof of it.

use super::*;

/// Phase C: `budget_verdict` is what gates the model-call dimension, and
/// `ProgressMark` is what decides `progressing`. Before this the loop used
/// the flat `used >= max` predicate, so a run still changing the workspace
/// died exactly like one that only talks.
#[test]
fn the_model_call_budget_gates_on_work_done_not_on_call_count() {
    let budget = CodingBudget {
        max_model_calls: 4,
        ..CodingBudget::default()
    };
    let soft = budget.max_model_calls;

    // A check that saw real work since the last one keeps the stretch band.
    let after_write = ProgressMark {
        effect_revision: 2,
        tool_calls: 3,
    };
    let before_write = ProgressMark {
        effect_revision: 1,
        tool_calls: 3,
    };
    assert!(after_write.advanced_from(before_write));
    assert_eq!(
        budget_verdict(
            Limit::ModelCalls,
            &budget,
            soft,
            after_write.advanced_from(before_write)
        ),
        Verdict::Continue,
        "a run that changed the workspace may cross the soft limit"
    );

    // A check with no work since the last one is not progress, even though a
    // model call did happen in between.
    let prose = ProgressMark {
        effect_revision: 1,
        tool_calls: 3,
    };
    assert!(!prose.advanced_from(before_write));
    assert!(
        matches!(
            budget_verdict(
                Limit::ModelCalls,
                &budget,
                soft,
                prose.advanced_from(before_write)
            ),
            Verdict::Stop(_)
        ),
        "a run that only talks dies at the soft limit"
    );

    // A tool call alone counts as work: reading is not nothing when the
    // verdict it feeds has not been run yet.
    let after_read = ProgressMark {
        effect_revision: 1,
        tool_calls: 4,
    };
    assert!(after_read.advanced_from(before_write));
}

/// Phase C: the per-request deadline is bounded by the turn, never by a
/// constant that would cut a healthy slow stream. This is the regression
/// guard for the real failure: the benchmark harness configures 300 s
/// because a hard task needed 263.6 s to its first visible token, so any
/// agent-side floor under that turns a good run into `FAIL_MODEL_LATENCY`.
#[test]
fn the_request_deadline_never_gets_tighter_than_the_operator_configured_one() {
    let budget = CodingBudget {
        max_model_calls: 48,
        max_wall_ms: 900_000,
        ..CodingBudget::default()
    };
    let configured = RequestTimeouts {
        // The harness's measured value.
        overall_timeout_ms: Some(300_000),
        first_token_timeout_ms: Some(300_000),
        ..RequestTimeouts::default()
    };

    // A fresh turn with 900 s left: the configured 300 s already fits, so
    // the agent adds no opinion at all.
    assert_eq!(
        derived_request_timeouts_after_failure(&budget, 0, &configured, None),
        None,
        "the operator's deadline must stand, whatever the call count"
    );

    // Mid-turn, with 600 s left: still room for the configured 300 s.
    assert_eq!(
        derived_request_timeouts_after_failure(&budget, 300_000, &configured, None),
        None
    );

    // Late in the turn, 100 s left: the request may not outlive the turn.
    let late = derived_request_timeouts_after_failure(&budget, 800_000, &configured, None)
        .expect("the turn is the binding constraint late in the run");
    assert_eq!(late.overall_timeout_ms, Some(100_000));
    assert_eq!(
        late.first_token_timeout_ms, configured.first_token_timeout_ms,
        "tightening the overall deadline must not discard the other timeouts"
    );

    // Out of wall clock: no override, the configured timeouts stand and the
    // wall-clock stop ends the run.
    assert_eq!(
        derived_request_timeouts_after_failure(&budget, 900_000, &configured, None),
        None
    );
    assert_eq!(
        derived_request_timeouts_after_failure(&budget, 950_000, &configured, None),
        None
    );
}

/// Phase C with no configured deadline at all (the current composition root
/// leaves `AgentConfig::timeouts` empty): the turn's remaining wall clock is
/// the only bound, and it must be generous rather than a small constant.
#[test]
fn without_a_configured_deadline_the_turn_is_the_only_bound() {
    let budget = CodingBudget {
        max_wall_ms: 900_000,
        ..CodingBudget::default()
    };
    let none = RequestTimeouts::default();
    let fresh = derived_request_timeouts_after_failure(&budget, 0, &none, None)
        .expect("a fresh turn has a bound")
        .overall_timeout_ms
        .expect("an overall deadline");
    assert_eq!(
        fresh, 900_000,
        "a first request must not be cut to a fraction of the turn it belongs to"
    );
    assert!(fresh > 300_000);
}

/// Phase C: the wall clock outranks the model-call budget — a run that is
/// still changing the workspace still stops when the turn is out of time.
#[test]
fn the_wall_clock_stops_the_run_before_the_model_call_budget() {
    let budget = CodingBudget {
        max_model_calls: 4,
        ..CodingBudget::default()
    };
    assert_eq!(
        budget_stop_reason(&budget, 0, true, true),
        Some(stop_condition::WALL_CLOCK_REASON.to_string())
    );
}

/// Phase A: a committed failure ends the turn, an uncommitted one is
/// retried, and the streak is bounded by `max_request_timeouts`.
#[test]
fn an_uncommitted_request_failure_is_nudged_until_the_streak_is_spent() {
    assert_eq!(
        request_failure(true, 1, 2, "stream reset"),
        RequestFailure::EndTurn,
        "content the user already saw must not be retried away"
    );
    assert_eq!(
        request_failure(false, 1, 2, "stream reset"),
        RequestFailure::Nudge { streak: 1 }
    );
    assert_eq!(
        request_failure(false, 2, 2, "stream reset"),
        RequestFailure::Nudge { streak: 2 }
    );
    let RequestFailure::Fail { reason } = request_failure(false, 3, 2, "stream reset") else {
        panic!("a spent streak must fail the turn");
    };
    assert!(reason.contains("failed 3 times in a row"), "{reason}");
    assert!(reason.contains("max_request_timeouts = 2"), "{reason}");
    assert!(reason.contains("stream reset"), "{reason}");
}

// ------------------------------------------------------------------ G3

/// G3.1: a request that died holding its deadline hands the next attempt
/// less than it handed itself. The measured case is 362.4 s on `a-mimo-10`;
/// with the harness's 300 s overall deadline and 600 s of turn left, the
/// pre-G3 derivation answered 300 s again — the same number that had just
/// been proven too generous, four times over in that run.
#[test]
fn a_deadline_that_already_failed_gets_a_smaller_one_for_the_next_attempt() {
    let budget = CodingBudget {
        max_wall_ms: 900_000,
        ..CodingBudget::default()
    };
    let configured = RequestTimeouts {
        overall_timeout_ms: Some(300_000),
        first_token_timeout_ms: Some(300_000),
        ..RequestTimeouts::default()
    };

    // Nothing has failed in this turn: the operator's deadline stands, and
    // the Phase C rule about never going below a measured latency holds.
    assert_eq!(
        derived_request_timeouts_after_failure(&budget, 0, &configured, None),
        None,
        "a first request has no failure evidence to act on"
    );

    // The turn still has 600 s, so the turn's own bound would repeat 300 s.
    // The previous attempt burned that 300 s and returned nothing.
    let retry =
        derived_request_timeouts_after_failure(&budget, 300_000, &configured, Some(300_000))
            .expect("the retry still has a bound");
    assert_eq!(retry.overall_timeout_ms, Some(150_000));
    assert!(
        retry.overall_timeout_ms < configured.overall_timeout_ms,
        "the retry must get a smaller budget than the attempt that failed: {retry:?}"
    );
    assert_eq!(
        retry.first_token_timeout_ms, configured.first_token_timeout_ms,
        "shrinking the overall deadline must not discard the other timeouts"
    );

    // The measured 362.4 s failure, on a turn with plenty of room left.
    let measured = derived_request_timeouts_after_failure(
        &budget,
        0,
        &RequestTimeouts {
            overall_timeout_ms: Some(362_400),
            ..configured
        },
        Some(362_400),
    )
    .expect("the retry still has a bound");
    assert_eq!(measured.overall_timeout_ms, Some(181_200));

    // A failure that returned inside the allowance is not latency evidence,
    // so the operator's deadline must survive it untouched.
    assert_eq!(
        derived_request_timeouts_after_failure(&budget, 0, &configured, Some(200)),
        None,
        "a 200 ms connection error says nothing about how long the model thinks"
    );

    // The decay converges instead of oscillating: 362 -> 181 -> 90 -> 60.
    // Seeded with the first measured failure, because the attempt before it
    // is the one that returned `None` above — it had no evidence to act on.
    let mut elapsed = 0;
    let mut deadlines = Vec::new();
    let mut last_failure = Some(362_400);
    for burned in [181_200, 90_600, 45_300] {
        let step = derived_request_timeouts_after_failure(
            &budget,
            elapsed,
            &RequestTimeouts {
                overall_timeout_ms: Some(362_400),
                ..configured
            },
            last_failure,
        )
        .expect("a bound")
        .overall_timeout_ms
        .expect("an overall deadline");
        deadlines.push(step);
        last_failure = Some(burned);
        elapsed += step;
    }
    assert_eq!(deadlines, vec![181_200, 90_600, 60_000]);

    // A zero deadline is never handed out: the allowance is the floor.
    assert_eq!(decayed_retry_ms(Some(1)), None);
    assert_eq!(
        decayed_retry_ms(Some(RETRY_ALLOWANCE_MS)),
        Some(RETRY_ALLOWANCE_MS)
    );
}

/// G3.2: a long timeout and a fast connection error are the same *count* and
/// different *cost*, and the difference has to reach the next attempt's
/// deadline. Without it, one 362 s timeout and one 200 ms connection reset
/// buy the retry exactly the same budget.
#[test]
fn a_deadline_failure_and_a_refused_request_are_handled_differently() {
    let budget = CodingBudget {
        max_wall_ms: 900_000,
        ..CodingBudget::default()
    };
    let configured = RequestTimeouts {
        overall_timeout_ms: Some(300_000),
        ..RequestTimeouts::default()
    };

    let timed_out = request_failure_with_cost(
        false,
        1,
        3,
        FailureCost {
            elapsed_ms: 362_400,
            turn_waste_ms: 362_400,
            cause: FailureCause::Deadline,
        },
        DeadTimeVerdict::Proceed,
        "model request timeout expired",
    );
    let refused = request_failure_with_cost(
        false,
        1,
        3,
        FailureCost {
            elapsed_ms: 200,
            turn_waste_ms: 200,
            cause: FailureCause::Refused,
        },
        DeadTimeVerdict::Proceed,
        "connection closed before response",
    );

    // Same streak, same bound, same outcome: the turn survives both.
    assert_eq!(timed_out.outcome, RequestFailure::Nudge { streak: 1 });
    assert_eq!(refused.outcome, RequestFailure::Nudge { streak: 1 });

    // Different consequence: only the one that held a deadline may shrink
    // the next request's budget.
    assert_eq!(timed_out.decay_from_ms, Some(362_400));
    assert_eq!(
        refused.decay_from_ms, None,
        "a request refused before it held a deadline is evidence about \
         reachability, not about latency"
    );
    let after_timeout =
        derived_request_timeouts_after_failure(&budget, 0, &configured, timed_out.decay_from_ms)
            .expect("a bound")
            .overall_timeout_ms
            .expect("an overall deadline");
    let after_refusal =
        derived_request_timeouts_after_failure(&budget, 0, &configured, refused.decay_from_ms);
    assert_eq!(after_timeout, 181_200);
    assert_eq!(after_refusal, None, "the operator's 300 s still stands");

    // The cause, not the duration, is what separates those two — so the
    // split has to hold when the two are made to cost the *same*. A
    // `CONNECTION` failure can burn a long connect timeout
    // (`RequestTimeouts::connect_timeout_ms`); it is still not a statement
    // about how long the model needs, and cutting the next attempt's
    // deadline on that evidence would repeat the mistake
    // `derived_request_timeouts` documents.
    let slow_refusal = request_failure_with_cost(
        false,
        1,
        3,
        FailureCost {
            elapsed_ms: 90_000,
            turn_waste_ms: 90_000,
            cause: FailureCause::Refused,
        },
        DeadTimeVerdict::Proceed,
        "connect timeout expired",
    );
    let same_spend_deadline = request_failure_with_cost(
        false,
        1,
        3,
        FailureCost {
            elapsed_ms: 90_000,
            turn_waste_ms: 90_000,
            cause: FailureCause::Deadline,
        },
        DeadTimeVerdict::Proceed,
        "model request timeout expired",
    );
    assert_eq!(slow_refusal.outcome, same_spend_deadline.outcome);
    assert_eq!(slow_refusal.decay_from_ms, None);
    assert_eq!(same_spend_deadline.decay_from_ms, Some(90_000));
    assert_eq!(
        derived_request_timeouts_after_failure(&budget, 0, &configured, slow_refusal.decay_from_ms),
        None,
        "a 90 s connect timeout must not shrink the next attempt's budget"
    );
    assert_eq!(
        derived_request_timeouts_after_failure(
            &budget,
            0,
            &configured,
            same_spend_deadline.decay_from_ms
        )
        .expect("a bound")
        .overall_timeout_ms,
        Some(60_000),
        "the same 90 s spent on a deadline does shrink it"
    );

    // A `Deadline` failure that returned inside the allowance is still not
    // evidence, so a 12 s first-token timeout keeps the configured budget.
    let quick_timeout = request_failure_with_cost(
        false,
        1,
        3,
        FailureCost {
            elapsed_ms: 12_000,
            turn_waste_ms: 12_000,
            cause: FailureCause::Deadline,
        },
        DeadTimeVerdict::Proceed,
        "model request timeout expired",
    );
    assert_eq!(quick_timeout.decay_from_ms, None);

    // Both still count against the streak: a provider that is simply
    // unreachable must not become an unbounded loop.
    for cause in [FailureCause::Deadline, FailureCause::Refused] {
        let spent = request_failure_with_cost(
            false,
            4,
            3,
            FailureCost {
                elapsed_ms: 200,
                turn_waste_ms: 200,
                cause,
            },
            DeadTimeVerdict::Proceed,
            "still down",
        );
        assert!(
            matches!(spent.outcome, RequestFailure::Fail { .. }),
            "{cause:?} must still be bounded by the streak"
        );
    }
}

/// G3.2's input contract: the taxonomy maps to the two causes, and the
/// provider-side kinds stay on the fail-closed side because §3.1 of the plan
/// records twelve in-process failures labelled `SERVICE_UNAVAILABLE` that had
/// actually run out the 360 s deadline.
#[test]
fn error_kinds_map_to_the_cause_they_prove() {
    assert_eq!(
        FailureCause::from_error_kind("TIMEOUT"),
        FailureCause::Deadline
    );
    assert_eq!(
        FailureCause::from_error_kind("STREAM_INTERRUPTED"),
        FailureCause::Deadline
    );
    for fabricated in [
        "SERVICE_UNAVAILABLE",
        "PROVIDER_INTERNAL",
        "OVERLOADED",
        "MALFORMED_RESPONSE",
        "UNKNOWN",
        "SOMETHING_NEW",
    ] {
        assert_eq!(
            FailureCause::from_error_kind(fabricated),
            FailureCause::Deadline,
            "{fabricated} must not be read as fast until G4 stops fabricating it"
        );
    }
    for refused in [
        "CONNECTION",
        "AUTHENTICATION",
        "PERMISSION",
        "RATE_LIMIT",
        "QUOTA",
        "INVALID_REQUEST",
        "CAPABILITY_UNSUPPORTED",
        "CONTEXT_OVERFLOW",
        "CANCELLED",
        "MODEL_UNAVAILABLE",
        "MODEL_NOT_FOUND",
        "CONTENT_FILTERED",
        "PROTOCOL_VIOLATION",
        "MODEL_ACCESS_DENIED",
    ] {
        assert_eq!(
            FailureCause::from_error_kind(refused),
            FailureCause::Refused,
            "{refused} provably never held a deadline"
        );
    }
}

/// G3.3: the turn's dead-time allowance outranks the streak. Two hundred
/// milliseconds of connection resets say nothing about a turn that has
/// already burned 368 900 ms on requests which returned no answer — and
/// `max_request_timeouts` alone would keep going.
#[test]
fn a_turn_that_has_burned_its_dead_time_allowance_stops_and_names_the_numbers() {
    let cost = FailureCost {
        elapsed_ms: 200,
        turn_waste_ms: 368_900,
        cause: FailureCause::Refused,
    };
    let veto = DeadTimeVerdict::Vetoed(crate::budget::DeadTimeVeto {
        allowance_ms: 234_000,
        burned_ms: 368_900,
    });
    let recovery =
        request_failure_with_cost(false, 1, 3, cost, veto, "connection closed before response");
    assert_eq!(recovery.decay_from_ms, None);
    let RequestFailure::Fail { reason } = &recovery.outcome else {
        panic!("a spent dead-time allowance must fail the turn: {recovery:?}");
    };
    assert!(
        reason.contains("368900") && reason.contains("234000"),
        "the reason must name both numbers: {reason}"
    );
    assert!(
        reason.contains("connection closed before response"),
        "the reason must still name the provider error: {reason}"
    );
    assert!(
        reason.contains("max_request_timeouts = 3"),
        "the reason must say the count bound was not what stopped it: {reason}"
    );

    // Content the user already saw still outranks the ledger: the turn ends,
    // and it is the ordinary end, not a budget stop.
    let committed = request_failure_with_cost(true, 1, 3, cost, veto, "stream reset");
    assert_eq!(committed.outcome, RequestFailure::EndTurn);

    // The streak-bound reason carries the dead time as well, so an operator
    // can tell 0.6 s of resets from 1 086 s of timeouts.
    let spent = request_failure_with_cost(
        false,
        4,
        3,
        FailureCost {
            elapsed_ms: 362_400,
            turn_waste_ms: 1_086_000,
            cause: FailureCause::Deadline,
        },
        DeadTimeVerdict::Proceed,
        "model request timeout expired",
    );
    let RequestFailure::Fail { reason } = &spent.outcome else {
        panic!("a spent streak must fail the turn: {spent:?}");
    };
    assert!(
        reason.contains("dead time burned in this turn: 1086000 ms"),
        "{reason}"
    );
    assert!(
        reason.contains("the request held a deadline"),
        "the reason must name the cause: {reason}"
    );

    // The pre-G3 path measured nothing and must not claim a figure.
    let RequestFailure::Fail { reason } = request_failure(false, 4, 3, "stream reset") else {
        panic!("a spent streak must fail the turn");
    };
    assert!(
        !reason.contains("dead time burned"),
        "an unmeasured path must not report a dead-time figure: {reason}"
    );
}
