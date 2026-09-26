//! P02 item 5 / A06 / A07 — durable budget ledger.
//!
//! These tests exercise the production `SqliteBudgetJournal` and
//! `BudgetLedger` directly: reservations survive a "crashed" process, settled
//! amounts are recovered exactly once, unknown outcomes keep their conservative
//! upper bound, two ledgers sharing one journal cannot overspend the cap, a
//! failed settlement write still resolves its hold, a peer that is still
//! admitting keeps its in-flight rows, and an unpriced bound stops counting once
//! it has outlived the reclaim bound.

#![allow(clippy::result_large_err)]

use std::sync::Arc;

use wind_model::domain::Usage;
use wind_router::budget_journal::SqliteBudgetJournal;
use wind_router::{
    BudgetError, BudgetHold, BudgetJournal, BudgetJournalError, BudgetJournalState, BudgetLedger,
    BudgetPolicy, BudgetReservationEntry, BudgetSnapshot,
};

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

/// Write a `Held` row as *another* process would have left it: an ownership
/// generation that is not this process's, with `heartbeat_at_utc` naming the last
/// time that generation was seen admitting (H8). `None` models a generation that
/// never stamped one.
///
/// `load()` skips holds owned by its own generation, so a crashed peer cannot be
/// simulated by reopening the journal in this process — the generation would
/// match and the row would look like our own live work. A real generation is
/// `boot_ms ^ (pid << 32)`, so a small one belongs to no running process.
fn insert_peer_hold(
    path: &std::path::Path,
    reservation_id: &str,
    upper_bound_usd: f64,
    generation: i64,
    heartbeat_at_utc: Option<&str>,
) {
    // Opens (and creates) the schema before the raw insert.
    drop(SqliteBudgetJournal::open(path).expect("open journal"));
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute(
        "INSERT INTO router_budget_reservations (reservation_id, request_id, reserved_usd, \
         retry_usd, upper_bound_usd, settled_usd, state, generation, created_at_utc, \
         updated_at_utc) VALUES (?1, ?1, ?2, 0.0, ?2, NULL, 'Held', ?3, \
         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        rusqlite::params![reservation_id, upper_bound_usd, generation],
    )
    .unwrap();
    if let Some(heartbeat_at_utc) = heartbeat_at_utc {
        conn.execute(
            "INSERT INTO router_budget_generations (generation, heartbeat_at_utc) \
             VALUES (?1, ?2)",
            rusqlite::params![generation, heartbeat_at_utc],
        )
        .unwrap();
    }
}

/// Backdate a reservation's `updated_at_utc`, which is the clock the H5 reclaim
/// reads. Written by hand because the production clock is not injectable.
fn backdate_reservation(path: &std::path::Path, reservation_id: &str, updated_at_utc: &str) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE router_budget_reservations SET updated_at_utc = ?2 WHERE reservation_id = ?1",
            rusqlite::params![reservation_id, updated_at_utc],
        )
        .unwrap();
}

#[test]
fn reservation_held_across_a_crash_becomes_an_unknown_upper_bound() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.db");

    // 3.0 reserved + 1.0 retry cushion, never settled: the process died holding it.
    insert_peer_hold(&path, "req-crash", 4.0, 1, None);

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
        // `BudgetHold` is the production wrapper: an empty usage means the
        // provider returned no cost.
        let mut hold = BudgetHold::held(ledger.reserve("req-unpriced", 2.0, 2.0).unwrap());
        hold.settle(&Usage::default());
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

