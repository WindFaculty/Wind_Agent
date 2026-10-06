//! P3.1 — the durable raw-attempt store and its retention gate.
//!
//! Three properties are asserted here, and each one is a claim the roadmap's
//! gate depends on:
//!
//!   * a raw fact survives the process — the row is readable from SQLite, not
//!     only from the in-RAM tail;
//!   * a refusal to persist is COUNTED — a silent drop is indistinguishable
//!     from a request that never happened;
//!   * the retention gate deletes by age and leaves the window alone.
//!
//! The missing-usage assertions matter as much as the present ones: a row
//! written from an event with no usage block must read NULL, not 0, because
//! "this call was not measured" and "this call was free" are different claims
//! and only the first is true.

use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::persistence::model::{
    purge_expired_attempts, AttemptRetentionRunner, ModelAttemptRetention,
    ModelRequestAttemptRepository, ModelRequestAttemptRow, SqliteModelAttemptSink,
};
use wind_model::routing::model_profile::{ModelOutcome, ToolEmission};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};

fn storage() -> (TempDir, Arc<Storage>) {
    let root = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(root.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("p3-1-attempts"),
        )
        .unwrap(),
    );
    (root, storage)
}

fn row(request_id: &str, request_attempt: u32, recorded_at_ms: u64) -> ModelRequestAttemptRow {
    ModelRequestAttemptRow {
        request_id: request_id.to_string(),
        request_attempt,
        route_attempt: 1,
        model_id: "kira/mimo-v2.6-flash-sale".to_string(),
        provider_id: "kira".to_string(),
        instance_id: "kira-main".to_string(),
        outcome: ModelOutcome::Success {
            tool_args_invalid: false,
        },
        tool_emission: ToolEmission::NoToolCall,
        latency_ms: 20_067,
        fallback: false,
        committed: true,
        error_kind: None,
        failure_phase: None,
        input_tokens: Some(1_024),
        output_tokens: Some(256),
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        total_tokens: Some(1_280),
        cost_usd: None,
        cost_source: None,
        recorded_at_ms,
        // P3.4 added this field; the pre-existing fixtures above declare no
        // caller identity, which is a real reading rather than a missing one.
        caller_provenance: None,
    }
}

/// The row survives the process: it is in SQLite, readable by key.
#[test]
fn an_inserted_attempt_is_readable_from_sqlite() {
    let (_root, storage) = storage();
    let seeded = row("req_1", 1, 1_800_000_000_000);
    storage
        .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &seeded))
        .unwrap();

    let found = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_1"))
        .unwrap();

    assert_eq!(
        found.len(),
        1,
        "the attempt must be durable, not in-RAM only"
    );
    let row = &found[0];
    assert_eq!(row.request_id, "req_1");
    assert_eq!(row.request_attempt, 1);
    assert_eq!(row.model_id, "kira/mimo-v2.6-flash-sale");
    assert_eq!(row.latency_ms, 20_067);
    assert_eq!(row.recorded_at_ms, 1_800_000_000_000);
    assert_eq!(
        row.outcome,
        ModelOutcome::Success {
            tool_args_invalid: false
        }
    );
    assert_eq!(row.tool_emission, ToolEmission::NoToolCall);
}

/// Every attempt of one request is kept, in order — the retry group a P3.3
/// replay needs to see a fallback chain whole.
#[test]
fn every_attempt_of_one_request_is_kept_in_order() {
    let (_root, storage) = storage();
    for (index, attempt) in [1u32, 2, 3].into_iter().enumerate() {
        let mut seeded = row("req_chain", attempt, 1_800_000_000_000 + index as u64);
        seeded.route_attempt = 1;
        storage
            .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &seeded))
            .unwrap();
    }

    let found = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_chain"))
        .unwrap();

    let attempts: Vec<u32> = found.iter().map(|row| row.request_attempt).collect();
    assert_eq!(attempts, vec![1, 2, 3]);
}

