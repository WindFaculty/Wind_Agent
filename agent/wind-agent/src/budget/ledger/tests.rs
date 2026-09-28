//! Tests for the budget ledger.
//!
//! Split out of `ledger.rs` so the implementation file stays inside the review
//! band (`tests/architecture/file_size.rs`: <= 400 healthy, 401-700 review,
//! 701-1000 warning).

use super::*;

fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

#[test]
fn parent_reserves_before_dispatch_and_settles_actual() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(10, 20, 1000));
    let id = ledger
        .reserve(&parent, &child, BudgetAmount::new(3, 5, 300))
        .unwrap();
    assert_eq!(
        ledger.account(&parent).unwrap().available(),
        BudgetAmount::new(7, 15, 700)
    );
    ledger
        .settle(&id, BudgetAmount::new(2, 4, 250), false)
        .unwrap();
    let account = ledger.account(&parent).unwrap();
    assert_eq!(account.reserved, BudgetAmount::ZERO);
    assert_eq!(account.available(), BudgetAmount::new(8, 16, 750));
}

#[test]
fn a_child_retry_does_not_reserve_twice() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(10, 20, 1000));
    let first = ledger
        .reserve(&parent, &child, BudgetAmount::new(3, 5, 300))
        .unwrap();
    let again = ledger
        .reserve(&parent, &child, BudgetAmount::new(3, 5, 300))
        .unwrap();
    assert_eq!(first, again);
    assert_eq!(ledger.reservations.len(), 1);
    assert_eq!(
        ledger.account(&parent).unwrap().reserved,
        BudgetAmount::new(3, 5, 300)
    );
    let record = ledger.retry(&first).unwrap();
    assert_eq!(record.attempt, 2);
    assert_eq!(
        ledger.account(&parent).unwrap().reserved,
        BudgetAmount::new(3, 5, 300),
        "retry neither reserves a second time nor resets totals"
    );
}

#[test]
fn unknown_usage_keeps_the_reservation_held() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(10, 20, 1000));
    let id = ledger
        .reserve(&parent, &child, BudgetAmount::new(4, 6, 400))
        .unwrap();
    ledger.settle(&id, BudgetAmount::ZERO, true).unwrap();
    let account = ledger.account(&parent).unwrap();
    assert!(account.usage_unknown);
    assert_eq!(account.reserved, BudgetAmount::new(4, 6, 400));
    assert_eq!(account.available(), BudgetAmount::new(6, 14, 600));
}

#[test]
fn exhaustion_is_reported_with_the_shortfall() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(2, 2, 200));
    let error = ledger
        .reserve(&parent, &child, BudgetAmount::new(3, 1, 100))
        .unwrap_err();
    match error {
        BudgetError::Exhausted { available, .. } => {
            assert_eq!(available, BudgetAmount::new(2, 2, 200));
        }
        other => panic!("unexpected error {other:?}"),
    }
}

/// The audit finding: `release` subtracted `reserved` without first asking
/// whether the record still held it, so calling it twice returned the same
/// amount to the pool twice. The second subtraction did not come out of thin
/// air — it came out of a *sibling* child that was still in flight.
#[test]
fn releasing_twice_does_not_free_a_siblings_still_held_budget() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let first_child = task("tsk_first");
    let second_child = task("tsk_second");
    ledger.register(parent.clone(), BudgetAmount::new(20, 20, 2_000));

    let first = ledger
        .reserve(&parent, &first_child, BudgetAmount::new(5, 5, 500))
        .expect("first child fits");
    ledger
        .reserve(&parent, &second_child, BudgetAmount::new(5, 5, 500))
        .expect("second child fits");
    assert_eq!(
        ledger.account(&parent).expect("account").reserved,
        BudgetAmount::new(10, 10, 1_000),
        "both children are held before either is released"
    );

    ledger.release(&first).expect("releasing the first child");
    assert_eq!(
        ledger.account(&parent).expect("account").reserved,
        BudgetAmount::new(5, 5, 500),
        "only the first child's hold is returned"
    );

    // A cleanup path that runs twice must not touch the sibling's hold.
    ledger.release(&first).expect("a second release is a no-op");
    let account = ledger.account(&parent).expect("account");
    assert_eq!(
        account.reserved,
        BudgetAmount::new(5, 5, 500),
        "the second release must not subtract the sibling's hold"
    );
    assert_eq!(
        account.available(),
        BudgetAmount::new(15, 15, 1_500),
        "the sibling's budget is still unavailable to spend"
    );
    assert_eq!(
        ledger.reservation(&first).expect("record").state,
        ReservationState::Released,
        "a repeated release leaves the record released, not re-released"
    );
}

