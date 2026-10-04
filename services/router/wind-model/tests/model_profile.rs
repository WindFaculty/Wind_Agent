//! P3.3/P3.4/P3.5 per-model regression profile tests.
//!
//! The property under test throughout is that an unmeasured quantity is never
//! rendered as a measured zero. These are deterministic pure-state tests: no
//! provider, no network, no clock — every `record` passes an explicit `now_ms`,
//! the same discipline [`wind_model::routing::health`] uses.

use std::sync::Arc;
use wind_model::routing::model_profile::{
    InMemoryProfileStore, ModelOutcome, ModelProfileTracker, ProfilePolicy, ProfileSnapshot,
    ProfileStore,
};

const MODEL: &str = "kira/deepseek-v4-flash-free";
const OTHER: &str = "kira/glm-5.3-free";

fn tracker() -> ModelProfileTracker {
    ModelProfileTracker::new(ProfilePolicy::default())
}

fn ok() -> ModelOutcome {
    ModelOutcome::Success {
        tool_args_invalid: false,
    }
}

fn bad_args() -> ModelOutcome {
    ModelOutcome::Success {
        tool_args_invalid: true,
    }
}

/// P3.5: a model that was never called reads `None` on every rate, not `0`.
#[test]
fn unseen_model_reads_none_not_zero() {
    let tracker = tracker();

    assert_eq!(tracker.latency_ema(MODEL), None);
    assert_eq!(tracker.error_rate_ema(MODEL), None);
    assert_eq!(tracker.invalid_tool_arg_rate(MODEL), None);
    assert_eq!(tracker.sample_count(MODEL), 0);
    assert_eq!(tracker.snapshot(MODEL), None);

    // An unknown model is indistinguishable from a model whose every number
    // happens to be zero only because nothing was measured. There is no API
    // that returns `Some(0.0)` before a sample exists.
    assert!(tracker.snapshots().is_empty());
}

/// P3.5: one request is the only sample, and it reads back exactly.
#[test]
fn single_request_is_the_whole_sample() {
    let tracker = tracker();

    assert!(tracker.record(MODEL, ok(), Some(250), 1_000));

    assert_eq!(tracker.sample_count(MODEL), 1);
    // A lone sample seeds the average; it is not alpha-weighted against a zero.
    assert_eq!(tracker.latency_ema(MODEL), Some(250.0));
    // Measured zero, not missing: one success is a real 0% error rate.
    assert_eq!(tracker.error_rate_ema(MODEL), Some(0.0));
    // One call reached tool emission and its arguments were fine.
    assert_eq!(tracker.invalid_tool_arg_rate(MODEL), Some(0.0));

    // Only the first call announces a new profile.
    assert!(!tracker.record(MODEL, ok(), Some(250), 2_000));
}

/// P3.5: one failed request is `Some(1.0)`, distinguishable from no request.
#[test]
fn single_failure_is_one_not_absent() {
    let tracker = tracker();

    tracker.record(MODEL, ModelOutcome::Failure, Some(40), 1_000);

    assert_eq!(tracker.error_rate_ema(MODEL), Some(1.0));
    assert_eq!(tracker.latency_ema(MODEL), Some(40.0));
    // A failure emitted no tool arguments, so this rate has no denominator yet.
    assert_eq!(tracker.invalid_tool_arg_rate(MODEL), None);
}

/// P3.3: the average follows `alpha * sample + (1 - alpha) * previous`.
#[test]
fn ema_follows_the_configured_alpha() {
    let tracker = ModelProfileTracker::new(ProfilePolicy { alpha: 0.5 });

    tracker.record(MODEL, ok(), Some(100), 1_000);
    tracker.record(MODEL, ok(), Some(200), 2_000);

    // 0.5 * 200 + 0.5 * 100 = 150
    assert_eq!(tracker.latency_ema(MODEL), Some(150.0));

    let responsive = ModelProfileTracker::new(ProfilePolicy { alpha: 1.0 });
    responsive.record(MODEL, ok(), Some(100), 1_000);
    responsive.record(MODEL, ok(), Some(200), 2_000);
    // alpha = 1 means the newest sample is the whole average.
    assert_eq!(responsive.latency_ema(MODEL), Some(200.0));

    // A different alpha must actually change the result — the factor is read
    // from config, not baked into the accumulator.
    let sluggish = ModelProfileTracker::new(ProfilePolicy { alpha: 0.1 });
    sluggish.record(MODEL, ok(), Some(100), 1_000);
    sluggish.record(MODEL, ok(), Some(200), 2_000);
    // 0.1 * 200 + 0.9 * 100 = 110
    assert_eq!(sluggish.latency_ema(MODEL), Some(110.0));
}

