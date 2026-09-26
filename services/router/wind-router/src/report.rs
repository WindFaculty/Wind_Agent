//! Redacted failure diagnostics for a logical request (ADR-017 Phase 6).
//!
//! A router terminal failure is explained with the full attempt history, but
//! only through *safe* fields: provider/model ids, attempt numbers, timing,
//! canonical error kind and the already-redacted `message_safe`. Credentials,
//! API keys and raw reasoning content never enter an attempt record
//! (ROUTER-03), so this report cannot leak a secret even if it is printed
//! verbatim.

use crate::protocol::RequestStatusResponse;

/// Render a terminal failure with its redacted attempt history.
///
/// ```
/// use wind_router::{format_redacted_attempt_report, RequestStatusResponse};
/// # fn demo(status: &RequestStatusResponse) {
/// if !status.state.is_terminal() {
///     let report = format_redacted_attempt_report(status);
///     assert!(report.is_empty());
/// }
/// # }
/// ```
pub fn format_redacted_attempt_report(status: &RequestStatusResponse) -> String {
    if !status.state.is_terminal() || status.state == crate::protocol::RequestState::Succeeded {
        return String::new();
    }
    let mut out = String::new();
    out.push_str(&format!(
        "request {} state={:?} attempts={} committed={}\n",
        status.request_id, status.state, status.attempts_count, status.committed
    ));
    for attempt in &status.attempts {
        let error = attempt
            .error
            .as_ref()
            .map(|error| format!("{:?}: {}", error.kind, error.message_safe))
            .unwrap_or_else(|| "none".to_string());
        out.push_str(&format!(
            "  attempt #{} provider={} model={} fallback={} committed={} elapsed_ms={} error={}\n",
            attempt.attempt,
            attempt.provider_id,
            attempt.model_id,
            attempt.fallback,
            attempt.committed,
            attempt.elapsed_ms,
            error,
        ));
    }
    if let Some(error) = &status.error {
        out.push_str(&format!(
            "  final: {:?}: {}\n",
            error.kind, error.message_safe
        ));
    }
    if let Some(retry_after_ms) = status.error.as_ref().and_then(|error| error.retry_after_ms) {
        out.push_str(&format!(
            "  retry_after_ms={retry_after_ms} (resets {})\n",
            format_retry_after(retry_after_ms as i64)
        ));
    }
    out
}

