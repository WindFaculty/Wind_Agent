//! FX02-W6: hierarchical budget ledger ($20 ceiling).
//!
//! A parent reserves budget before dispatching a child and settles the actual
//! usage when the child completes. Retries reuse the reservation, the hard
//! ceiling rejects over-reservation, streaming progress never double-counts
//! against the final response, and unconfirmed usage stays held (fail closed).

use wind_agent::{BudgetAmount, BudgetError, BudgetLedger, ReservationState};
use wind_kernel::TaskId;

fn task(id: &str) -> TaskId {
    TaskId::new(id).expect("canonical task id")
}

#[test]
fn test_parent_reserves_before_dispatch_and_settles_actual() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(20, 40, 2_000));

    // The parent reserves before the child is dispatched.
    let reservation = ledger
        .reserve(&parent, &child, BudgetAmount::new(6, 10, 600))
        .expect("reservation fits the parent ceiling");

    let held = ledger.account(&parent).expect("registered account");
    assert_eq!(held.reserved, BudgetAmount::new(6, 10, 600));
    assert_eq!(held.available(), BudgetAmount::new(14, 30, 1_400));

    // The child completes and the reservation is settled against actual usage.
    ledger
        .settle(&reservation, BudgetAmount::new(2, 3, 250), false)
        .expect("settling actual usage");

    let settled = ledger.account(&parent).expect("registered account");
    assert_eq!(settled.settled, BudgetAmount::new(2, 3, 250));
    assert_eq!(settled.reserved, BudgetAmount::ZERO);
    // The unused headroom (6-2 calls, 10-3 calls, 600-250 ms) is restored.
    assert_eq!(settled.available(), BudgetAmount::new(18, 37, 1_750));
}

#[test]
fn test_idempotent_child_retry_never_doubles_reservation() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(20, 20, 2_000));

    let first = ledger
        .reserve(&parent, &child, BudgetAmount::new(5, 5, 500))
        .expect("first reservation");
    let again = ledger
        .reserve(&parent, &child, BudgetAmount::new(5, 5, 500))
        .expect("retry of an active pair");

    assert_eq!(
        first, again,
        "an active pair reuses the existing reservation"
    );
    assert_eq!(
        ledger
            .account(&parent)
            .expect("registered account")
            .reserved,
        BudgetAmount::new(5, 5, 500),
        "the retry must not reserve a second time"
    );

    // Re-arming the reservation for a new attempt keeps a single deduction.
    let retried = ledger.retry(&first).expect("retry re-arms the reservation");
    assert_eq!(retried.attempt, 2);
    assert_eq!(
        ledger
            .account(&parent)
            .expect("registered account")
            .reserved,
        BudgetAmount::new(5, 5, 500),
        "retry neither doubles the reserve nor resets accumulated cost"
    );
}

#[test]
fn test_budget_ceiling_exhaustion_blocks_further_reservation() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let first = task("tsk_child_first");
    let second = task("tsk_child_second");
    let third = task("tsk_child_third");
    // Hard ceiling of 20 model calls for the parent account.
    ledger.register(parent.clone(), BudgetAmount::new(20, 100, 100_000));

    // 12 + 8 model calls saturate the ceiling across two active children.
    ledger
        .reserve(&parent, &first, BudgetAmount::new(12, 0, 0))
        .expect("12/20 fits");
    ledger
        .reserve(&parent, &second, BudgetAmount::new(8, 0, 0))
        .expect("8/20 fits");
    assert_eq!(
        ledger
            .account(&parent)
            .expect("registered account")
            .available()
            .model_calls,
        0
    );

    // A saturated ceiling rejects any further reservation.
    let error = ledger
        .reserve(&parent, &third, BudgetAmount::new(1, 0, 0))
        .expect_err("the ceiling is saturated");
    assert!(matches!(error, BudgetError::Exhausted { .. }));
    assert_eq!(
        ledger
            .account(&parent)
            .expect("registered account")
            .reserved
            .model_calls,
        20,
        "a rejected reservation leaves the held amount untouched"
    );
}

#[test]
fn test_settlement_does_not_double_count_streaming_and_final() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(20, 20, 2_000));
    let reservation = ledger
        .reserve(&parent, &child, BudgetAmount::new(10, 10, 1_000))
        .expect("reservation fits");

    // Streaming progress reports partial usage first.
    ledger
        .settle(&reservation, BudgetAmount::new(2, 2, 200), false)
        .expect("partial usage");
    assert_eq!(
        ledger.account(&parent).expect("registered account").settled,
        BudgetAmount::new(2, 2, 200)
    );

    // The final response reports the full usage and must replace, not add to,
    // the streaming estimate.
    ledger
        .settle(&reservation, BudgetAmount::new(7, 8, 700), false)
        .expect("final usage");
    let account = ledger.account(&parent).expect("registered account");
    assert_eq!(
        account.settled,
        BudgetAmount::new(7, 8, 700),
        "the final settlement replaces the streaming estimate"
    );
    assert_ne!(
        account.settled,
        BudgetAmount::new(9, 10, 900),
        "streaming and final usage must never accumulate"
    );
    assert_eq!(account.reserved, BudgetAmount::ZERO);
    assert_eq!(account.available(), BudgetAmount::new(13, 12, 1_300));
}

#[test]
fn test_unknown_usage_holds_reserve_fail_closed() {
    let mut ledger = BudgetLedger::new();
    let parent = task("tsk_parent");
    let child = task("tsk_child");
    ledger.register(parent.clone(), BudgetAmount::new(20, 20, 2_000));
    let reservation = ledger
        .reserve(&parent, &child, BudgetAmount::new(6, 6, 600))
        .expect("reservation fits");

    // Unconfirmed usage locks the reservation instead of releasing it.
    ledger
        .mark_usage_unknown(&reservation)
        .expect("marking usage unknown");

    let account = ledger.account(&parent).expect("registered account");
    assert!(
        account.usage_unknown,
        "the account records unconfirmed usage"
    );
    assert_eq!(
        account.reserved,
        BudgetAmount::new(6, 6, 600),
        "the reserved amount stays held"
    );
    assert_eq!(account.settled, BudgetAmount::ZERO);
    assert_eq!(
        account.available(),
        BudgetAmount::new(14, 14, 1_400),
        "held budget is not prematurely released"
    );
    assert_eq!(
        ledger.reservation(&reservation).expect("reservation").state,
        ReservationState::UsageUnknown
    );

    // The held amount is unavailable to other children until it is resolved.
    let other = task("tsk_other");
    let error = ledger
        .reserve(&parent, &other, BudgetAmount::new(15, 0, 0))
        .expect_err("the hold keeps the budget unavailable");
    assert!(matches!(error, BudgetError::Exhausted { .. }));
}
