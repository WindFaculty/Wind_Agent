//! Unit tests for the durable request registry.

use std::sync::{Arc, Barrier};

use wind_kernel::{SessionId, TurnId};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, GenerationOptions, ProviderError, ProviderErrorKind,
    RequestTimeouts,
};

use crate::persistence::{
    PersistedAttempt, StoreError, ATTEMPT_COMPLETED, ATTEMPT_FAILED, ATTEMPT_INTERRUPTED,
    ATTEMPT_UNKNOWN,
};
use crate::protocol::{CreateRequest, RequestState, SubmitOutcome};

use super::attempts::{elapsed_ms_between, persisted_to_record};

use super::*;

fn create_request(request_id: &str) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_state").expect("session id"),
        turn_id: TurnId::new("trn_state").expect("turn id"),
        idempotency_key: format!("idem-{request_id}"),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: Some("scripted".to_string()),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: crate::protocol::RequestBudget::default(),
        routing_profile: None,
        correlation_id: "corr_state".to_string(),
    }
    .with_computed_hash()
}

/// The bounded-queue gate is a check-then-act: N concurrent submits must not
/// all pass it, so occupancy never exceeds the ceiling.
#[test]
fn bounded_queue_ceiling_holds_under_concurrent_submits() {
    const WORKERS: usize = 32;
    const MAX_ACTIVE: usize = 4;

    let registry = Arc::new(RequestRegistry::new());
    let start = Arc::new(Barrier::new(WORKERS));
    let workers: Vec<_> = (0..WORKERS)
        .map(|index| {
            let registry = Arc::clone(&registry);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                let create = create_request(&format!("mreq_race_{index}"));
                start.wait();
                registry.submit_bounded(&create, Some(MAX_ACTIVE))
            })
        })
        .collect();

    let mut created = 0;
    let mut rejected = 0;
    for worker in workers {
        match worker.join().expect("submit thread") {
            Ok(SubmitOutcome::Created(_)) => created += 1,
            Ok(SubmitOutcome::Rejected { reason }) => {
                assert!(
                    reason.contains(&format!("{MAX_ACTIVE} non-terminal requests")),
                    "{reason}"
                );
                rejected += 1;
            }
            Ok(other) => panic!("unexpected submit outcome: {other:?}"),
            Err(error) => panic!("submit failed: {error}"),
        }
    }
    assert_eq!(
        created, MAX_ACTIVE,
        "the ceiling must admit exactly {MAX_ACTIVE}"
    );
    assert_eq!(rejected, WORKERS - MAX_ACTIVE);
    assert_eq!(
        registry.active_count().expect("occupancy"),
        MAX_ACTIVE,
        "no submit may overshoot the ceiling"
    );
}

/// P3.1: a reconstructed attempt must carry the facts its row actually
/// recorded, not a hardcoded clean-looking zero.
fn persisted_attempt(outcome: &str, started: &str, finished: Option<&str>) -> PersistedAttempt {
    PersistedAttempt {
        attempt_id: "req:1".to_string(),
        attempt_number: 1,
        generation: 1,
        provider_id: "scripted".to_string(),
        model_id: "scripted/main".to_string(),
        started_at_utc: started.to_string(),
        finished_at_utc: finished.map(str::to_string),
        outcome: outcome.to_string(),
        error_kind: None,
        usage_json: None,
    }
}

/// A completed attempt reports its real duration instead of a fabricated 0.
/// Both stamps come from the row, so the span is a genuine measurement.
#[test]
fn a_completed_attempt_reports_its_measured_elapsed_time() {
    let record = persisted_to_record(persisted_attempt(
        ATTEMPT_COMPLETED,
        "2026-01-01T00:00:00Z",
        Some("2026-01-01T00:00:02Z"),
    ));
    assert!(
        record.committed,
        "a Completed attempt is the one that produced the outcome"
    );
    assert_eq!(record.elapsed_ms, 2000, "the row's own stamps must be used");
    assert!(record.error.is_none(), "a clean success carries no error");
}

/// An attempt whose outcome was never established must say UNKNOWN rather
/// than present as a clean, zero-length success.
///
/// This is the case the previous implementation got wrong: it hardcoded
/// `error: None, elapsed_ms: 0`, so a recovered attempt read exactly like a
/// healthy instantaneous one.
#[test]
fn an_unknown_outcome_attempt_is_not_reported_as_a_clean_zero() {
    let record = persisted_to_record(persisted_attempt(
        ATTEMPT_UNKNOWN,
        "2026-01-01T00:00:00Z",
        // Recovery stamps `finished_at_utc` with the RESTART time, so the
        // span below is a 30-minute downtime, not the attempt's latency.
        Some("2026-01-01T00:30:00Z"),
    ));
    assert!(!record.committed, "an unknown outcome never committed");
    assert_eq!(
        record.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::Unknown),
        "a missing outcome is UNKNOWN, not a silent success"
    );
    assert_eq!(
        record.elapsed_ms, 0,
        "the restart gap must not be presented as a measured latency"
    );
    assert!(
        record.error.is_some(),
        "the record must be self-describing so a consumer cannot mistake \
         it for a clean zero-length attempt"
    );
}

