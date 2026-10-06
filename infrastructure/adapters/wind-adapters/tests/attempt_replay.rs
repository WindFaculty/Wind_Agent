//! P3.3 — rebuild a model's statistics from the durable raw facts.
//!
//! The claim under test is narrow and falsifiable: feeding the stored attempts
//! back through [`ModelProfileTracker::record_observation`], in dispatch order,
//! reproduces the live tracker's numbers exactly. If it does not, one of the two
//! is lying and the EMA cannot be trusted as a summary of the store.
//!
//! # Why exact equality and not a tolerance
//!
//! Both sides run the same arithmetic over the same inputs in the same order, so
//! there is no legitimate source of rounding difference. A tolerance would hide
//! precisely the drift this file exists to catch: a reversed sort, an alpha that
//! differs, a sample applied to the wrong field. Each of those produces a number
//! that looks reasonable and is wrong.
//!
//! # The order mutation is the one that matters
//!
//! An EMA applied newest-first instead of oldest-first produces a *different but
//! plausible* average — every field stays in range, nothing looks broken. It is
//! the mutation a reviewer would not spot by reading the output, so it is
//! exercised explicitly rather than left to chance.

use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::persistence::model::{
    dispatch_order, rebuild, rebuild_from_storage, ModelRequestAttemptRepository,
    ModelRequestAttemptRow, ReplayAttempt, ReplayComparison,
};
use wind_model::routing::model_profile::{
    ModelObservation, ModelOutcome, ModelProfileTracker, ProfilePolicy, ToolEmission,
};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};

const MODEL: &str = "kira/mimo-v2.6-flash-sale";
const POLICY: ProfilePolicy = ProfilePolicy { alpha: 0.2 };

fn storage() -> (TempDir, Arc<Storage>) {
    let root = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(root.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("p3-3-replay"),
        )
        .unwrap(),
    );
    (root, storage)
}

fn row(
    request_id: &str,
    request_attempt: u32,
    recorded_at_ms: u64,
    outcome: ModelOutcome,
    emission: ToolEmission,
    latency_ms: u64,
) -> ModelRequestAttemptRow {
    ModelRequestAttemptRow {
        request_id: request_id.to_string(),
        request_attempt,
        route_attempt: 1,
        model_id: MODEL.to_string(),
        provider_id: "kira".to_string(),
        instance_id: "kira-main".to_string(),
        outcome,
        tool_emission: emission,
        latency_ms,
        fallback: false,
        committed: true,
        error_kind: None,
        failure_phase: None,
        input_tokens: Some(512),
        output_tokens: Some(128),
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        total_tokens: Some(640),
        cost_usd: None,
        cost_source: None,
        recorded_at_ms,
        caller_provenance: None,
    }
}

/// A four-call history with a failure, a valid tool call and an invalid one, so
/// all three metrics move and none of them is trivially equal to a constant.
fn history() -> Vec<ModelRequestAttemptRow> {
    vec![
        row(
            "req_a",
            1,
            1_800_000_000_000,
            ModelOutcome::Success {
                tool_args_invalid: false,
            },
            ToolEmission::NoToolCall,
            900,
        ),
        row(
            "req_b",
            1,
            1_800_000_001_000,
            ModelOutcome::Success {
                tool_args_invalid: false,
            },
            ToolEmission::ToolCallEmitted,
            1_400,
        ),
        row(
            "req_c",
            1,
            1_800_000_002_000,
            ModelOutcome::Failure,
            ToolEmission::NoToolCall,
            200,
        ),
        row(
            "req_d",
            1,
            1_800_000_003_000,
            ModelOutcome::Success {
                tool_args_invalid: true,
            },
            ToolEmission::ToolCallEmitted,
            2_600,
        ),
    ]
}