/// The primary key is the pair, so a re-recorded attempt is rejected rather
/// than silently overwriting the first observation of it.
#[test]
fn recording_the_same_attempt_twice_is_rejected() {
    let (_root, storage) = storage();
    let first = row("req_dup", 1, 1_800_000_000_000);
    storage
        .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &first))
        .unwrap();

    let second = row("req_dup", 1, 1_800_000_000_001);
    let outcome = storage.commit(move |tx| ModelRequestAttemptRepository.insert(tx, &second));

    assert!(
        outcome.is_err(),
        "a duplicate (request_id, request_attempt) must fail rather than overwrite"
    );
}

/// No usage block means NULL everywhere, never zero.
#[test]
fn missing_usage_is_null_and_not_zero() {
    let (_root, storage) = storage();
    let mut seeded = row("req_nousage", 1, 1_800_000_000_000);
    seeded.input_tokens = None;
    seeded.output_tokens = None;
    seeded.total_tokens = None;
    storage
        .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &seeded))
        .unwrap();

    let found = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_nousage"))
        .unwrap();

    let row = &found[0];
    assert_eq!(row.input_tokens, None, "NULL must not come back as 0");
    assert_eq!(row.output_tokens, None);
    assert_eq!(row.total_tokens, None);
}

/// The tool-argument fact survives the round trip, which is what makes
/// `WHERE tool_args_invalid = 1` answerable from the durable store.
#[test]
fn the_tool_argument_flag_survives_the_round_trip() {
    let (_root, storage) = storage();
    let mut invalid = row("req_invalid", 1, 1_800_000_000_000);
    invalid.outcome = ModelOutcome::Success {
        tool_args_invalid: true,
    };
    invalid.tool_emission = ToolEmission::ToolCallEmitted;
    let mut clean = row("req_clean", 1, 1_800_000_000_000);
    clean.tool_emission = ToolEmission::ToolCallEmitted;
    storage
        .commit(move |tx| {
            ModelRequestAttemptRepository.insert(tx, &invalid)?;
            ModelRequestAttemptRepository.insert(tx, &clean)
        })
        .unwrap();

    let invalid_rows = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_invalid"))
        .unwrap();
    let clean_rows = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_clean"))
        .unwrap();

    assert_eq!(
        invalid_rows[0].outcome,
        ModelOutcome::Success {
            tool_args_invalid: true
        }
    );
    assert_eq!(
        clean_rows[0].outcome,
        ModelOutcome::Success {
            tool_args_invalid: false
        }
    );
    assert_eq!(invalid_rows[0].tool_emission, ToolEmission::ToolCallEmitted);
    assert_eq!(clean_rows[0].tool_emission, ToolEmission::ToolCallEmitted);
}

/// A failure keeps its error kind and phase, and carries no tool sample.
#[test]
fn a_failure_keeps_its_error_facts() {
    let (_root, storage) = storage();
    let mut failed = row("req_fail", 1, 1_800_000_000_000);
    failed.outcome = ModelOutcome::Failure;
    failed.tool_emission = ToolEmission::NoToolCall;
    failed.committed = false;
    failed.error_kind = Some("timeout".to_string());
    failed.failure_phase = Some("stream".to_string());
    storage
        .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &failed))
        .unwrap();

    let found = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_fail"))
        .unwrap();

    let row = &found[0];
    assert_eq!(row.outcome, ModelOutcome::Failure);
    assert_eq!(row.error_kind.as_deref(), Some("timeout"));
    assert_eq!(row.failure_phase.as_deref(), Some("stream"));
    assert!(!row.committed);
}

/// The retention gate deletes what fell out of the window and keeps what did
/// not.
///
/// Ages are deliberately far from the threshold (30d vs 3d across a 14d
/// window) rather than adjacent to it: `the_threshold_is_exact` covers the
/// boundary, and a coarse case here is what proves the gate deletes *some*
/// rows rather than all or none.
#[test]
fn the_retention_gate_purges_only_expired_rows() {
    let (_root, storage) = storage();
    let now_ms = 1_800_000_000_000u64;
    let day = 24 * 60 * 60 * 1_000u64;
    for (index, age) in [30 * day, 3 * day].into_iter().enumerate() {
        let seeded = row(&format!("req_{index}"), 1, now_ms - age);
        storage
            .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &seeded))
            .unwrap();
    }
    assert_eq!(
        storage
            .read(|conn| ModelRequestAttemptRepository.count(conn))
            .unwrap(),
        2
    );

    let retention = ModelAttemptRetention::new(14 * day);
    let removed = purge_expired_attempts(&storage, retention, now_ms).unwrap();

    assert_eq!(removed, 1, "only the 30-day-old row falls outside 14 days");
    let remaining = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_1"))
        .unwrap();
    assert_eq!(remaining.len(), 1);
    let purged = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_0"))
        .unwrap();
    assert!(purged.is_empty());
}