#[test]
fn our_own_live_holds_are_not_freed_by_loading_the_journal_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared-budget.db");
    let policy = BudgetPolicy {
        cap_usd: 10.0,
        max_inflight: 4,
    };

    // One journal, one in-flight reservation, still running.
    let peer = SqliteBudgetJournal::open(&path).unwrap();
    peer.reserve(
        &wind_router::BudgetReservationEntry {
            reservation_id: "peer-1",
            request_id: "peer-1",
            reserved_usd: 3.0,
            retry_usd: 1.0,
        },
        policy,
    )
    .unwrap();
    assert_eq!(peer.snapshot(policy).unwrap().inflight, 1);

    // A second handle over the same file carries the same ownership generation,
    // so recovery must leave this live hold in the ceiling. Before the owner
    // check every `Held` row was rewritten to `Unknown` and the in-flight
    // reservation silently stopped counting.
    let reloaded = SqliteBudgetJournal::open(&path).unwrap();
    let state = reloaded.load().unwrap();
    assert!(
        state.unresolved.is_empty(),
        "our own in-flight hold is not an unknown outcome: {state:?}"
    );
    assert_eq!(
        peer.snapshot(policy).unwrap().inflight,
        1,
        "reloading the journal must not reclassify our own live Held reservation"
    );
    assert!(peer
        .settle("peer-1", 3.0, wind_model::domain::Timestamp::now_utc())
        .is_ok());
    assert_eq!(peer.snapshot(policy).unwrap().inflight, 0);
}

#[test]
fn a_hold_from_another_process_is_reclaimed_when_the_journal_is_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared-budget.db");
    let policy = BudgetPolicy {
        cap_usd: 10.0,
        max_inflight: 4,
    };

    insert_peer_hold(&path, "orphan-1", 2.0, 1, None);

    // Without this half the owner check above would simply leak budget forever,
    // which is worse than the bug it fixes.
    let restarted = SqliteBudgetJournal::open(&path).unwrap();
    let state = restarted.load().unwrap();
    assert_eq!(
        state.unresolved,
        vec![("orphan-1".to_string(), 2.0)],
        "another process's hold must keep counting as a conservative upper bound"
    );
    assert_eq!(
        restarted
            .snapshot(policy)
            .unwrap()
            .unresolved_upper_bound_usd,
        2.0
    );
}

/// H8: ownership alone cannot tell a running peer from a dead one, so a
/// generation that is still stamping heartbeats keeps its `Held` rows through
/// another process's `load()`, and only a generation that has gone quiet loses
/// them.
#[test]
fn a_live_generation_keeps_its_holds_and_a_silent_one_is_reclaimed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared-budget.db");
    let policy = BudgetPolicy {
        cap_usd: 10.0,
        max_inflight: 4,
    };
    let now = wind_model::domain::Timestamp::now_utc().to_rfc3339_utc();

    // A peer that admitted a request moments ago.
    insert_peer_hold(&path, "live-1", 2.0, 7, Some(&now));
    // A peer whose last admission is older than the reclaim grace.
    insert_peer_hold(&path, "silent-1", 3.0, 8, Some("2000-01-01T00:00:00Z"));

    let booted = SqliteBudgetJournal::open(&path).unwrap();
    let state = booted.load().unwrap();
    assert_eq!(
        state.unresolved,
        vec![("silent-1".to_string(), 3.0)],
        "only the generation without a fresh heartbeat is reclaimed"
    );

    // The live peer's hold is untouched: still in flight, still counted, and its
    // upper bound still committed.
    let snapshot = booted.snapshot(policy).unwrap();
    assert_eq!(snapshot.inflight, 1, "a live peer's hold stays in flight");
    assert_eq!(snapshot.reserved_inflight_usd, 2.0);
    assert_eq!(snapshot.committed_upper_bound_usd(), 5.0);
}