/// The other half of the same finding: an amount that is already real charged
/// usage is not a hold, so releasing it must not put it back in the pool.
/// Reporting `UnknownReservation` here would be a lie — the ledger is holding
/// the record; it is the record that no longer owns the amount.
#[test]
fn releasing_a_settled_reservation_is_refused_not_honoured() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(20, 20, 2_000));
    let reservation = ledger
        .reserve(&parent, &child, BudgetAmount::new(5, 5, 500))
        .expect("reservation fits");
    ledger
        .settle(&reservation, BudgetAmount::new(2, 2, 200), false)
        .expect("settling actual usage");

    let before = ledger.account(&parent).expect("account").clone();
    let error = ledger
        .release(&reservation)
        .expect_err("a settled record holds no budget to release");
    match &error {
        BudgetError::NotHeld {
            reservation: id,
            task,
            state,
        } => {
            assert_eq!(*id, reservation);
            assert_eq!(*task, parent);
            assert_eq!(*state, ReservationState::Settled);
        }
        other => panic!("unexpected error {other:?}"),
    }
    assert!(
        error.to_string().contains("SETTLED"),
        "the operator must be told why: {error}"
    );

    let after = ledger.account(&parent).expect("account");
    assert_eq!(after.reserved, before.reserved);
    assert_eq!(after.settled, before.settled);
    assert_eq!(
        after.available(),
        before.available(),
        "a refused release leaves every figure untouched"
    );
}

/// The `by_pair` overwrite. The pair index used to be repointed with no word to
/// the record it dropped, so the ledger held two records for one
/// `(parent, child)` pair and nothing said which was live. Both directions of
/// the link must be answerable: the pair names its current record, and the
/// displaced record names its successor.
#[test]
fn a_re_reserved_pair_keeps_both_records_and_says_which_is_live() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(20, 20, 2_000));

    let first = ledger
        .reserve(&parent, &child, BudgetAmount::new(5, 5, 500))
        .expect("first dispatch");
    ledger
        .settle(&first, BudgetAmount::new(2, 2, 200), false)
        .expect("the first dispatch completes");
    assert_eq!(
        ledger
            .current_reservation(&parent, &child)
            .expect("the pair holds a record")
            .reservation_id,
        first
    );

    // A second dispatch of the same child. The settled record is history, not a
    // hold, so this is a new reservation rather than a retry.
    let second = ledger
        .reserve(&parent, &child, BudgetAmount::new(3, 3, 300))
        .expect("second dispatch fits");
    assert_ne!(
        first, second,
        "a terminal record does not absorb a re-reserve"
    );
    assert_eq!(
        ledger
            .current_reservation(&parent, &child)
            .expect("the pair still holds a record")
            .reservation_id,
        second,
        "the pair index names the live record"
    );
    assert_eq!(
        ledger
            .reservation(&first)
            .expect("history is kept")
            .superseded_by,
        Some(second.clone()),
        "the displaced record names its successor instead of vanishing"
    );
    assert_eq!(
        ledger
            .reservation(&second)
            .expect("live record")
            .superseded_by,
        None,
        "the live record is nobody's successor"
    );

    // The displaced record must not be able to move the parent's totals: the
    // amount it once held is already charged, and the live hold is the new one's
    // alone.
    let account_before = ledger.account(&parent).expect("account").clone();
    assert!(matches!(
        ledger.retry(&first),
        Err(BudgetError::NotHeld { .. })
    ));
    assert!(matches!(
        ledger.release(&first),
        Err(BudgetError::NotHeld { .. })
    ));
    assert_eq!(
        ledger.account(&parent).expect("account"),
        &account_before,
        "a superseded record cannot re-arm or release against the pair"
    );

    // And the pair's own accounting still holds exactly one reservation.
    assert_eq!(
        ledger.account(&parent).expect("account").reserved,
        BudgetAmount::new(3, 3, 300),
        "only the live reservation is held"
    );
}

/// The invariant the whole idempotency rule exists to protect, stated against
/// the new code path: however many times a child is dispatched and settled, the
/// parent's totals are the sum of what was actually charged and nothing else.
#[test]
fn repeated_dispatch_and_settle_charges_only_real_usage() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(100, 100, 10_000));

    for _ in 0..5 {
        let reservation = ledger
            .reserve(&parent, &child, BudgetAmount::new(4, 4, 400))
            .expect("each dispatch fits");
        ledger
            .settle(&reservation, BudgetAmount::new(1, 1, 100), false)
            .expect("each dispatch settles");
    }

    let account = ledger.account(&parent).expect("account");
    assert_eq!(
        account.settled,
        BudgetAmount::new(5, 5, 500),
        "five dispatches that each cost one call"
    );
    assert_eq!(
        account.reserved,
        BudgetAmount::ZERO,
        "nothing is left held once every dispatch settled"
    );
    assert_eq!(account.available(), BudgetAmount::new(95, 95, 9_500));
}