/// The threshold is the retention window exactly, in milliseconds.
///
/// A row one millisecond inside the window survives; one millisecond outside
/// does not. This is the case that fails when the comparison is off by a
/// rounding step, which a coarse age test cannot see.
#[test]
fn the_threshold_is_exact_to_the_millisecond() {
    let (_root, storage) = storage();
    let now_ms = 1_800_000_000_000u64;
    let retention_ms = 14 * 24 * 60 * 60 * 1_000u64;
    // Inside by 1 ms, outside by 1 ms.
    let inside = now_ms - (retention_ms - 1);
    let outside = now_ms - (retention_ms + 1);
    storage
        .commit(move |tx| {
            ModelRequestAttemptRepository.insert(tx, &row("req_inside", 1, inside))?;
            ModelRequestAttemptRepository.insert(tx, &row("req_outside", 1, outside))
        })
        .unwrap();

    let retention = ModelAttemptRetention::new(retention_ms);
    assert_eq!(retention.threshold_ms(now_ms), now_ms - retention_ms);
    let removed = purge_expired_attempts(&storage, retention, now_ms).unwrap();

    assert_eq!(removed, 1, "exactly one row falls outside the window");
    assert_eq!(
        storage
            .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_inside"))
            .unwrap()
            .len(),
        1,
        "a row 1 ms inside the window must survive"
    );
    assert!(storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_outside"))
        .unwrap()
        .is_empty());
}

/// A window of 0 is "keep everything", which must be distinguishable from the
/// default window — otherwise a purge that ran and found nothing expired would
/// look identical to a purge that never ran.
#[test]
fn a_zero_window_disables_the_gate_without_deleting() {
    let (_root, storage) = storage();
    let now_ms = 1_800_000_000_000u64;
    let seeded = row("req_old", 1, now_ms - 365 * 24 * 60 * 60 * 1_000);
    storage
        .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &seeded))
        .unwrap();

    let retention = ModelAttemptRetention::new(0);
    assert!(!retention.is_enabled());
    let removed = purge_expired_attempts(&storage, retention, now_ms).unwrap();

    assert_eq!(removed, 0);
    assert_eq!(
        storage
            .read(|conn| ModelRequestAttemptRepository.count(conn))
            .unwrap(),
        1,
        "a disabled gate must not delete a year-old row"
    );
}

/// A window longer than the clock's own value saturates at zero instead of
/// wrapping negative — which would purge everything.
#[test]
fn an_oversized_window_saturates_instead_of_wrapping() {
    let retention = ModelAttemptRetention::new(u64::MAX);
    assert_eq!(
        retention.threshold_ms(1_000),
        0,
        "threshold must not wrap to a negative that matches no row"
    );
}

/// The default gate is on, so a deployment that never configures retention
/// still bounds the table.
#[test]
fn the_default_gate_is_enabled() {
    assert!(ModelAttemptRetention::new(
        wind_platform::configuration::model::DEFAULT_MODEL_ATTEMPT_RETENTION_MS
    )
    .is_enabled());
}