/// H5: an unpriced outcome keeps its conservative upper bound, and only stops
/// counting once it has outlived the reclaim bound.
#[test]
fn an_unpriced_hold_stops_counting_only_after_the_reclaim_bound() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.db");
    let ledger = ledger(&path, 10.0, 4);

    for id in ["req-aged", "req-fresh"] {
        // An empty usage is the production shape of "the provider reported no
        // cost": the hold becomes Unknown at its upper bound.
        let mut hold = BudgetHold::held(ledger.reserve(id, 2.0, 0.0).unwrap());
        hold.settle(&Usage::default());
    }
    assert_eq!(ledger.snapshot().unresolved_upper_bound_usd, 4.0);

    // One outcome is old enough to release, the other is not.
    backdate_reservation(&path, "req-aged", "2000-01-01T00:00:00Z");

    // Admission is where the reclaim runs: it is in the same write transaction
    // that recomputes the committed total, so the cap is never decided against a
    // bound that is already releasable.
    let next = ledger.reserve("req-next", 1.0, 0.0).unwrap();
    let snapshot = ledger.snapshot();
    assert_eq!(
        snapshot.unresolved_upper_bound_usd, 2.0,
        "the aged bound is released, the fresh one is not"
    );
    assert_eq!(snapshot.reserved_inflight_usd, 1.0);
    next.settle(1.0);
    assert_eq!(ledger.snapshot().committed_upper_bound_usd(), 3.0);

    let state = SqliteBudgetJournal::open(&path).unwrap().load().unwrap();
    assert_eq!(
        state.unresolved,
        vec![("req-fresh".to_string(), 2.0)],
        "the hold that has not aged out still counts"
    );
}

/// A journal whose `settle` write fails: the transient-SQLite-error case behind
/// H4. Everything else is delegated to a real in-memory journal, so the durable
/// state under test is the production one.
struct SettleFailsJournal {
    inner: SqliteBudgetJournal,
}

impl BudgetJournal for SettleFailsJournal {
    fn reserve(
        &self,
        entry: &BudgetReservationEntry<'_>,
        policy: BudgetPolicy,
    ) -> Result<(), BudgetError> {
        self.inner.reserve(entry, policy)
    }

    fn settle(
        &self,
        _reservation_id: &str,
        _actual_usd: f64,
        _now: wind_model::domain::Timestamp,
    ) -> Result<(), BudgetJournalError> {
        Err(BudgetJournalError::Backend(
            "injected settle failure".to_string(),
        ))
    }

    fn mark_unknown(
        &self,
        reservation_id: &str,
        upper_bound_usd: f64,
        now: wind_model::domain::Timestamp,
    ) -> Result<(), BudgetJournalError> {
        self.inner
            .mark_unknown(reservation_id, upper_bound_usd, now)
    }

    fn snapshot(&self, policy: BudgetPolicy) -> Result<BudgetSnapshot, BudgetJournalError> {
        self.inner.snapshot(policy)
    }

    fn load(&self) -> Result<BudgetJournalState, BudgetJournalError> {
        self.inner.load()
    }
}

/// H4: a failed settlement write must not pin an in-flight slot forever. The
/// durable row stays `Held` (nothing was committed) and the local hold has to end
/// up somewhere a later `Drop` or boot can still resolve — not stranded in `holds`
/// behind a `settled` flag that also tells `Drop` there is nothing to do.
#[test]
fn a_failed_settle_write_releases_the_slot_without_freeing_the_bound() {
    let policy = BudgetPolicy {
        cap_usd: 10.0,
        max_inflight: 2,
    };
    let journal = Arc::new(SettleFailsJournal {
        inner: SqliteBudgetJournal::open_in_memory().expect("open journal"),
    });
    let ledger = BudgetLedger::with_journal(policy, journal).expect("ledger over journal");

    let reservation = ledger.reserve("req-fail", 2.0, 1.0).unwrap();
    assert_eq!(ledger.snapshot().inflight, 1);

    reservation.settle(0.5);

    let snapshot = ledger.snapshot();
    assert_eq!(
        snapshot.inflight, 0,
        "the in-flight slot must come back: {snapshot:?}"
    );
    assert_eq!(snapshot.settled_usd, 0.0, "the cost is never invented");
    assert_eq!(
        snapshot.unresolved_upper_bound_usd, 3.0,
        "the bound still counts, so a failed write frees no budget"
    );
    assert_eq!(snapshot.committed_upper_bound_usd(), 3.0);

    // The next reservation is admitted exactly as if the hold had been dropped
    // without a price, which is the state a failed settlement leaves behind.
    let next = ledger.reserve("req-next", 6.0, 0.0).unwrap();
    assert_eq!(ledger.snapshot().committed_upper_bound_usd(), 9.0);
    next.settle(6.0);
    assert_eq!(ledger.snapshot().committed_upper_bound_usd(), 9.0);
}
