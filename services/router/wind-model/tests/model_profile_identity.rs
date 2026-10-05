//! P3.4 identity + sample confidence, and P3.5 explicit tool emission.
//!
//! These tests exist to catch three specific failure modes, none of which is
//! "the code panics":
//!
//! 1. two requests that describe different populations being pooled into one
//!    number that then reads as if it described either of them;
//! 2. a thin sample reading as a confident one;
//! 3. an absence being rendered as a measured zero.
//!
//! Every fixture is built so it can express **both** the true and the false
//! case — a key that never collides proves nothing unless a key that should
//! collide is shown to do so, and an `Option` that is always `None` proves
//! nothing unless a populated one is shown beside it.
//!
//! Deterministic throughout: no provider, no network, no clock. `now_ms` is
//! always passed explicitly.

use std::sync::Arc;

use wind_model::routing::model_profile::{
    ConfidencePolicy, IdentitySnapshot, InMemoryProfileStore, MetricReading, ModelObservation,
    ModelOutcome, ModelProfileTracker, ProfileMetric, ProfilePolicy, ProfileStore, SampleIdentity,
    StatsConfidence, ToolEmission, UNKNOWN_REVISION,
};

const PROVIDER: &str = "openrouter";
const MODEL: &str = "kira/deepseek-v4-flash-free";
const AGENT: &str = "wind-agent/0.1.0";
const TOOL_SCHEMA: &str = "tools/3";

fn tracker() -> ModelProfileTracker {
    ModelProfileTracker::new_with_confidence(ProfilePolicy::default(), ConfidencePolicy::default())
}