/// The sink writes through the instrumentation, so the P3.1 wiring is proven
/// end to end rather than by calling the repository directly.
#[test]
fn the_sink_persists_an_instrumented_attempt() {
    use wind_model::application::ModelProfileInstrumentation;

    let (_root, storage) = storage();
    let instrumentation = ModelProfileInstrumentation::new()
        .with_sink(Arc::new(SqliteModelAttemptSink::new(Arc::clone(&storage))));
    assert!(instrumentation.has_durable_sink());

    instrumentation.record_attempt(
        "req_sink",
        1,
        1,
        "kira/mimo-v2.6-flash-sale",
        "kira",
        "kira-main",
        ModelOutcome::Success {
            tool_args_invalid: false,
        },
        ToolEmission::NoToolCall,
        20_067,
        false,
        true,
        None,
        None,
        Some(wind_model::domain::Usage {
            input_tokens: Some(1_024),
            output_tokens: Some(256),
            total_tokens: Some(1_280),
            ..Default::default()
        }),
        1_800_000_000_000,
    );

    let found = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_sink"))
        .unwrap();
    assert_eq!(found.len(), 1, "the sink must reach SQLite");
    assert_eq!(found[0].latency_ms, 20_067);
    assert_eq!(found[0].input_tokens, Some(1_024));
    assert_eq!(
        instrumentation.persist_failures(),
        0,
        "a successful write must not be counted as a loss"
    );
}

/// A sink that refuses must be counted, so a dropped raw fact is visible.
#[test]
fn a_refused_sink_is_counted_rather_than_swallowed() {
    use wind_model::application::{
        ModelAttemptEvent, ModelAttemptSink, ModelAttemptSinkError, ModelProfileInstrumentation,
    };

    #[derive(Debug)]
    struct RefusingSink;

    impl ModelAttemptSink for RefusingSink {
        fn persist(
            &self,
            _event: &ModelAttemptEvent,
        ) -> std::result::Result<(), ModelAttemptSinkError> {
            Err(ModelAttemptSinkError::Unavailable("test".to_string()))
        }
    }

    let instrumentation = ModelProfileInstrumentation::new().with_sink(Arc::new(RefusingSink));

    instrumentation.record_attempt(
        "req_refused",
        1,
        1,
        "model-a",
        "provider-a",
        "instance-a",
        ModelOutcome::Failure,
        ToolEmission::NoToolCall,
        10,
        false,
        false,
        Some("timeout".to_string()),
        Some("stream".to_string()),
        None,
        1_800_000_000_000,
    );

    assert_eq!(
        instrumentation.persist_failures(),
        1,
        "a refused raw fact must be counted, not dropped silently"
    );
    assert_eq!(
        instrumentation.events().len(),
        1,
        "the tail keeps the fact even when the sink refused it"
    );
}

/// Without a sink, `persist_failures` stays zero — so a non-zero count always
/// means a real loss rather than an unwired process.
#[test]
fn an_unwired_process_reports_no_persist_failures() {
    use wind_model::application::ModelProfileInstrumentation;

    let instrumentation = ModelProfileInstrumentation::new();
    assert!(!instrumentation.has_durable_sink());

    instrumentation.record_attempt(
        "req_plain",
        1,
        1,
        "model-a",
        "provider-a",
        "instance-a",
        ModelOutcome::Success {
            tool_args_invalid: false,
        },
        ToolEmission::ToolCallEmitted,
        5,
        false,
        true,
        None,
        None,
        None,
        1_800_000_000_000,
    );

    assert_eq!(instrumentation.persist_failures(), 0);
    assert_eq!(instrumentation.events().len(), 1);
}

/// A disabled policy must not hold a thread. A gate that is "off" but still
/// parks a background thread forever is a leak wearing the costume of a
/// setting.
#[test]
fn a_disabled_gate_holds_no_thread() {
    let (_root, storage) = storage();
    let runner = AttemptRetentionRunner::start(storage, ModelAttemptRetention::new(0));

    assert!(!runner.is_running());
    assert_eq!(runner.purged(), 0);
}

/// An enabled gate starts a thread and stops it on request — the runtime holds
/// this runner, so a gate that outlived shutdown would keep a `Storage` alive
/// after the process decided to close it.
#[test]
fn an_enabled_gate_starts_and_stops() {
    let (_root, storage) = storage();
    let runner =
        AttemptRetentionRunner::start(storage, ModelAttemptRetention::new(14 * 24 * 3_600_000));

    assert!(runner.is_running(), "an enabled gate must actually run");
    assert_eq!(
        runner.purged(),
        0,
        "nothing has expired yet, so nothing is purged"
    );

    let mut runner = runner;
    let started = std::time::Instant::now();
    runner.stop();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "stop must not wait out a whole prune interval"
    );
    assert!(!runner.is_running());
}