/// P3.3: alpha is not silently ignored when misconfigured.
#[test]
fn unusable_alpha_fails_closed_to_the_documented_fallback() {
    // Non-positive or non-finite alpha would freeze the average or make it
    // NaN, so it is discarded for the documented fallback.
    for bad in [0.0, -0.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let policy = ProfilePolicy { alpha: bad };
        assert_eq!(
            policy.effective_alpha(),
            ProfilePolicy::FALLBACK_ALPHA,
            "alpha {bad} must fall back rather than freeze or NaN the average"
        );
    }

    // An over-large alpha degrades to no smoothing (1.0), which is a valid
    // reading, rather than to heavy smoothing the caller did not ask for.
    assert_eq!(
        ProfilePolicy { alpha: 2.0 }.effective_alpha(),
        1.0,
        "alpha above 1 must clamp to no smoothing, not silently over-smooth"
    );

    let tracker = ModelProfileTracker::new(ProfilePolicy { alpha: f64::NAN });
    tracker.record(MODEL, ok(), Some(120), 1_000);
    tracker.record(MODEL, ok(), Some(120), 2_000);
    let latency = tracker.latency_ema(MODEL).expect("sample was recorded");
    assert!(
        latency.is_finite(),
        "a bad alpha must not poison the average"
    );
}

/// P3.5: an unmeasured latency is not a zero-millisecond latency.
#[test]
fn unmeasured_latency_never_becomes_zero() {
    let tracker = tracker();

    tracker.record(MODEL, ok(), None, 1_000);
    tracker.record(MODEL, ModelOutcome::Failure, None, 2_000);
    tracker.record(MODEL, ok(), None, 3_000);

    // Verdicts were produced, so the error rate is measured...
    assert_eq!(tracker.sample_count(MODEL), 3);
    assert!(tracker.error_rate_ema(MODEL).is_some());
    // ...but not one call carried a latency, so the latency rate stays absent
    // instead of reading as a suspiciously fast 0 ms.
    assert_eq!(tracker.latency_ema(MODEL), None);
    assert_eq!(tracker.latency_sample_count(MODEL), 0);

    // The first real measurement then reads back exactly, with no contamination
    // from the unmeasured calls.
    tracker.record(MODEL, ok(), Some(500), 4_000);
    assert_eq!(tracker.latency_ema(MODEL), Some(500.0));
    assert_eq!(tracker.latency_sample_count(MODEL), 1);
}

/// P3.4: only a malformed-argument rejection counts; other denials must not.
#[test]
fn only_malformed_arguments_feed_the_tool_arg_rate() {
    let tracker = tracker();

    // Four delivered responses that reached tool emission. One had arguments
    // the tool runtime rejected as malformed.
    tracker.record(MODEL, ok(), Some(100), 1_000);
    tracker.record(MODEL, bad_args(), Some(100), 2_000);
    tracker.record(MODEL, ok(), Some(100), 3_000);
    tracker.record(MODEL, ok(), Some(100), 4_000);

    assert_eq!(tracker.invalid_tool_arg_rate(MODEL), Some(0.25));
    assert_eq!(tracker.sample_count(MODEL), 4);
    // A malformed argument is a delivered response, so it is not an error.
    assert_eq!(tracker.error_rate_ema(MODEL), Some(0.0));

    // The rejections that are NOT argument faults — policy denial, sandbox
    // unavailable, missing file, timeout. The tracker sees them only as
    // `Failure`, and none of them may leak into the argument rate.
    for step in 0..8u64 {
        tracker.record(MODEL, ModelOutcome::Failure, Some(50), 5_000 + step);
    }

    // The rate is unchanged: same 1-in-4 numerator over the same denominator.
    assert_eq!(tracker.invalid_tool_arg_rate(MODEL), Some(0.25));
    // They did move the error rate, which is where they belong.
    assert_eq!(tracker.sample_count(MODEL), 12);
    assert!(tracker.error_rate_ema(MODEL).expect("samples exist") > 0.0);
}

