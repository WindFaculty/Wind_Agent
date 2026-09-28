//! Recovery behaviour tests.
//!
//! Startup recovery used to read and hash-check every session's snapshot file
//! TWICE — once through `load_latest` for the counters, then again inside
//! `projection` — and it threw the projection away, keeping only the replay
//! count. These tests pin both facts.

use super::{SessionRecovery, SessionRecoveryReport};
use crate::domain::state::SessionCommand;
use crate::domain::SessionState;
use crate::testing::Harness;

fn recover(harness: &Harness) -> SessionRecoveryReport {
    let snapshots = harness.snapshots();
    SessionRecovery::recover(
        &harness.storage,
        &harness.service,
        &snapshots,
        &harness.correlation,
    )
    .expect("recovery completes")
}

/// The snapshot lookup must happen once per session, not twice.
///
/// Before the fix this fails with `2 != 1`: the coordinator called
/// `load_latest` for the valid/rejected/missing counters and then `projection`,
/// which loads and validates the same snapshot again internally.
#[test]
fn recovery_reads_each_snapshot_once() {
    let harness = Harness::new();
    harness.create_session();
    harness.create_session();
    harness.create_session();

    let report = recover(&harness);

    assert_eq!(report.sessions_scanned, 3);
    assert_eq!(report.projections_rebuilt, 3);
    assert_eq!(
        harness.store.calls("latest_snapshot"),
        3,
        "expected one snapshot lookup per session, got {}",
        harness.store.calls("latest_snapshot")
    );
    // Nothing has ever been snapshotted, so every session classifies as missing
    // exactly once — no double counting from the removed second lookup.
    assert_eq!(report.snapshots_missing, 3);
    assert_eq!(report.snapshots_valid, 0);
    assert_eq!(report.snapshots_rejected, 0);
}

/// A consistent store produces no drift. Baseline for the mismatch counter.
#[test]
fn a_consistent_store_reports_no_projection_mismatch() {
    let harness = Harness::new();
    let session = harness.create_session();
    harness
        .apply(&session, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");

    let report = recover(&harness);
    assert_eq!(report.sessions_scanned, 1);
    assert_eq!(
        report.projection_state_mismatches, 0,
        "a row written together with its event must not look like drift"
    );
}

/// Drift between the row and the event log was invisible: the replayed
/// projection was built and then discarded. Now it is counted.
///
/// `force_state` rewrites the row without appending an event, which is exactly
/// the corruption shape the counter is meant to surface.
#[test]
fn a_row_that_disagrees_with_its_event_log_is_reported() {
    let harness = Harness::new();
    let session = harness.create_session();
    // Row now claims ACTIVE; the log still holds only `session.created`, which
    // the projection maps to CREATED.
    harness.store.force_state(&session, SessionState::Active);

    let report = recover(&harness);
    assert_eq!(report.sessions_scanned, 1);
    assert_eq!(
        report.projection_state_mismatches, 1,
        "a projected CREATED against an ACTIVE row is drift and must be counted"
    );
}

/// Recovery still classifies, it does not repair: the drifted row is left as it
/// is, and a drifted session with no in-flight turn produces no hold.
#[test]
fn recovery_does_not_repair_a_drifted_row() {
    let harness = Harness::new();
    let session = harness.create_session();
    harness.store.force_state(&session, SessionState::Active);

    let report = recover(&harness);

    let row = harness.store.session(&session).expect("row");
    assert_eq!(
        row.state,
        SessionState::Active,
        "recovery must not rewrite authority from a derived projection"
    );
    assert_eq!(report.sessions_with_hold, 0);
    assert_eq!(report.recovery_events, 0);
}

/// A non-terminal in-flight turn is held, and only that path writes.
#[test]
fn a_nonterminal_turn_is_marked_recovery_hold_once() {
    let harness = Harness::new();
    let session = harness.create_session();
    harness
        .apply(&session, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");
    harness.seed_nonterminal_turn(&session);

    let first = recover(&harness);
    assert_eq!(first.sessions_with_hold, 1);
    assert_eq!(first.recovery_events, 1);

    let second = recover(&harness);
    assert_eq!(
        second.sessions_with_hold, 0,
        "a turn already in RECOVERY_HOLD must not be held again"
    );
    assert_eq!(second.recovery_events, 0);
}

/// Terminal sessions are out of scope: recovery only scans non-terminal state.
#[test]
fn terminal_sessions_are_not_scanned() {
    let harness = Harness::new();
    let live = harness.create_session();
    harness.create_session();
    harness
        .apply(&live, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");
    harness
        .apply(&live, SessionCommand::Complete)
        .expect("ACTIVE -> COMPLETED");

    let report = recover(&harness);
    assert_eq!(report.sessions_scanned, 1);
    assert_eq!(harness.store.calls("list_nonterminal_sessions"), 1);
}

/// Recovery CLASSIFIES, it does not write derived data.
///
/// Startup therefore leaves every session snapshot-less, so the next startup
/// replays the full log again. Making recovery persist a snapshot would remove
/// that cost, but it would also turn a read-only startup into a writer, which
/// the recovery contract in `recovery/mod.rs` forbids. This test records the
/// current decision instead of leaving it as a surprise.
#[test]
fn recovery_does_not_create_snapshots() {
    let harness = Harness::new();
    let session = harness.create_session();
    harness
        .apply(&session, SessionCommand::Start)
        .expect("CREATED -> ACTIVE");
    let snapshots = harness.snapshots();
    let snapshot_dir = snapshots.snapshots_root();
    let count_files = || {
        std::fs::read_dir(&snapshot_dir)
            .map(|entries| entries.count())
            .unwrap_or(0)
    };

    recover(&harness);
    assert_eq!(
        count_files(),
        0,
        "startup recovery wrote a snapshot file; snapshots are derived data it \
         must not produce on its own"
    );
    assert_eq!(harness.store.calls("insert_snapshot"), 0);

    // The supported path is explicit: a caller asks for one.
    snapshots
        .create_snapshot(&session)
        .expect("explicit snapshot");
    assert_eq!(count_files(), 1);
    assert_eq!(harness.store.calls("insert_snapshot"), 1);
}