/// An interrupted attempt likewise has no true duration, and is not
/// committed.
#[test]
fn an_interrupted_attempt_is_not_reported_as_committed() {
    let record = persisted_to_record(persisted_attempt(
        ATTEMPT_INTERRUPTED,
        "2026-01-01T00:00:00Z",
        Some("2026-01-01T00:00:05Z"),
    ));
    assert!(!record.committed, "Interrupted is not a committed outcome");
    assert_eq!(
        record.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::Unknown)
    );
}

/// A persisted provider failure keeps the kind the row recorded, so a
/// reconstruction does not erase the reason the attempt failed.
#[test]
fn a_persisted_failure_keeps_its_recorded_error_kind() {
    let mut attempt = persisted_attempt(
        ATTEMPT_FAILED,
        "2026-01-01T00:00:00Z",
        Some("2026-01-01T00:00:01Z"),
    );
    attempt.error_kind = Some("RATE_LIMIT".to_string());
    let record = persisted_to_record(attempt);
    assert_eq!(
        record.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::RateLimit),
        "the persisted kind must survive the round trip"
    );
    assert_eq!(record.elapsed_ms, 1000);
}

/// An error kind written by a newer worker must not be silently promoted to
/// a different failure; unclassifiable means Unknown.
#[test]
fn an_unrecognised_error_kind_degrades_to_unknown() {
    let mut attempt = persisted_attempt(
        ATTEMPT_FAILED,
        "2026-01-01T00:00:00Z",
        Some("2026-01-01T00:00:01Z"),
    );
    attempt.error_kind = Some("SOME_FUTURE_KIND".to_string());
    let record = persisted_to_record(attempt);
    assert_eq!(
        record.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::Unknown)
    );
}

/// A finish stamp that precedes the start (clock step, corrupt row) yields
/// no measurement rather than a wrapped-around huge one.
#[test]
fn a_backwards_timestamp_yields_no_measurement() {
    assert_eq!(
        elapsed_ms_between("2026-01-01T00:00:05Z", Some("2026-01-01T00:00:00Z")),
        None
    );
    assert_eq!(elapsed_ms_between("2026-01-01T00:00:00Z", None), None);
    assert_eq!(
        elapsed_ms_between("not-a-timestamp", Some("2026-01-01T00:00:00Z")),
        None
    );
    assert_eq!(
        elapsed_ms_between("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:03Z")),
        Some(3000)
    );
    // Sub-second: deriving the span from whole seconds would report 0,
    // which is the fabricated zero this function exists to prevent.
    assert_eq!(
        elapsed_ms_between("2026-01-01T00:00:00.000Z", Some("2026-01-01T00:00:00.250Z")),
        Some(250),
        "sub-second precision must survive the reconstruction"
    );
}

/// P3.1 observed vs persisted: a landed terminal write counts as persisted.
#[test]
fn a_landed_terminal_write_counts_as_persisted() {
    let dir = tempfile::tempdir().expect("temp dir");
    let registry = RequestRegistry::open(dir.path().join("router.db")).expect("registry");
    let metrics = Arc::clone(registry.metrics());

    let create = create_request("mreq_persisted");
    registry.submit(&create).expect("submit");
    registry.begin_run("mreq_persisted").expect("begin run");
    assert_eq!(
        metrics
            .snapshot(crate::metrics::MetricsGauges::default())
            .attempts_persisted,
        0,
        "opening an attempt is not a persisted outcome"
    );

    registry
        .finish_failure(
            "mreq_persisted",
            registry.generation(),
            ProviderError::new(ProviderErrorKind::Timeout, "timed out"),
            Vec::new(),
            false,
            None,
        )
        .expect("finish failure");

    let snapshot = metrics.snapshot(crate::metrics::MetricsGauges::default());
    assert_eq!(snapshot.attempts_opened, 1, "one physical attempt ran");
    assert_eq!(
        snapshot.attempts_persisted, 1,
        "its terminal outcome landed durably"
    );
    assert_eq!(
        snapshot.attempt_persist_failed, 0,
        "no durable write failed"
    );
}

