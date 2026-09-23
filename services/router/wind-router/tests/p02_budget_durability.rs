//! P02 item 5 / A06 / A07 — durable budget ledger.
//!
//! These tests exercise the production `SqliteBudgetJournal` and
//! `BudgetLedger` directly: reservations survive a "crashed" process, settled
//! amounts are recovered exactly once, unknown outcomes keep their conservative
//! upper bound, and two ledgers sharing one journal cannot overspend the cap.

#![allow(clippy::result_large_err)]

use std::sync::Arc;

use wind_router::budget_journal::SqliteBudgetJournal;
use wind_router::{BudgetHold, BudgetJournal, BudgetLedger, BudgetPolicy};

fn ledger(path: &std::path::Path, cap: f64, inflight: usize) -> BudgetLedger {
    let journal = SqliteBudgetJournal::open(path).expect("open journal");
    BudgetLedger::with_journal(
        BudgetPolicy {
            cap_usd: cap,
            max_inflight: inflight,
        },
        Arc::new(journal),
    )
    .expect("ledger over journal")
}

/// Simulate a process that dies while holding a reservation: no settle, no
/// `Drop` (a real abort does not run destructors).
fn crash(reservation: wind_router::Reservation) {
    std::mem::forget(reservation);
}

#[test]
fn reservation_held_across_a_crash_becomes_an_unknown_upper_bound() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.db");

    {
        let ledger = ledger(&path, 10.0, 4);
        let reservation = ledger.reserve("req-crash", 3.0, 1.0).unwrap();
        crash(reservation);
    }

    // Restart: the dead process's Held reservation must not silently free budget.
    let restarted = ledger(&path, 10.0, 4);
    let snapshot = restarted.snapshot();
    assert_eq!(snapshot.settled_usd, 0.0, "nothing was priced");
    assert_eq!(
        snapshot.unresolved_upper_bound_usd, 4.0,
        "the reserved upper bound keeps counting after restart"
    );
    assert_eq!(snapshot.committed_upper_bound_usd(), 4.0);
    assert!(snapshot.within_cap());

    // A later request cannot spend what the unknown hold may already have spent.
    let error = restarted
        .reserve("req-next", 7.0, 0.0)
        .expect_err("4 unknown + 7 > 10");
    assert!(matches!(
        error,
        wind_router::BudgetError::CapExceeded { .. }
    ));

    // Re-reserving the same logical request replaces the unresolved bound.
    let again = restarted
        .reserve("req-crash", 3.0, 1.0)
        .expect("same request may be re-admitted");
    assert_eq!(restarted.snapshot().committed_upper_bound_usd(), 4.0);
    again.settle(0.5);
    let snapshot = restarted.snapshot();
    assert_eq!(snapshot.settled_usd, 0.5);
    assert_eq!(snapshot.unresolved_upper_bound_usd, 0.0);
}

#[test]
fn settled_cost_is_recovered_and_never_charged_twice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.db");

    {
        let ledger = ledger(&path, 10.0, 4);
        let reservation = ledger.reserve("req-settled", 4.0, 0.0).unwrap();
        reservation.settle(1.25);
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.settled_usd, 1.25);
        assert_eq!(snapshot.committed_upper_bound_usd(), 1.25);
    }

    let restarted = ledger(&path, 10.0, 4);
    let snapshot = restarted.snapshot();
    assert_eq!(
        snapshot.settled_usd, 1.25,
        "durable settlement is recovered"
    );

    // Idempotent settlement: a second settlement of the same reservation is a
    // no-op, never a second charge.
    let journal = SqliteBudgetJournal::open(&path).unwrap();
    journal
        .settle(
            "req-settled",
            1.25,
            wind_model::domain::Timestamp::now_utc(),
        )
        .unwrap();
    let snapshot = ledger(&path, 10.0, 4).snapshot();
    assert_eq!(snapshot.settled_usd, 1.25);
}

#[test]
fn an_unpriced_outcome_stays_unknown_instead_of_settling_at_the_bound() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.db");
    let ledger = ledger(&path, 10.0, 4);

    {
        // `BudgetHold` is the production wrapper: `settle(None)` means the
        // provider returned no cost.
        let mut hold = BudgetHold::held(ledger.reserve("req-unpriced", 2.0, 2.0).unwrap());
        hold.settle(None);
    }

    let snapshot = ledger.snapshot();
    assert_eq!(snapshot.settled_usd, 0.0, "no invented price");
    assert_eq!(snapshot.unresolved_upper_bound_usd, 4.0);
    assert_eq!(snapshot.committed_upper_bound_usd(), 4.0);

    let journal = SqliteBudgetJournal::open(&path).unwrap();
    let state = journal.load().unwrap();
    assert_eq!(state.settled_usd, 0.0);
    assert_eq!(state.unresolved, vec![("req-unpriced".to_string(), 4.0)]);
}

#[test]
fn two_ledgers_sharing_one_journal_enforce_the_shared_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared-budget.db");

    // Stable channel.
    let stable = ledger(&path, 10.0, 8);
    // Beta channel: an independent process over the same shared authority.
    let beta = ledger(&path, 10.0, 8);

    let stable_hold = stable.reserve("stable-1", 8.0, 0.0).unwrap();
    let beta_error = beta
        .reserve("beta-1", 3.0, 0.0)
        .expect_err("beta cannot spend past the shared cap");
    assert!(matches!(
        beta_error,
        wind_router::BudgetError::CapExceeded { .. }
    ));
    let beta_hold = beta.reserve("beta-2", 2.0, 0.0).unwrap();

    for snapshot in [stable.snapshot(), beta.snapshot()] {
        assert!(
            snapshot.committed_upper_bound_usd() <= 10.0 + 1e-9,
            "shared cap must hold from every process: {snapshot:?}"
        );
        assert_eq!(snapshot.inflight, 2);
    }

    stable_hold.settle(8.0);
    beta_hold.settle(1.0);
    assert_eq!(stable.snapshot().settled_usd, 9.0);
    assert_eq!(beta.snapshot().settled_usd, 9.0);
    assert!(beta.reserve("beta-3", 1.5, 0.0).is_err());
}

#[test]
fn the_journal_never_reports_a_settled_reservation_as_held() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.db");
    let journal = Arc::new(SqliteBudgetJournal::open(&path).unwrap());
    let policy = BudgetPolicy {
        cap_usd: 10.0,
        max_inflight: 2,
    };

    journal
        .reserve(
            &wind_router::BudgetReservationEntry {
                reservation_id: "req-1",
                request_id: "req-1",
                reserved_usd: 1.0,
                retry_usd: 0.0,
                generation: 7,
            },
            policy,
        )
        .unwrap();
    journal
        .settle("req-1", 0.4, wind_model::domain::Timestamp::now_utc())
        .unwrap();

    let state = journal.load().unwrap();
    assert_eq!(state.settled_usd, 0.4);
    assert!(state.unresolved.is_empty(), "{state:?}");

    let snapshot = journal.snapshot(policy).unwrap();
    assert_eq!(snapshot.settled_usd, 0.4);
    assert_eq!(snapshot.inflight, 0);

    // A fresh handle on the same file sees the same durable state.
    let state = SqliteBudgetJournal::open(&path).unwrap().load().unwrap();
    assert_eq!(state.settled_usd, 0.4);
}