/// P3.5/P3.4: a model whose calls all failed still has no tool-argument rate.
#[test]
fn failures_alone_never_populate_the_tool_arg_denominator() {
    let tracker = tracker();

    for i in 0..5 {
        tracker.record(MODEL, ModelOutcome::Failure, Some(30), 1_000 + i);
    }

    assert_eq!(tracker.sample_count(MODEL), 5);
    assert_eq!(tracker.error_rate_ema(MODEL), Some(1.0));
    // Not `Some(0.0)`: five failures is not evidence of zero malformed arguments.
    assert_eq!(tracker.invalid_tool_arg_rate(MODEL), None);
}

/// Profiles are keyed by model id, not by provider or credential.
#[test]
fn keys_are_per_model_and_never_shared() {
    let tracker = tracker();

    tracker.record(MODEL, ok(), Some(100), 1_000);
    tracker.record(OTHER, ModelOutcome::Failure, Some(900), 1_000);

    assert_eq!(tracker.sample_count(MODEL), 1);
    assert_eq!(tracker.sample_count(OTHER), 1);
    assert_eq!(tracker.error_rate_ema(MODEL), Some(0.0));
    assert_eq!(tracker.error_rate_ema(OTHER), Some(1.0));
    assert_eq!(tracker.latency_ema(MODEL), Some(100.0));
    assert_eq!(tracker.latency_ema(OTHER), Some(900.0));
    assert_eq!(tracker.invalid_tool_arg_rate(OTHER), None);

    assert_eq!(tracker.snapshots().len(), 2);
    let ids: Vec<String> = tracker
        .snapshots()
        .into_iter()
        .map(|snapshot| snapshot.model_id)
        .collect();
    assert_eq!(ids, vec![MODEL.to_string(), OTHER.to_string()]);
}

/// The snapshot must preserve the `None`/`0.0` boundary on the way to storage.
#[test]
fn snapshot_keeps_none_and_zero_distinct_through_serde() {
    let tracker = tracker();

    tracker.record(MODEL, ok(), None, 1_000);
    let snapshot = tracker.snapshot(MODEL).expect("model was observed");

    assert_eq!(snapshot.sample_count, 1);
    assert_eq!(snapshot.error_rate_ema, Some(0.0));
    assert_eq!(snapshot.invalid_tool_arg_rate, Some(0.0));
    assert_eq!(snapshot.latency_ema, None);
    assert!(!snapshot.is_unmeasured());

    let raw = serde_json::to_string(&snapshot).expect("snapshot serializes");
    assert!(
        raw.contains("\"latency_ema\":null"),
        "unmeasured latency must persist as null, got {raw}"
    );
    assert!(
        raw.contains("\"error_rate_ema\":0.0"),
        "measured zero must persist as 0.0, got {raw}"
    );

    let parsed: ProfileSnapshot = serde_json::from_str(&raw).expect("snapshot parses");
    assert_eq!(parsed, snapshot);
    assert_ne!(parsed.latency_ema, Some(0.0));
}

/// A shared store is what makes smoothing survive a restart.
#[test]
fn shared_store_carries_state_across_tracker_instances() {
    let store: Arc<dyn ProfileStore> = Arc::new(InMemoryProfileStore::new());

    {
        let tracker = ModelProfileTracker::with_store(ProfilePolicy::default(), Arc::clone(&store));
        tracker.record(MODEL, ok(), Some(400), 1_000);
    }
    {
        // A fresh tracker over the same store: a new worker, or a restart.
        // It continues the same average rather than restarting from scratch.
        let tracker = ModelProfileTracker::with_store(ProfilePolicy::default(), store);
        tracker.record(MODEL, ok(), Some(600), 2_000);

        assert_eq!(tracker.sample_count(MODEL), 2);
        // Default alpha 0.2: 0.2 * 600 + 0.8 * 400 = 440.
        assert_eq!(tracker.latency_ema(MODEL), Some(440.0));
    }

    // A store nobody has written to still reports absence, not zero.
    let empty = InMemoryProfileStore::new();
    assert!(empty.load(MODEL).is_none());
}