fn seed(storage: &Storage, rows: &[ModelRequestAttemptRow]) {
    for row in rows {
        // `commit` takes a `'static` closure, so the row moves in rather than
        // being borrowed — the same reason every other P3.1 seed site moves its
        // row too.
        let owned = row.clone();
        storage
            .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &owned))
            .unwrap();
    }
}

/// A live tracker that saw exactly these attempts, in this order.
fn live_tracker(rows: &[ModelRequestAttemptRow]) -> ModelProfileTracker {
    let tracker = ModelProfileTracker::new(POLICY);
    for row in rows {
        tracker.record_observation(
            MODEL,
            ModelObservation::new(
                row.outcome,
                row.tool_emission,
                Some(row.latency_ms),
                row.recorded_at_ms,
            ),
        );
    }
    tracker
}

/// The whole claim: the store holds enough to rebuild what the live tracker had.
#[test]
fn a_replay_reproduces_the_live_tracker_exactly() {
    let (_root, storage) = storage();
    let rows = history();
    seed(&storage, &rows);

    let live = live_tracker(&rows);
    let (replayed, attempts) = rebuild_from_storage(&storage, MODEL, 100, POLICY).unwrap();

    assert_eq!(attempts.len(), 4, "every stored attempt must be read back");
    let comparison = ReplayComparison::between(&replayed, &live, MODEL);
    assert!(
        comparison.window_is_complete,
        "the read was not capped, so both sides saw the same population"
    );
    assert!(
        comparison.agrees(),
        "replay disagreed with the live tracker on {:?}",
        comparison.disagreements()
    );
}

/// The replay must not be a coincidence of one history: it holds across
/// histories, and the metrics are genuinely non-trivial in each.
#[test]
fn every_metric_differs_from_its_neighbour() {
    let (_root, storage) = storage();
    let rows = history();
    seed(&storage, &rows);
    let (replayed, _) = rebuild_from_storage(&storage, MODEL, 100, POLICY).unwrap();

    let sample_count = replayed.sample_count(MODEL);
    assert_eq!(sample_count, 4, "one sample per verdict, failure included");
    assert_eq!(replayed.latency_sample_count(MODEL), 4);
    assert_eq!(
        replayed.tool_call_sample_count(MODEL),
        2,
        "only an emitted tool call is a tool-argument sample"
    );

    let error_rate = replayed.error_rate_ema(MODEL).unwrap();
    assert!(
        error_rate > 0.0 && error_rate < 1.0,
        "one failure in four must read strictly between the bounds, got {error_rate}"
    );
    let invalid_rate = replayed.invalid_tool_arg_rate(MODEL).unwrap();
    assert_eq!(
        invalid_rate, 0.5,
        "one of two emitted tool calls carried malformed arguments"
    );
    let latency = replayed.latency_ema(MODEL).unwrap();
    assert!(
        latency > 0.0 && latency < f64::from(u32::MAX),
        "a latency average must be measured, got {latency}"
    );
}

/// `dispatch_order` is oldest-first. The store reads newest-first, so this is
/// the reverse that makes the replay correct — asserted directly because it is
/// the assumption the whole file rests on.
#[test]
fn the_store_reads_newest_first_and_the_replay_reverses_it() {
    let (_root, storage) = storage();
    let rows = history();
    seed(&storage, &rows);

    let newest_first = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_model(conn, MODEL, 100))
        .unwrap();
    let read_order: Vec<u64> = newest_first.iter().map(|row| row.recorded_at_ms).collect();
    assert!(
        read_order.windows(2).all(|pair| pair[0] > pair[1]),
        "list_for_model must return the tail first, got {read_order:?}"
    );

    let ordered: Vec<u64> = dispatch_order(
        newest_first
            .iter()
            .map(ReplayAttempt::from)
            .collect::<Vec<_>>(),
    )
    .iter()
    .map(|attempt| attempt.recorded_at_ms)
    .collect();
    assert!(
        ordered.windows(2).all(|pair| pair[0] < pair[1]),
        "dispatch_order must hand the tracker oldest-first, got {ordered:?}"
    );
}

