//! Durable Local Decision trace round-trip, filters, logs and metrics.
//!
//! The SQL repository is the only implementation of
//! `wind_decision::DecisionTraceStore`; these tests pin the honest-null rules
//! (unknown telemetry is `NULL`, never `0`) and the ordering the wire contract
//! expects.

use std::sync::Arc;

use wind_adapters::persistence::DecisionTraceRepository;
use wind_decision::{
    DecisionKind, DecisionLogsQuery, DecisionRecord, DecisionRecordsQuery, DecisionResult,
    DecisionTraceStore, LogLevel, TelemetrySample,
};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};

fn repository() -> (tempfile::TempDir, DecisionTraceRepository) {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("decision-test"),
        )
        .unwrap(),
    );
    (dir, DecisionTraceRepository::new(storage))
}

fn record(
    id: &str,
    at: i64,
    kind: DecisionKind,
    fallback: bool,
    result: DecisionResult,
) -> DecisionRecord {
    DecisionRecord {
        id: id.to_string(),
        at,
        kind,
        input: format!(r#"{{"id":"{id}"}}"#),
        output: r#"{"ok":true}"#.to_string(),
        confidence: if fallback { None } else { Some(0.8) },
        latency_ms: at,
        fallback,
        fallback_reason: fallback.then(|| "runtime not loaded".to_string()),
        result,
    }
}

#[test]
fn decisions_round_trip_with_filters_and_limits() {
    let (_dir, repo) = repository();
    repo.append_decision(&record(
        "dec-1",
        100,
        DecisionKind::ToolSelection,
        false,
        DecisionResult::Accepted,
    ))
    .unwrap();
    repo.append_decision(&record(
        "dec-2",
        200,
        DecisionKind::Classification,
        false,
        DecisionResult::Rejected,
    ))
    .unwrap();
    repo.append_decision(&record(
        "dec-3",
        300,
        DecisionKind::Classification,
        true,
        DecisionResult::Unknown,
    ))
    .unwrap();

    let all = repo
        .list_decisions(&DecisionRecordsQuery::default())
        .unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(
        all.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        vec!["dec-3", "dec-2", "dec-1"],
        "newest first"
    );

    let limited = repo
        .list_decisions(&DecisionRecordsQuery {
            limit: Some(2),
            kind: None,
        })
        .unwrap();
    assert_eq!(limited.len(), 2);
    assert_eq!(limited[0].id, "dec-3");

    let classified = repo
        .list_decisions(&DecisionRecordsQuery {
            limit: None,
            kind: Some(DecisionKind::Classification),
        })
        .unwrap();
    assert_eq!(classified.len(), 2);
    assert!(classified
        .iter()
        .all(|row| row.kind == DecisionKind::Classification));

    let fallback = &all[0];
    assert!(fallback.fallback);
    assert_eq!(
        fallback.fallback_reason.as_deref(),
        Some("runtime not loaded")
    );
    assert!(fallback.confidence.is_none());
    assert_eq!(fallback.result, DecisionResult::Unknown);
}

#[test]
fn logs_get_monotonic_sequence_and_tail_semantics() {
    let (_dir, repo) = repository();
    for index in 0..5 {
        repo.append_log(1000 + index, LogLevel::Info, &format!("line {index}"))
            .unwrap();
    }
    let all = repo.list_logs(&DecisionLogsQuery::default()).unwrap();
    assert_eq!(all.len(), 5);
    let seqs: Vec<i64> = all.iter().map(|entry| entry.seq).collect();
    assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "seq ascends");

    let tail = repo
        .list_logs(&DecisionLogsQuery {
            after_seq: None,
            limit: Some(2),
        })
        .unwrap();
    assert_eq!(
        tail.iter()
            .map(|entry| entry.message.as_str())
            .collect::<Vec<_>>(),
        vec!["line 3", "line 4"],
        "limit returns the newest lines in ascending order"
    );

    let after = repo
        .list_logs(&DecisionLogsQuery {
            after_seq: Some(seqs[2]),
            limit: None,
        })
        .unwrap();
    assert_eq!(after.len(), 2);
    assert!(after.iter().all(|entry| entry.seq > seqs[2]));
}

#[test]
fn metrics_aggregate_committed_rows_and_stay_null_when_empty() {
    let (_dir, repo) = repository();
    let empty = repo.metrics().unwrap();
    assert_eq!(
        empty.requests,
        Some(0),
        "an empty trace is a true zero count"
    );
    assert_eq!(empty.decision_latency_p50_ms, None);
    assert_eq!(empty.decision_latency_p95_ms, None);
    assert_eq!(empty.success_rate, None, "0/0 is unknown, not 0");
    assert_eq!(empty.fallback_rate, None);
    assert_eq!(empty.decode_tps, None);
    assert_eq!(empty.vram_used_mb, None);

    // Latencies 10/20/30: nearest-rank p50 = 20, p95 = 30.
    repo.append_decision(&record(
        "dec-1",
        10,
        DecisionKind::UiDecision,
        false,
        DecisionResult::Accepted,
    ))
    .unwrap();
    repo.append_decision(&record(
        "dec-2",
        20,
        DecisionKind::Classification,
        false,
        DecisionResult::Accepted,
    ))
    .unwrap();
    repo.append_decision(&record(
        "dec-3",
        30,
        DecisionKind::ToolSelection,
        true,
        DecisionResult::Unknown,
    ))
    .unwrap();
    repo.append_telemetry(
        30,
        &TelemetrySample {
            decode_tps: Some(42.0),
            prefill_tps: None,
            context_used_pct: Some(12.5),
            vram_used_mb: None,
        },
    )
    .unwrap();

    let metrics = repo.metrics().unwrap();
    assert_eq!(metrics.requests, Some(3));
    assert_eq!(metrics.decision_latency_p50_ms, Some(20.0));
    assert_eq!(metrics.decision_latency_p95_ms, Some(30.0));
    assert_eq!(metrics.decode_tps, Some(42.0));
    assert_eq!(metrics.prefill_tps, None, "not measured stays unknown");
    assert_eq!(metrics.context_used_pct, Some(12.5));
    assert_eq!(metrics.vram_used_mb, None);
    assert_eq!(metrics.success_rate, Some(2.0 / 3.0));
    assert_eq!(metrics.fallback_rate, Some(1.0 / 3.0));

    // The newest telemetry sample wins; an older sample must not leak through.
    repo.append_telemetry(
        31,
        &TelemetrySample {
            decode_tps: Some(50.0),
            ..TelemetrySample::default()
        },
    )
    .unwrap();
    assert_eq!(repo.metrics().unwrap().decode_tps, Some(50.0));
}