/// G3.3: the ledger tracks the wall clock a turn burns on model requests that
/// returned nothing, and vetoes the next request once that exceeds the turn's
/// allowance. The measured case this exists for: 2 446 s of a 6 989 s
/// `a-mimo-10` turn inside requests that returned no answer, with no counter in
/// the turn able to see it.
#[test]
fn dead_request_time_over_the_allowance_vetoes_and_names_the_numbers() {
    let mut ledger = BudgetLedger::new();
    // A 780 s turn gets 30 % of its wall clock as the dead-time allowance, which
    // is the G1+G3 acceptance gate rather than a number picked here.
    let parent = task("tsk_turn");
    ledger.register(parent.clone(), BudgetAmount::new(48, 80, 780_000));
    assert_eq!(
        ledger
            .dead_time(&parent)
            .expect("registered account")
            .allowance_ms,
        234_000,
        "the allowance is the gate's share of the turn's own wall clock"
    );

    // The measured shape, replayed: `a-mimo-10` failures ran 78.9 s (median) and
    // up to 362.4 s. Two of them fit inside 234 s, the third does not — and it
    // is the third one the old turn had no way to stop.
    assert_eq!(
        ledger
            .charge_dead_time(&parent, 78_900)
            .expect("a registered turn"),
        DeadTimeVerdict::Proceed
    );
    assert_eq!(
        ledger
            .charge_dead_time(&parent, 90_000)
            .expect("a registered turn"),
        DeadTimeVerdict::Proceed,
        "168 900 ms of dead time is still inside the 234 000 ms allowance"
    );
    assert_eq!(
        ledger.dead_time(&parent).expect("account").burned_ms,
        168_900
    );
    assert!(
        ledger
            .charge_dead_time(&parent, 200_000)
            .expect("a registered turn")
            .is_vetoed(),
        "368 900 ms of dead time crosses the 234 000 ms allowance"
    );

    let veto = ledger
        .dead_time(&parent)
        .expect("registered account")
        .verdict()
        .veto()
        .expect("the allowance is spent");
    assert_eq!(veto.allowance_ms, 234_000);
    assert_eq!(veto.burned_ms, 368_900);
    let reason = veto.to_string();
    assert!(
        reason.contains("368900") && reason.contains("234000"),
        "an operator must be able to see the two numbers: {reason}"
    );
}

/// G3.3, fail-closed: an unregistered turn is an error rather than an unlimited
/// allowance, the charge cannot be walked back, and the bound is not silently
/// relaxed to "one more request".
#[test]
fn dead_time_is_fail_closed_and_never_refunded() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_turn");
    assert!(
        matches!(
            ledger.charge_dead_time(&parent, 1_000),
            Err(BudgetError::UnknownTask(_))
        ),
        "a turn with no account has no allowance, and that is an error"
    );
    assert!(matches!(
        ledger.set_dead_time_allowance(&parent, 1_000),
        Err(BudgetError::UnknownTask(_))
    ));

    // A turn that may not burn any dead time at all vetoes the first one.
    ledger.register(parent.clone(), BudgetAmount::new(4, 8, 1_000));
    ledger
        .set_dead_time_allowance(&parent, 0)
        .expect("a registered turn can be pinned");
    assert!(
        ledger
            .charge_dead_time(&parent, 1)
            .expect("a registered turn")
            .is_vetoed(),
        "an exhausted allowance refuses the next request, it does not grant one"
    );

    // Monotone: a caller that ignores the verdict still cannot under-count.
    // 4 000 plus the 1 ms the vetoed charge above already left behind.
    ledger.set_dead_time_allowance(&parent, 10_000).unwrap();
    ledger.charge_dead_time(&parent, 4_000).unwrap();
    ledger.charge_dead_time(&parent, 0).unwrap();
    assert_eq!(
        ledger
            .dead_time(&parent)
            .expect("registered account")
            .burned_ms,
        4_001,
        "a request that cost nothing must not reset what the last one cost"
    );
    assert!(ledger.charge_dead_time(&parent, 6_000).unwrap().is_vetoed());
    assert_eq!(
        ledger
            .dead_time(&parent)
            .expect("registered account")
            .burned_ms,
        10_001,
        "a vetoed charge is still charged"
    );
}