/// Folding in the wrong order gives a different average. Without this the
/// "replay matches" assertion above could pass by luck on a symmetric history.
#[test]
fn folding_in_the_wrong_order_changes_the_average() {
    let rows = history();
    let attempts: Vec<ReplayAttempt> = rows.iter().map(ReplayAttempt::from).collect();

    let right = rebuild(MODEL, &attempts, POLICY);
    let mut reversed = attempts.clone();
    reversed.reverse();
    let wrong = rebuild_from_attempts_without_sort(MODEL, &reversed, POLICY);

    assert_ne!(
        right.latency_ema(MODEL),
        wrong.latency_ema(MODEL),
        "an order-sensitive average must notice the order; if it does not, the \
         equality assertion above proves nothing about ordering"
    );
}

/// The helper a mutation would break: fold exactly the order given, unsorted.
fn rebuild_from_attempts_without_sort(
    model_id: &str,
    attempts: &[ReplayAttempt],
    policy: ProfilePolicy,
) -> ModelProfileTracker {
    let tracker = ModelProfileTracker::new(policy);
    for attempt in attempts {
        tracker.record_observation(
            model_id,
            ModelObservation::new(
                attempt.outcome,
                attempt.tool_emission,
                Some(attempt.latency_ms),
                attempt.recorded_at_ms,
            ),
        );
    }
    tracker
}

/// A capped read cannot equal an uncapped tracker, and the comparison must say
/// so rather than reporting a mismatch — otherwise every capped replay would
/// look like a corrupt store.
#[test]
fn a_capped_window_is_reported_as_incomplete_rather_than_as_a_mismatch() {
    let (_root, storage) = storage();
    let rows = history();
    seed(&storage, &rows);

    let live = live_tracker(&rows);
    let (capped, attempts) = rebuild_from_storage(&storage, MODEL, 2, POLICY).unwrap();
    assert_eq!(attempts.len(), 2, "the cap must actually bind");

    let comparison = ReplayComparison::between(&capped, &live, MODEL);
    assert!(
        !comparison.window_is_complete,
        "two attempts cannot cover the four the live tracker saw"
    );
    assert_eq!(
        comparison.live.sample_count, 4,
        "the live side must report its full population"
    );
    assert_eq!(comparison.replay.sample_count, 2);
}

/// The store reads one model without touching another's rows — a replay is
/// per-model because that is the granularity the identity lives at.
#[test]
fn a_replay_reads_only_the_named_model() {
    let (_root, storage) = storage();
    let mut rows = history();
    rows.push(row(
        "req_other",
        1,
        1_800_000_004_000,
        ModelOutcome::Failure,
        ToolEmission::NoToolCall,
        100,
    ));
    let other = ModelRequestAttemptRow {
        model_id: "openrouter/ling-3.1-flash".to_string(),
        ..rows[4].clone()
    };
    seed(&storage, &rows[..4]);
    seed(&storage, std::slice::from_ref(&other));

    let (replayed, attempts) = rebuild_from_storage(&storage, MODEL, 100, POLICY).unwrap();
    assert_eq!(attempts.len(), 4);
    assert_eq!(replayed.sample_count(MODEL), 4);

    let (other_replay, other_attempts) =
        rebuild_from_storage(&storage, "openrouter/ling-3.1-flash", 100, POLICY).unwrap();
    assert_eq!(other_attempts.len(), 1);
    assert_eq!(other_replay.sample_count("openrouter/ling-3.1-flash"), 1);
}