fn identity() -> SampleIdentity {
    SampleIdentity::new(PROVIDER, MODEL)
        .with_revision(Some("2026-08-14"))
        .with_endpoint_profile("openrouter/auto")
        .with_agent_version(AGENT)
        .with_tool_schema_version(TOOL_SCHEMA)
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

fn failure() -> ModelOutcome {
    ModelOutcome::Failure
}

/// One call with an explicit emission.
fn observe(
    outcome: ModelOutcome,
    emission: ToolEmission,
    latency: Option<u64>,
    now_ms: u64,
) -> ModelObservation {
    ModelObservation::new(outcome, emission, latency, now_ms)
}

// ---------------------------------------------------------------------------
// P3.4 — identity
// ---------------------------------------------------------------------------

/// The headline property: changing **any one** component splits the record.
///
/// One case per component, each pairing an identity against a near-identical
/// one that differs in exactly that field. If pooling were keyed on `model_id`
/// alone — the state before this change — every one of these pairs would share
/// one record and every assertion below would fail.
#[test]
fn differing_in_any_single_component_splits_the_record() {
    let cases: Vec<(&str, SampleIdentity, SampleIdentity)> = vec![
        (
            "provider",
            identity(),
            SampleIdentity::new("kira", MODEL)
                .with_revision(Some("2026-08-14"))
                .with_endpoint_profile("openrouter/auto")
                .with_agent_version(AGENT)
                .with_tool_schema_version(TOOL_SCHEMA),
        ),
        (
            "model_id",
            identity(),
            SampleIdentity::new(PROVIDER, "kira/glm-5.3-free")
                .with_revision(Some("2026-08-14"))
                .with_endpoint_profile("openrouter/auto")
                .with_agent_version(AGENT)
                .with_tool_schema_version(TOOL_SCHEMA),
        ),
        (
            "model_revision",
            identity(),
            identity().with_revision(Some("2026-09-02")),
        ),
        (
            "revision unknown vs pinned",
            identity(),
            identity().with_revision(None),
        ),
        (
            "endpoint_profile",
            identity(),
            identity().with_endpoint_profile("openrouter/fallback"),
        ),
        (
            "agent_version",
            identity(),
            identity().with_agent_version("wind-agent/0.2.0"),
        ),
        (
            "tool_schema_version",
            identity(),
            identity().with_tool_schema_version("tools/4"),
        ),
        (
            "time_window",
            identity().with_time_window_ms(Some(3_600_000)),
            identity().with_time_window_ms(Some(900_000)),
        ),
        (
            "bounded vs unbounded window",
            identity().with_time_window_ms(Some(3_600_000)),
            identity(),
        ),
    ];

    for (what, left, right) in cases {
        let tracker = tracker();

        // Give the two populations visibly different measurements. If they were
        // pooled, both would read the same number and every assertion here
        // would be vacuous.
        tracker.record_identified(
            &left,
            observe(ok(), ToolEmission::ToolCallEmitted, Some(100), 1_000),
        );
        tracker.record_identified(
            &right,
            observe(failure(), ToolEmission::NoToolCall, Some(900), 1_000),
        );

        assert_ne!(
            left.storage_key(),
            right.storage_key(),
            "a difference in {what} must produce a different storage key"
        );

        let left_rate = tracker
            .error_rate_ema(&left.storage_key())
            .expect("left observed");
        let right_rate = tracker
            .error_rate_ema(&right.storage_key())
            .expect("right observed");
        assert_eq!(left_rate, 0.0, "left population is one clean call");
        assert_eq!(right_rate, 1.0, "right population is one failed call");
        assert_ne!(
            left_rate, right_rate,
            "a difference in {what} must not average into a shared record"
        );

        // Two separate rows, each holding exactly its own single sample.
        assert_eq!(tracker.observed_sample_count(&left.storage_key()), Some(1));
        assert_eq!(tracker.observed_sample_count(&right.storage_key()), Some(1));
    }
}

/// The converse direction: identities that agree in every component **do**
/// pool.
///
/// Without this, a key that simply never collides with anything would satisfy
/// the test above — including a tracker that wrote every call to its own private
/// row and never aggregated at all.
#[test]
fn identities_agreeing_in_every_component_do_pool() {
    let tracker = tracker();

    // Built independently rather than cloned, so this exercises value equality
    // rather than pointer identity.
    let first = identity();
    let second = SampleIdentity::new(PROVIDER, MODEL)
        .with_revision(Some("2026-08-14"))
        .with_endpoint_profile("openrouter/auto")
        .with_agent_version(AGENT)
        .with_tool_schema_version(TOOL_SCHEMA);

    assert_eq!(first, second);
    assert_eq!(first.storage_key(), second.storage_key());

    assert!(tracker.record_identified(
        &first,
        observe(ok(), ToolEmission::ToolCallEmitted, Some(100), 1_000)
    ));
    assert!(
        !tracker.record_identified(
            &second,
            observe(bad_args(), ToolEmission::ToolCallEmitted, Some(200), 2_000)
        ),
        "the second call must continue the existing record, not create one"
    );

    assert_eq!(tracker.observed_sample_count(&first.storage_key()), Some(2));
    assert_eq!(tracker.error_rate_ema(&first.storage_key()), Some(0.0));
    assert_eq!(
        tracker.invalid_tool_arg_rate(&first.storage_key()),
        Some(0.5)
    );

    // Exactly one row for the two observations.
    let snapshots = tracker.identity_snapshots(2_000);
    assert_eq!(snapshots.len(), 1, "two matching identities, one row");
}

/// A missing revision is recorded as [`UNKNOWN_REVISION`], never inferred.
///
/// The fixture runs both ways: a reported revision is kept, and an unreported
/// one is `UNKNOWN`. A tracker that guessed — say, by parsing a date out of the
/// model id, or by copying the previous record's pin — would fail the second
/// half.
#[test]
fn missing_revision_is_recorded_as_unknown_not_guessed() {
    let unpinned = SampleIdentity::new(PROVIDER, "kira/glm-5.3-free");

    assert_eq!(unpinned.model_revision, UNKNOWN_REVISION);
    assert!(unpinned.revision_is_unknown());

    // Explicitly "no revision" and an empty string both land on UNKNOWN — an
    // empty string is not a pin either, and storing it would produce a
    // revision that no provider ever reported.
    assert_eq!(
        SampleIdentity::new(PROVIDER, MODEL)
            .with_revision(None)
            .model_revision,
        UNKNOWN_REVISION
    );
    assert_eq!(
        SampleIdentity::new(PROVIDER, MODEL)
            .with_revision(Some(""))
            .model_revision,
        UNKNOWN_REVISION
    );

    // A reported revision is kept verbatim, so UNKNOWN is not a constant that
    // overwrites real data.
    assert_eq!(identity().model_revision, "2026-08-14");
    assert!(!identity().revision_is_unknown());

    // Two revisions of the same model stay separate rows, which is the point
    // of recording the revision at all.
    let tracker = tracker();
    tracker.record_identified(
        &identity().with_revision(None),
        observe(ok(), ToolEmission::ToolCallEmitted, Some(100), 1_000),
    );
    tracker.record_identified(
        &identity().with_revision(Some("2026-08-14")),
        observe(failure(), ToolEmission::NoToolCall, Some(100), 1_000),
    );

    let snapshots = tracker.identity_snapshots(1_000);
    assert_eq!(snapshots.len(), 2);
    assert_eq!(
        snapshots
            .iter()
            .filter(|snapshot| snapshot.revision_is_unknown())
            .count(),
        1,
        "exactly one of the two rows carries the UNKNOWN revision"
    );
}

/// The encoded key must round-trip exactly, including values that contain the
/// separator.
///
/// A key that merely encodes is not enough: the store is the only place the
/// identity lives, so a lossy encoding would decode into a *different*
/// identity that shares a key with the real one.
#[test]
fn storage_key_round_trips_including_separator_bearing_values() {
    let nasty = SampleIdentity::new("pro|vider", "mo\\del")
        .with_revision(Some("rev|1\\2"))
        .with_endpoint_profile("end|point")
        .with_agent_version("wind\\agent|1.0")
        .with_tool_schema_version("tools|3\\4")
        .with_time_window_ms(Some(3_600_000));

    let key = nasty.storage_key();
    assert_eq!(
        SampleIdentity::from_storage_key(&key),
        Some(nasty.clone()),
        "an identity containing the separator must survive a round trip"
    );

    // A provider literally named `a\\b` must not decode to `a\b`, which would
    // put it on a different provider's key.
    let backslashes = SampleIdentity::new("a\\\\b", MODEL);
    assert_eq!(
        SampleIdentity::from_storage_key(&backslashes.storage_key()),
        Some(backslashes)
    );

    // Unbounded and bounded windows are distinct and both survive.
    let unbounded = SampleIdentity::new(PROVIDER, MODEL);
    assert_eq!(unbounded.time_window_ms, None);
    assert_eq!(
        SampleIdentity::from_storage_key(&unbounded.storage_key()),
        Some(unbounded)
    );
}

/// A legacy bare `model_id` key is not an identity key, and is never mistaken
/// for one.
#[test]
fn legacy_model_id_keys_are_not_read_as_identities() {
    let tracker = tracker();

    tracker.record(MODEL, ok(), Some(100), 1_000);
    tracker.record_identified(
        &identity(),
        observe(failure(), ToolEmission::NoToolCall, Some(900), 1_000),
    );

    assert_eq!(
        SampleIdentity::from_storage_key(MODEL),
        None,
        "a bare model_id must not decode as an identity"
    );
    // And the two rows do not interfere.
    assert_eq!(tracker.error_rate_ema(MODEL), Some(0.0));
    assert_eq!(tracker.error_rate_ema(&identity().storage_key()), Some(1.0));

    // Only the identity row is reported by the identity listing.
    let identity_rows = tracker.identity_snapshots(1_000);
    assert_eq!(identity_rows.len(), 1);
    assert_eq!(identity_rows[0].identity, identity());
    assert_eq!(
        tracker.snapshots().len(),
        2,
        "both rows are visible on the legacy path"
    );
}

/// A key that is not exactly seven well-formed components is rejected rather
/// than partially decoded.
///
/// A partially decoded identity would merge into a population nobody meant to
/// merge.
#[test]
fn malformed_identity_keys_are_rejected_not_partially_decoded() {
    // A bounded-window identity, so the key actually carries a numeric window
    // for the corruption case below to bite into.
    let bounded = identity().with_time_window_ms(Some(3_600_000));
    let key = bounded.storage_key();
    assert!(
        key.ends_with("|3600000"),
        "fixture must carry a numeric window, got {key}"
    );

    // Truncated.
    let truncated = key.rsplit_once('|').expect("key has components").0;
    assert_eq!(SampleIdentity::from_storage_key(truncated), None);

    // Extra component.
    let extended = format!("{key}|extra");
    assert_eq!(SampleIdentity::from_storage_key(&extended), None);

    // Corrupted window: rejected outright, not coerced to "unbounded", which
    // would silently merge two observation buckets.
    let corrupted = key.replace("3600000", "not-a-number");
    assert_eq!(SampleIdentity::from_storage_key(&corrupted), None);

    // Empty key.
    assert_eq!(SampleIdentity::from_storage_key(""), None);

    // And the untouched key still decodes, so the rejections above are the
    // corruption being caught rather than the decoder refusing everything.
    assert_eq!(SampleIdentity::from_storage_key(&key), Some(bounded));
}

// ---------------------------------------------------------------------------
// P3.4 — sample confidence
// ---------------------------------------------------------------------------

/// A thin sample reads [`StatsConfidence::Low`] and defers to the conservative
/// bound.
///
/// Both directions of the fixture are exercised: below the floor the reading is
/// withheld, and past the high floor it is released. A tracker that always
/// returned `Some(0.0)` — or always returned the measured value — would fail
/// one half or the other.
#[test]
fn low_sample_count_reads_low_and_defers_to_the_conservative_bound() {
    let policy = ConfidencePolicy {
        min_samples_low: 5,
        min_samples_high: 20,
        stale_after_ms: 3_600_000,
        pessimistic_latency_ms: 60_000,
    };
    let tracker = ModelProfileTracker::new_with_confidence(ProfilePolicy::default(), policy);

    // Two samples: below the floor.
    for i in 0..2u64 {
        tracker.record_identified(
            &identity(),
            observe(failure(), ToolEmission::NoToolCall, Some(50), 1_000 + i),
        );
    }

    let reading = tracker.identity_reading(&identity(), 2_000, ProfileMetric::ErrorRate);
    assert_eq!(reading.samples, 2);
    assert_eq!(reading.confidence, StatsConfidence::Low);
    assert_eq!(
        reading.trusted_value(),
        None,
        "a thin sample must not be handed out as a trusted value"
    );
    // The value itself is real and still readable — confidence gates trust, not
    // the ability to look.
    assert_eq!(reading.value, Some(1.0));
    // Conservative: assume the worst observed case, not the measured one.
    assert_eq!(reading.conservative, Some(1.0));
    assert_eq!(reading.decision_value(), Some(1.0));

    // Mid band.
    for i in 0..3u64 {
        tracker.record_identified(
            &identity(),
            observe(failure(), ToolEmission::NoToolCall, Some(50), 10_000 + i),
        );
    }
    let medium = tracker.identity_reading(&identity(), 20_000, ProfileMetric::ErrorRate);
    assert_eq!(medium.samples, 5);
    assert_eq!(medium.confidence, StatsConfidence::Medium);
    assert_eq!(medium.trusted_value(), None);

    // Past the high floor, on a fresh record.
    for i in 0..15u64 {
        tracker.record_identified(
            &identity(),
            observe(ok(), ToolEmission::NoToolCall, Some(50), 100_000 + i),
        );
    }
    let high = tracker.identity_reading(&identity(), 200_000, ProfileMetric::ErrorRate);
    assert_eq!(high.samples, 20);
    assert_eq!(high.confidence, StatsConfidence::High);
    assert!(!high.stale);
    assert_eq!(high.trusted_value(), high.value);
}

/// The floors and the staleness bound come from config, not from the code.
///
/// The same twenty observations under two different policies must produce
/// different grades. A hard-coded threshold would give the same answer for both
/// and this test would be measuring nothing.
#[test]
fn confidence_thresholds_come_from_config_not_from_the_code() {
    let strict = ConfidencePolicy {
        min_samples_low: 100,
        min_samples_high: 200,
        stale_after_ms: 60_000,
        pessimistic_latency_ms: 90_000,
    };
    let lenient = ConfidencePolicy {
        min_samples_low: 2,
        min_samples_high: 4,
        stale_after_ms: 3_600_000,
        pessimistic_latency_ms: 1_000,
    };

    let run = |policy: ConfidencePolicy, now_ms: u64| {
        let tracker = ModelProfileTracker::new_with_confidence(ProfilePolicy::default(), policy);
        for i in 0..6u64 {
            tracker.record_identified(
                &identity(),
                observe(ok(), ToolEmission::NoToolCall, Some(10), 1_000 + i),
            );
        }
        tracker.identity_reading(&identity(), now_ms, ProfileMetric::Latency)
    };

    let strict_reading = run(strict, 1_006);
    let lenient_reading = run(lenient, 1_006);

    assert_eq!(strict_reading.confidence, StatsConfidence::Low);
    assert_eq!(lenient_reading.confidence, StatsConfidence::High);
    // Same observations, different configured floor, different grade.
    assert_eq!(strict_reading.samples, lenient_reading.samples);
    assert_ne!(strict_reading.confidence, lenient_reading.confidence);

    // The pessimistic latency is configured too: 90_000 vs 1_000.
    assert_eq!(strict_reading.conservative, Some(90_000.0));
    assert_eq!(lenient_reading.conservative, Some(1_000.0));

    // And the staleness bound is configured: at now = 1_006 + 120_000 the strict
    // policy's 60 s bound has expired while the lenient policy's hour has not.
    assert!(run(strict, 121_006).stale);
    assert!(!run(lenient, 121_006).stale);
}

/// A stale record keeps its value but never its grade.
///
/// This is the direction a large-`n` implementation gets wrong: enough samples
/// describes the past, not the model as it is now.
#[test]
fn a_stale_record_never_reads_high_however_large_its_sample_count() {
    let policy = ConfidencePolicy {
        min_samples_low: 2,
        min_samples_high: 3,
        stale_after_ms: 10_000,
        pessimistic_latency_ms: 60_000,
    };
    let tracker = ModelProfileTracker::new_with_confidence(ProfilePolicy::default(), policy);

    for i in 0..50u64 {
        tracker.record_identified(
            &identity(),
            observe(ok(), ToolEmission::NoToolCall, Some(10), 1_000 + i),
        );
    }

    let fresh = tracker.identity_reading(&identity(), 1_049, ProfileMetric::ErrorRate);
    assert_eq!(fresh.samples, 50);
    assert_eq!(fresh.confidence, StatsConfidence::High);
    assert!(!fresh.stale);

    let stale = tracker.identity_reading(&identity(), 1_050 + 20_000, ProfileMetric::ErrorRate);
    assert!(stale.stale);
    assert_eq!(stale.confidence, StatsConfidence::Low);
    assert_eq!(stale.samples, 50, "staleness does not erase the count");
    // The value survives — it is still what was measured — but it is no longer
    // something to act on.
    assert_eq!(stale.value, Some(0.0));
    assert_eq!(stale.trusted_value(), None);
    assert_eq!(stale.decision_value(), Some(1.0));
}

/// **The central absence test**: an unobserved key reads `None` everywhere, and
/// is never coerced into a zero.
///
/// The fixture is two-directional — the same readers are asked about a key that
/// was never observed and about one that *was*, so a tracker that answered `0`
/// for both would fail the second half of the test.
#[test]
fn an_unobserved_key_reads_none_everywhere_and_is_never_coerced_to_zero() {
    let tracker = tracker();
    let ghost = SampleIdentity::new("nobody", "never-called");

    let unobserved = MetricReading::unobserved();
    for metric in [
        ProfileMetric::Latency,
        ProfileMetric::ErrorRate,
        ProfileMetric::InvalidToolArgRate,
    ] {
        let reading = tracker.identity_reading(&ghost, 1_000, metric);
        assert_eq!(reading, unobserved, "{metric:?} must read as unobserved");
        assert_eq!(reading.value, None, "{metric:?} value must stay absent");
        assert_eq!(
            reading.conservative, None,
            "{metric:?} must not invent a conservative bound out of nothing"
        );
        assert_eq!(reading.decision_value(), None);
        assert_eq!(reading.trusted_value(), None);
        assert_eq!(reading.samples, 0);
    }

    assert_eq!(tracker.identity_snapshot(&ghost, 1_000), None);
    assert_eq!(
        tracker.observed_sample_count(&ghost.storage_key()),
        None,
        "a key the store never held must not report a zero sample count"
    );
    assert_eq!(tracker.latency_ema(&ghost.storage_key()), None);
    assert_eq!(tracker.error_rate_ema(&ghost.storage_key()), None);
    assert_eq!(tracker.invalid_tool_arg_rate(&ghost.storage_key()), None);

    // The other direction: a key that WAS observed with one clean call and no
    // latency measurement. Here the error rate is a real measured zero and the
    // latency really is absent — the two must not collapse into each other.
    tracker.record_identified(
        &identity(),
        observe(ok(), ToolEmission::ToolCallEmitted, None, 1_000),
    );
    let error = tracker.identity_reading(&identity(), 1_000, ProfileMetric::ErrorRate);
    assert_eq!(error.value, Some(0.0), "a measured zero is not an absence");
    assert_eq!(error.samples, 1);
    assert_eq!(
        error.conservative,
        Some(1.0),
        "a real sample still earns a conservative bound"
    );

    let latency = tracker.identity_reading(&identity(), 1_000, ProfileMetric::Latency);
    assert_eq!(latency.value, None, "no call carried a latency measurement");
    assert_eq!(latency.samples, 0);
    assert_eq!(
        latency.conservative, None,
        "zero latency samples means nothing to be pessimistic about"
    );
}

/// The overall grade is the worst of the three metrics.
///
/// A thousand clean latency samples must not speak for three tool-argument
/// samples: the record as a whole is only as characterized as its thinnest
/// metric.
#[test]
fn overall_confidence_is_the_worst_of_the_three_metrics() {
    let tracker = tracker();

    // Fifty well-instrumented calls: latency and error-rate both clear the
    // default high floor of 20.
    for i in 0..50u64 {
        tracker.record_identified(
            &identity(),
            observe(ok(), ToolEmission::NoToolCall, Some(10), 1_000 + i),
        );
    }
    // Two emissions whose arguments were malformed. This is the whole
    // tool-argument population, so the tool metric is thin even though the
    // other two are not.
    for i in 0..2u64 {
        tracker.record_identified(
            &identity(),
            observe(
                bad_args(),
                ToolEmission::ToolCallEmitted,
                Some(10),
                2_000 + i,
            ),
        );
    }

    let snapshot: IdentitySnapshot = tracker
        .identity_snapshot(&identity(), 2_001)
        .expect("identity was observed");

    assert_eq!(snapshot.latency.samples, 52);
    assert_eq!(snapshot.latency.confidence, StatsConfidence::High);
    assert_eq!(snapshot.error_rate.samples, 52);
    assert_eq!(snapshot.error_rate.confidence, StatsConfidence::High);

    assert_eq!(
        snapshot.invalid_tool_arg_rate.samples, 2,
        "only the two emissions are eligible"
    );
    assert_eq!(
        snapshot.invalid_tool_arg_rate.confidence,
        StatsConfidence::Low
    );
    assert_eq!(snapshot.invalid_tool_arg_rate.value, Some(1.0));

    assert_eq!(
        snapshot.overall_confidence,
        StatsConfidence::Low,
        "fifty-two latency samples must not speak for two tool-argument samples"
    );
    assert_eq!(snapshot.sample_count, 52);
    assert_eq!(snapshot.identity, identity());
    assert_eq!(snapshot.invalid_tool_arg_rate.conservative, Some(1.0));
}

/// A config whose high floor sits below its low floor stays pessimistic rather
/// than promoting a small sample.
#[test]
fn an_inverted_threshold_config_fails_closed() {
    let policy = ConfidencePolicy {
        min_samples_low: 10,
        min_samples_high: 3,
        stale_after_ms: 1_000,
        pessimistic_latency_ms: 5_000,
    };

    // The high floor is lifted to the low one. Taken literally, `min_samples_high:
    // 3` would have graded a 3-sample reading `High`, which is the unsafe
    // direction: it would hand out a trusted number from almost no evidence.
    assert_eq!(policy.effective_min_samples_high(), 10);
    assert_eq!(
        policy.level(3),
        StatsConfidence::Low,
        "the inverted high floor must not promote a 3-sample reading"
    );
    assert_eq!(policy.level(9), StatsConfidence::Low);

    // With the floors collapsed the Medium band is empty: clearing the low floor
    // clears both. Documented rather than papered over.
    assert_eq!(policy.level(10), StatsConfidence::High);
    assert_eq!(policy.level(50), StatsConfidence::High);
}

// ---------------------------------------------------------------------------
// P3.5 — tool-argument denominator
// ---------------------------------------------------------------------------

/// The five-arm canary P3.5 asks for, with the exact denominators.
///
/// Both the arms that count and the arms that do not are asserted, so a tracker
/// that incremented on everything, or on nothing, fails.
#[test]
fn the_five_canary_arms_land_in_the_right_place() {
    let tracker = tracker();
    let key = identity().storage_key();

    // 1. no-tool response: delivered, but nothing to validate.
    tracker.record_observation(
        &key,
        observe(ok(), ToolEmission::NoToolCall, Some(10), 1_000),
    );
    assert_eq!(tracker.tool_call_sample_count(&key), 0);
    assert_eq!(tracker.invalid_tool_arg_rate(&key), None);
    assert_eq!(tracker.sample_count(&key), 1, "but it is still a verdict");

    // 2. success with a well-formed tool call: denominator only.
    tracker.record_observation(
        &key,
        observe(ok(), ToolEmission::ToolCallEmitted, Some(10), 2_000),
    );
    assert_eq!(tracker.tool_call_sample_count(&key), 1);
    assert_eq!(tracker.invalid_tool_arg_rate(&key), Some(0.0));

    // 3. malformed arguments: denominator and numerator.
    tracker.record_observation(
        &key,
        observe(bad_args(), ToolEmission::ToolCallEmitted, Some(10), 3_000),
    );
    assert_eq!(tracker.tool_call_sample_count(&key), 2);
    assert_eq!(tracker.invalid_tool_arg_rate(&key), Some(0.5));

    // 4. policy denial: a real emission the runtime judged, so it belongs in
    //    the denominator, but never in the numerator.
    for i in 0..3u64 {
        tracker.record_observation(
            &key,
            observe(
                failure(),
                ToolEmission::ToolCallEmitted,
                Some(10),
                4_000 + i,
            ),
        );
    }
    assert_eq!(tracker.tool_call_sample_count(&key), 5);
    assert_eq!(
        tracker.invalid_tool_arg_rate(&key),
        Some(0.2),
        "1 malformed out of 5 emissions — a policy denial must never enter the numerator"
    );

    // 5. call that failed before any response: neither counter.
    tracker.record_observation(
        &key,
        observe(failure(), ToolEmission::NoToolCall, Some(10), 5_000),
    );
    assert_eq!(tracker.tool_call_sample_count(&key), 5);
    assert_eq!(tracker.invalid_tool_arg_rate(&key), Some(0.2));
    assert_eq!(tracker.sample_count(&key), 7);

    // The numerator never overtakes the denominator, so the rate stays <= 1.0.
    assert!(tracker.invalid_tool_arg_rate(&key).expect("measured") <= 1.0);
}

/// The defect P3.5 names: a response that emitted nothing must not dilute the
/// rate.
///
/// Before the explicit-emission API, ten no-tool responses pushed a perfect
/// model's only malformed call from 1.0 down to 1/11 — a model that had been
/// caught red-handed reading as nearly flawless because the agent mostly did not
/// ask it for tools.
#[test]
fn no_tool_responses_do_not_dilute_the_invalid_argument_rate() {
    let tracker = tracker();
    let key = identity().storage_key();

    tracker.record_observation(
        &key,
        observe(bad_args(), ToolEmission::ToolCallEmitted, Some(10), 1_000),
    );
    assert_eq!(tracker.invalid_tool_arg_rate(&key), Some(1.0));

    for i in 0..10u64 {
        tracker.record_observation(
            &key,
            observe(ok(), ToolEmission::NoToolCall, Some(10), 2_000 + i),
        );
    }

    assert_eq!(
        tracker.tool_call_sample_count(&key),
        1,
        "prose answers are not eligible emissions"
    );
    assert_eq!(
        tracker.invalid_tool_arg_rate(&key),
        Some(1.0),
        "ten irrelevant responses must not dilute a measured 100% failure"
    );
    // The response count still grew: this is about the tool denominator, not
    // about discarding observations.
    assert_eq!(tracker.sample_count(&key), 11);
}

/// The legacy entry point still infers emission; the new one does not.
///
/// Both are exercised on identical outcomes, so the difference is the emission
/// fact and nothing else.
#[test]
fn emission_is_explicit_on_the_new_path_and_only_inferred_on_the_legacy_one() {
    let legacy = tracker();
    legacy.record(MODEL, ok(), Some(10), 1_000);
    assert_eq!(
        legacy.tool_call_sample_count(MODEL),
        1,
        "the legacy signature carries no emission fact and keeps its old meaning"
    );

    let explicit = tracker();
    explicit.record_identified(
        &identity(),
        observe(ok(), ToolEmission::NoToolCall, Some(10), 1_000),
    );
    assert_eq!(
        explicit.tool_call_sample_count(&identity().storage_key()),
        0,
        "the observation API must not repeat the inference P3.5 calls a defect"
    );
}

/// A caller that contradicts itself — a malformed-argument success with no tool
/// call — cannot push the numerator past the denominator.
#[test]
fn a_self_contradicting_observation_cannot_break_the_rate_bounds() {
    let tracker = tracker();
    let key = identity().storage_key();

    for _ in 0..5 {
        tracker.record_observation(
            &key,
            observe(bad_args(), ToolEmission::NoToolCall, Some(10), 1_000),
        );
    }

    assert_eq!(tracker.tool_call_sample_count(&key), 0);
    assert_eq!(
        tracker.invalid_tool_arg_rate(&key),
        None,
        "a numerator with no denominator stays absent, not 0 and not >1"
    );
    assert_eq!(tracker.sample_count(&key), 5);
}

/// A metric with no denominator stays `None` while one with a denominator of
/// zero observations reports a real zero.
///
/// This is P3.5's "`0` has a denominator, `None` is not coerced to `0`" as two
/// measurable statements about one record.
#[test]
fn a_zero_denominator_and_a_measured_zero_stay_distinguishable() {
    let tracker = tracker();
    let key = identity().storage_key();

    // Ten successful prose answers: verdicts, no emissions.
    for i in 0..10u64 {
        tracker.record_observation(
            &key,
            observe(ok(), ToolEmission::NoToolCall, Some(10), 1_000 + i),
        );
    }

    let tool_args = tracker.identity_reading(&identity(), 2_000, ProfileMetric::InvalidToolArgRate);
    let error = tracker.identity_reading(&identity(), 2_000, ProfileMetric::ErrorRate);

    // Measured zero: ten calls, zero failures.
    assert_eq!(error.value, Some(0.0));
    assert_eq!(error.samples, 10);
    assert_eq!(error.conservative, Some(1.0));

    // Absent: ten calls, none of them eligible for this rate.
    assert_eq!(tool_args.value, None);
    assert_eq!(tool_args.samples, 0);
    assert_eq!(tool_args.conservative, None);

    assert_ne!(
        tool_args.value, error.value,
        "a rate with no denominator must not read like a rate measured at zero"
    );
}

// ---------------------------------------------------------------------------
// Persistence across a restart
// ---------------------------------------------------------------------------

/// Identity records survive a restart through a shared store, and identity is
/// still the key afterwards.
#[test]
fn identity_records_survive_a_restart_through_a_shared_store() {
    let store: Arc<dyn ProfileStore> = Arc::new(InMemoryProfileStore::new());

    {
        let tracker = ModelProfileTracker::with_store_and_confidence(
            ProfilePolicy::default(),
            ConfidencePolicy::default(),
            Arc::clone(&store),
        );
        tracker.record_identified(
            &identity(),
            observe(bad_args(), ToolEmission::ToolCallEmitted, Some(400), 1_000),
        );
    }
    {
        let tracker = ModelProfileTracker::with_store_and_confidence(
            ProfilePolicy::default(),
            ConfidencePolicy::default(),
            store,
        );
        // Same identity, different model id — must NOT be written into the
        // restarted tracker's record for `identity()`.
        tracker.record_identified(
            &identity().with_revision(Some("2026-09-02")),
            observe(ok(), ToolEmission::ToolCallEmitted, Some(600), 2_000),
        );

        assert_eq!(
            tracker.error_rate_ema(&identity().storage_key()),
            Some(0.0),
            "the pre-restart sample is still in the identity's own record"
        );
        assert_eq!(
            tracker.error_rate_ema(&identity().with_revision(Some("2026-09-02")).storage_key()),
            Some(0.0),
            "and the new revision started its own record"
        );
        assert_eq!(tracker.tool_call_sample_count(&identity().storage_key()), 1);
        assert_eq!(
            tracker.tool_call_sample_count(
                &identity().with_revision(Some("2026-09-02")).storage_key()
            ),
            1
        );

        let rows = tracker.identity_snapshots(2_000);
        assert_eq!(rows.len(), 2, "two revisions, two rows, across a restart");
    }

    let empty = InMemoryProfileStore::new();
    assert!(empty.load(MODEL).is_none());
    assert_eq!(empty.keys().len(), 0);
}