/// Compact human phrase for a remaining cooldown / quota wait.
///
/// `retry_after_ms=90000` is machine-readable but useless at 3am: the operator
/// has to do the division. The report keeps the millisecond field and appends
/// this phrase, so the exact value is still greppable and the meaning is still
/// readable.
///
/// One uniform decomposition (`d`/`h`/`m`/`s`), largest unit first, at most the
/// two largest **non-zero** components, so a whole unit never renders as
/// `2m 0s`:
///
/// | remaining | phrase | rule |
/// |---|---|---|
/// | `<= 0` | `now` | already expired, or exactly due. Never a negative and never `0s` |
/// | `500` | `in 1s` | sub-second is rounded **up**; a countdown must never promise a gate opens before it does |
/// | `45_000` | `in 45s` | under a minute stays in seconds |
/// | `60_000` | `in 1m` | the day/minute/second rule is the same rule |
/// | `90_000` | `in 1m 30s` | second component is the remainder |
/// | `3_600_000` | `in 1h` | |
/// | `90_000_000` | `in 1d 1h` | **day boundary: 24h switches to days**, so 25h is `1d 1h` and never `25h` |
///
/// Two components is also the width cap, and it is structural rather than a
/// separate ceiling: no duration, however long, can produce more than
/// `in <n>d <n>h`. A 400-day cooldown reads `in 400d`, which is honest.
///
/// Negative input is a real case, not defensive padding — a caller that
/// subtracts a now-passed deadline from the clock gets a negative delta.
pub fn format_retry_after(remaining_ms: i64) -> String {
    if remaining_ms <= 0 {
        return "now".to_string();
    }
    let total_secs = (remaining_ms as u64).div_ceil(1_000);
    let phrase = [
        (total_secs / 86_400, 'd'),
        (total_secs % 86_400 / 3_600, 'h'),
        (total_secs % 3_600 / 60, 'm'),
        (total_secs % 60, 's'),
    ]
    .into_iter()
    .filter(|(value, _)| *value > 0)
    .take(2)
    .map(|(value, unit)| format!("{value}{unit}"))
    .collect::<Vec<_>>()
    .join(" ");
    format!("in {phrase}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_model::domain::{ProviderError, ProviderErrorKind};

    fn terminal(retry_after_ms: u64) -> RequestStatusResponse {
        RequestStatusResponse {
            request_id: "req-1".to_string(),
            state: crate::protocol::RequestState::Failed,
            final_response: None,
            error: Some(
                ProviderError::new(ProviderErrorKind::RateLimit, "all keys cooling")
                    .with_retry_after_ms(retry_after_ms),
            ),
            attempts_count: 0,
            attempts: Vec::new(),
            committed: false,
            commitment_reason: None,
            instance_id: None,
            last_seq: 0,
            next_eligible_at_utc: None,
            policy_revision: None,
        }
    }

    #[test]
    fn expired_remaining_says_now_and_never_a_negative() {
        assert_eq!(format_retry_after(-1), "now");
        assert_eq!(format_retry_after(-90_000), "now");
    }

    #[test]
    fn exactly_due_says_now_not_zero_seconds() {
        assert_eq!(format_retry_after(0), "now");
    }

    #[test]
    fn sub_second_rounds_up_so_a_countdown_never_under_promises() {
        assert_eq!(format_retry_after(1), "in 1s");
        assert_eq!(format_retry_after(500), "in 1s");
        assert_eq!(format_retry_after(999), "in 1s");
    }

    #[test]
    fn under_a_minute_stays_in_seconds() {
        assert_eq!(format_retry_after(45_000), "in 45s");
        // Rounds up, not down: 45.999s of wait is "46s", never a promise the
        // cooldown has not reached yet.
        assert_eq!(format_retry_after(45_999), "in 46s");
    }

    #[test]
    fn exactly_sixty_seconds_collapses_to_one_minute() {
        assert_eq!(format_retry_after(60_000), "in 1m");
    }

    #[test]
    fn ninety_seconds_is_one_minute_thirty_seconds() {
        assert_eq!(format_retry_after(90_000), "in 1m 30s");
    }

    #[test]
    fn one_hour_is_plain_hours() {
        assert_eq!(format_retry_after(3_600_000), "in 1h");
        assert_eq!(format_retry_after(7_200_000), "in 2h");
    }

    #[test]
    fn twenty_five_hours_switches_to_days_at_the_day_boundary() {
        assert_eq!(format_retry_after(23 * 3_600_000), "in 23h");
        assert_eq!(format_retry_after(24 * 3_600_000), "in 1d");
        assert_eq!(format_retry_after(25 * 3_600_000), "in 1d 1h");
    }

    #[test]
    fn large_duration_keeps_only_the_two_largest_components() {
        assert_eq!(format_retry_after(400 * 86_400_000), "in 400d");
        assert_eq!(format_retry_after(1_000_000 * 86_400_000), "in 1000000d");
    }

    #[test]
    fn report_shows_the_phrase_next_to_the_exact_milliseconds() {
        let report = format_redacted_attempt_report(&terminal(90_000));
        assert!(
            report.contains("  retry_after_ms=90000 (resets in 1m 30s)\n"),
            "operator report lost the human countdown: {report}"
        );
    }

    #[test]
    fn report_phrase_for_an_already_elapsed_wait_reads_resets_now() {
        let report = format_redacted_attempt_report(&terminal(0));
        assert!(
            report.contains("  retry_after_ms=0 (resets now)\n"),
            "operator report lost the elapsed phrasing: {report}"
        );
    }
}
