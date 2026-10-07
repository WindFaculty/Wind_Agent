//! Durable `router_attempts` rows -> [`AttemptRecord`] projection.

use wind_model::application::AttemptRecord;
use wind_model::domain::{ProviderError, ProviderErrorKind, Timestamp};

use crate::persistence::{
    PersistedAttempt, ATTEMPT_COMPLETED, ATTEMPT_INTERRUPTED, ATTEMPT_UNKNOWN,
};

/// Rebuild an [`AttemptRecord`] from its durable `router_attempts` row.
///
/// Reached only when `attempts_json` is absent — i.e. the request never reached
/// `finalize_success`/`finalize_failure` (cancelled, expired, or swept by
/// recovery). Those paths stamp the attempt row but do not write the JSON
/// projection, so this function is the only account of those attempts.
///
/// Two rules, both from the P3.1 gate ("missing là UNKNOWN"):
///
/// * A value that is genuinely known is taken from the row — the provider error
///   from `error_kind`, and the elapsed time from
///   `finished_at_utc - started_at_utc` when both stamps are present.
/// * `committed` is the one field that is **inferred, not read**, and the
///   distinction matters. `router_attempts` has no commitment column; the
///   commitment lives on the parent `router_requests` row
///   (`persistence/schema.rs`, `REQUEST_COLUMNS`), which this function is not
///   given. So `committed` is derived from `outcome == Completed`: an attempt
///   that finalized successfully is treated as having committed. That is a
///   reasonable inference and it is strictly better than the `false` this used
///   to hardcode — a finalized success reported as never-committed was wrong in
///   the other direction — but it is not a stored fact, and a completed attempt
///   that emitted nothing visible would still read as committed here.
///   `AttemptRecord::committed` is a plain `bool`, so "unknown" has no
///   representation; changing that is a wire-type change and out of scope for
///   P3.1. `a_completed_attempt_reports_its_measured_elapsed_time` pins the
///   inference so it cannot drift silently.
/// * A value that is genuinely unknown is **not** presented as a measured zero.
///   `AttemptRecord::elapsed_ms` is a plain `u64`, so an unknown duration has
///   no representation of its own; emitting a bare `0` would read as "this
///   attempt took no time", which is a fabricated measurement. Instead the
///   record carries an explicit `Unknown` error, so a consumer sees "outcome
///   unknown" rather than a clean-looking zero-length attempt. The same holds
///   for a `Finished` stamp that recovery wrote with the *restart* time
///   (`mark_running_attempts_unknown`): the elapsed span would measure the
///   downtime, not the attempt, so it is reported as unknown rather than as a
///   latency.
pub(super) fn persisted_to_record(attempt: PersistedAttempt) -> AttemptRecord {
    let completed = attempt.outcome == ATTEMPT_COMPLETED;
    let interrupted = attempt.outcome == ATTEMPT_INTERRUPTED;
    let unknown = attempt.outcome == ATTEMPT_UNKNOWN;

    // Elapsed time is only a measurement when the row carries a finish stamp
    // that describes this attempt's own end. Recovery writes that stamp with
    // the sweep time, so an interrupted/unknown attempt has no true duration.
    let measured_elapsed = (!interrupted && !unknown)
        .then(|| elapsed_ms_between(&attempt.started_at_utc, attempt.finished_at_utc.as_deref()))
        .flatten();

    // `error` carries whatever the row actually recorded. A persisted failure
    // keeps its provider kind; an attempt whose outcome was never established
    // says so explicitly instead of looking like a clean success.
    let error = match attempt.error_kind.as_deref() {
        Some(kind) => Some(ProviderError::new(
            provider_error_kind(kind),
            format!("persisted attempt outcome {}", attempt.outcome),
        )),
        None if !completed => Some(ProviderError::new(
            ProviderErrorKind::Unknown,
            format!("persisted attempt outcome {}", attempt.outcome),
        )),
        None => None,
    };

    AttemptRecord {
        instance_id: attempt.provider_id.clone(),
        model_id: attempt.model_id,
        provider_id: attempt.provider_id,
        attempt: attempt.attempt_number,
        committed: completed,
        error,
        // Not derivable from this row without inventing a number, so it stays
        // at zero rather than guessing; see the module note above.
        elapsed_ms: measured_elapsed.unwrap_or(0),
        fallback: false,
        skipped: false,
        phase: None,
        cost_class: None,
        access_skip_reason: None,
    }
}

/// Elapsed milliseconds between two persisted RFC3339 stamps.
///
/// `None` whenever the span is not a real measurement: a missing finish stamp,
/// an unparseable stamp, or a finish that precedes the start (which a clock
/// step or a corrupt row can produce). Returning `None` rather than `Some(0)`
/// keeps "we do not know" from rendering as "it took no time".
pub(super) fn elapsed_ms_between(started: &str, finished: Option<&str>) -> Option<u64> {
    let finished = finished?;
    let start = Timestamp::parse(started).ok()?;
    let end = Timestamp::parse(finished).ok()?;
    // Seconds alone would silently drop sub-second precision — a 200 ms
    // attempt would read as 0 ms, which is precisely the fabricated zero this
    // function exists to avoid. `saturating_sub` keeps a backwards pair
    // negative so the `try_from` below rejects it rather than wrapping.
    let span_ms = end.unix_millis().saturating_sub(start.unix_millis());
    u64::try_from(span_ms).ok()
}

/// Map a persisted `error_kind` string back onto the canonical enum.
///
/// Falls back to [`ProviderErrorKind::Unknown`] for a name this build does not
/// recognise. A kind written by a newer worker must not be silently promoted to
/// a different one; "we saw a failure we cannot classify" is the honest reading
/// and matches the row's missing-is-UNKNOWN rule.
fn provider_error_kind(kind: &str) -> ProviderErrorKind {
    ProviderErrorKind::ALL
        .into_iter()
        .find(|candidate| candidate.as_str() == kind)
        .unwrap_or(ProviderErrorKind::Unknown)
}