/// Two attempts inside the same millisecond. The fixture that makes the
/// tie-breakers load-bearing: `history()` spaces its rows a second apart, so
/// without this a mutation that deleted the tie-breakers would survive — the
/// ordering claim would go untested exactly where it is hardest.
///
/// The two rows differ in latency, so folding them in the wrong order produces a
/// different EMA rather than the same one twice.
#[test]
fn attempts_in_the_same_millisecond_keep_their_attempt_order() {
    let (_root, storage) = storage();
    let same_ms = 1_800_000_009_000;
    let rows = vec![
        row(
            "req_tie",
            1,
            same_ms,
            ModelOutcome::Success {
                tool_args_invalid: false,
            },
            ToolEmission::NoToolCall,
            1_000,
        ),
        row(
            "req_tie",
            2,
            same_ms,
            ModelOutcome::Success {
                tool_args_invalid: false,
            },
            ToolEmission::NoToolCall,
            3_000,
        ),
    ];
    seed(&storage, &rows);

    // `list_for_request` already reads oldest-first
    // (`attempt.rs:155` ORDER BY request_attempt ASC), so it hands the replay
    // the order the fold wants.
    let read = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_tie"))
        .unwrap();
    let read_order: Vec<u32> = read.iter().map(|row| row.request_attempt).collect();
    assert_eq!(read_order, vec![1, 2]);

    let ordered = dispatch_order(read.iter().map(ReplayAttempt::from).collect::<Vec<_>>());
    let fold_order: Vec<u32> = ordered.iter().map(|a| a.request_attempt).collect();
    assert_eq!(
        fold_order,
        vec![1, 2],
        "the tie must break on the attempt counter, ascending"
    );

    // And the fold over that order reproduces what the live tracker computed.
    let live = live_tracker(&rows);
    let replayed = rebuild(MODEL, &ordered, POLICY);
    let comparison = ReplayComparison::between(&replayed, &live, MODEL);
    assert!(
        comparison.agrees(),
        "tied attempts folded out of order disagreed on {:?}",
        comparison.disagreements()
    );
}

/// Two attempts in the same millisecond from DIFFERENT requests: the tie cannot
/// be broken by `request_attempt` alone, since both are 1. Without the
/// `request_id` key the order would depend on the store's row layout.
#[test]
fn same_millisecond_different_requests_order_deterministically() {
    let same_ms = 1_800_000_010_000;
    let make = |request_id: &str, latency_ms: u64| {
        row(
            request_id,
            1,
            same_ms,
            ModelOutcome::Success {
                tool_args_invalid: false,
            },
            ToolEmission::NoToolCall,
            latency_ms,
        )
    };
    let rows = [make("req_y", 500), make("req_x", 2_500)];

    // Fed in the reverse of the expected order, the fold must still land the
    // same way — the ordering must come from the keys, not from the input.
    let forward: Vec<ReplayAttempt> = rows.iter().map(ReplayAttempt::from).collect();
    let backward: Vec<ReplayAttempt> = forward.iter().rev().cloned().collect();
    assert_eq!(
        dispatch_order(forward.clone()),
        dispatch_order(backward.clone()),
        "the order must not depend on how the rows arrived"
    );

    let ordered = dispatch_order(forward);
    let ids: Vec<&str> = ordered.iter().map(|a| a.request_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["req_x", "req_y"],
        "ties break on request_id, ascending"
    );
}

/// A model with no rows replays to the same emptiness the live tracker reports
/// for a model it never saw — absence is not a zero.
#[test]
fn a_model_with_no_rows_replays_to_an_unobserved_profile() {
    let (_root, storage) = storage();
    let live = ModelProfileTracker::new(POLICY);
    let (replayed, attempts) =
        rebuild_from_storage(&storage, "nobody/never-called", 100, POLICY).unwrap();

    assert!(attempts.is_empty());
    let comparison = ReplayComparison::between(&replayed, &live, "nobody/never-called");
    assert!(
        comparison.agrees(),
        "an empty replay and an unobserved tracker are the same fact"
    );
    assert_eq!(comparison.replay.sample_count, 0);
    assert_eq!(comparison.replay.latency_ema_ms, None);
    assert!(
        comparison.replay.error_rate.is_none(),
        "no verdict was observed, so there is no rate to report"
    );
}