/// P3.1 observed vs persisted: a write that errors is counted as a failure
/// *and* the error still reaches the caller.
///
/// Exercised through [`RequestRegistry::record_attempt_write`] directly
/// because the real store is SQLite: manufacturing an I/O failure through
/// the public surface would mean either dropping a table mid-flight or
/// corrupting a file, both of which test the filesystem rather than the
/// accounting. The three arms are the whole contract of the choke point, so
/// all three are asserted here.
#[test]
fn a_failing_terminal_write_counts_as_failed_and_still_propagates() {
    let registry = RequestRegistry::in_memory().expect("registry");
    let metrics = Arc::clone(registry.metrics());
    let gauges = crate::metrics::MetricsGauges::default();

    // Arm 1: the write landed.
    assert!(
        registry
            .record_attempt_write(Ok(true))
            .expect("landed write"),
        "a landed write must report itself as updated"
    );
    assert_eq!(metrics.snapshot(gauges).attempts_persisted, 1);

    // Arm 2: a fenced write wrote nothing. It is neither a persist nor a
    // failure -- counting it as persisted would claim a durable outcome a
    // newer generation owns, and counting it as failed would cry wolf on
    // every legitimate handover.
    assert!(
        !registry
            .record_attempt_write(Ok(false))
            .expect("fenced write is not an error"),
        "a fenced write must report that it updated nothing"
    );
    let fenced = metrics.snapshot(gauges);
    assert_eq!(
        fenced.attempts_persisted, 1,
        "a fenced write persists nothing"
    );
    assert_eq!(
        fenced.attempt_persist_failed, 0,
        "a fenced write did not fail"
    );

    // Arm 3: the store itself failed. Counted AND propagated -- swallowing
    // it to keep the counter tidy would lose the durable write, which is
    // the exact failure the row forbids.
    let error = registry
        .record_attempt_write(Err(StoreError::InvalidState("store is closed".to_string())))
        .expect_err("a failed write must not be reported as success");
    assert!(matches!(error, StoreError::InvalidState(_)), "{error}");
    assert_eq!(
        metrics.snapshot(gauges).attempt_persist_failed,
        1,
        "a store that starts failing must be visible, not silent"
    );
}
#[test]
fn a_fenced_terminal_write_keeps_the_cancel_token() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("router.db");

    let stale = RequestRegistry::open(&db).expect("open stale registry");
    stale.recover().expect("stale recovery");
    stale
        .submit(&create_request("mreq_fenced"))
        .expect("submit");
    let fenced = stale
        .begin_run("mreq_fenced")
        .expect("begin run")
        .expect("attempt opened");

    // A second owner recovers the database and bumps the generation, so
    // every write `stale` still issues is fenced.
    let fresh = RequestRegistry::open(&db).expect("open fresh registry");
    fresh.recover().expect("fresh recovery");
    assert_eq!(stale.generation(), 1);
    assert_eq!(fresh.generation(), 2);

    stale
        .finish_failure(
            "mreq_fenced",
            fenced.generation,
            ProviderError::new(ProviderErrorKind::StreamInterrupted, "stale attempt"),
            Vec::new(),
            false,
            None,
        )
        .expect("a fenced write is not an error");
    assert_ne!(
        fresh
            .status("mreq_fenced")
            .expect("status")
            .expect("row")
            .state,
        RequestState::Failed,
        "the fenced write must not commit an outcome"
    );

    stale.request_cancel("mreq_fenced").expect("cancel");
    assert!(
        fenced.cancel.is_cancelled(),
        "a fenced write must not drop the abort handle"
    );

    // Control: a write that does land still drops it.
    stale
        .submit(&create_request("mreq_landed"))
        .expect("submit");
    let landed = stale
        .begin_run("mreq_landed")
        .expect("begin run")
        .expect("attempt opened");
    stale
        .finish_failure(
            "mreq_landed",
            landed.generation,
            ProviderError::new(ProviderErrorKind::StreamInterrupted, "landed attempt"),
            Vec::new(),
            false,
            None,
        )
        .expect("write lands");
    stale.request_cancel("mreq_landed").expect("cancel");
    assert!(
        !landed.cancel.is_cancelled(),
        "a landed terminal write releases the abort handle"
    );
}

/// Expiry and cancellation are terminal paths that never reach
/// `finish_success`/`finish_failure`, so before this test every request that
/// ended by queue/quota/logical-deadline expiry or by a cancel while parked
/// left its token in the map for the life of the process.
#[test]
fn a_terminal_request_drops_its_cancel_token() {
    let registry = RequestRegistry::new();

    registry
        .submit(&create_request("mreq_expiry_leak"))
        .expect("submit");
    let _runner_handle = registry.cancel_token("mreq_expiry_leak");
    assert_eq!(registry.tracked_token_count(), 1);

    registry
        .expire_with(
            "mreq_expiry_leak",
            registry.generation(),
            ProviderError::new(ProviderErrorKind::Timeout, "queue timed out"),
        )
        .expect("expire");
    assert_eq!(
        registry.tracked_token_count(),
        0,
        "a landed expiry must drop the abort handle"
    );

    registry
        .submit(&create_request("mreq_cancel_leak"))
        .expect("submit");
    let _runner_handle = registry.cancel_token("mreq_cancel_leak");
    assert_eq!(registry.tracked_token_count(), 1);

    registry.request_cancel("mreq_cancel_leak").expect("cancel");
    assert_eq!(
        registry.tracked_token_count(),
        0,
        "a cancelled request must drop the abort handle"
    );
}
