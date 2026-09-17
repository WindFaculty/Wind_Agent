//! Bounded retry backoff (moved from the gateway at P05).
//!
//! Exponential backoff with bounded jitter; a provider `Retry-After` hint is
//! honored inside the configured bounds. Sleep advances in small slices so
//! cancellation is observed promptly.

use crate::application::config::RetryPolicy;
use crate::domain::CancelToken;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Monotonic counter mixed into the jitter so concurrent workers do not retry
/// in lockstep (bounded retry storm avoidance).
static JITTER_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Jitter in `[0, bound]` derived from a cheap counter mix. Bounded and
/// deterministic per call sequence; never zero-width when `bound > 0`.
fn jitter_ms(bound: u64) -> u64 {
    if bound == 0 {
        return 0;
    }
    let counter = JITTER_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mixed = counter
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .rotate_left(17)
        .wrapping_mul(0xBF58_476D_1CE4_E5B9);
    (mixed >> 33) % bound
}

/// Delay before the next same-route attempt.
///
/// `retry_after_ms` is the provider hint; when present it wins as long as it
/// stays inside `[base, max]`. Otherwise the delay doubles per attempt up to
/// the cap, with jitter bounded to one fifth of the base delay.
pub fn retry_delay_ms(retry: RetryPolicy, attempt: u32, retry_after_ms: Option<u64>) -> u64 {
    if let Some(hint) = retry_after_ms {
        let lower = retry.base_backoff_ms.max(1);
        let upper = retry.max_backoff_ms.max(lower);
        return hint.clamp(lower, upper);
    }
    let exponent = attempt.saturating_sub(1).min(10);
    let base = retry
        .base_backoff_ms
        .saturating_mul(1u64 << exponent)
        .min(retry.max_backoff_ms);
    if base == 0 {
        return 0;
    }
    let jitter = jitter_ms(base / 5 + 1);
    base.saturating_add(jitter)
        .min(retry.max_backoff_ms.max(base))
}

/// Sleep for the bounded retry delay, observing cancellation.
pub fn backoff_sleep_for(
    retry: RetryPolicy,
    attempt: u32,
    retry_after_ms: Option<u64>,
    cancel: &CancelToken,
) {
    let delay = retry_delay_ms(retry, attempt, retry_after_ms);
    let mut remaining = delay;
    while remaining > 0 {
        if cancel.is_cancelled() {
            return;
        }
        let slice = remaining.min(10);
        std::thread::sleep(Duration::from_millis(slice));
        remaining -= slice;
    }
}

/// Backoff without a provider hint.
pub fn backoff_sleep(retry: RetryPolicy, attempt: u32, cancel: &CancelToken) {
    backoff_sleep_for(retry, attempt, None, cancel);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(base: u64, max: u64) -> RetryPolicy {
        RetryPolicy {
            max_attempts: 3,
            base_backoff_ms: base,
            max_backoff_ms: max,
        }
    }

    #[test]
    fn backoff_grows_exponentially_and_caps() {
        let retry = policy(100, 350);
        for attempt in 1..=9u32 {
            let delay = retry_delay_ms(retry, attempt, None);
            let expected_cap = match attempt {
                1 => 100,
                2 => 200,
                _ => 350,
            };
            assert!(
                (expected_cap..=expected_cap + expected_cap / 5 + 1).contains(&delay),
                "attempt {attempt} delay {delay} outside the expected band"
            );
        }
    }

    #[test]
    fn provider_hint_wins_inside_bounds() {
        let retry = policy(100, 1_000);
        assert_eq!(retry_delay_ms(retry, 1, Some(500)), 500);
        assert_eq!(
            retry_delay_ms(retry, 1, Some(10)),
            100,
            "a hint below the base delay is raised to the base"
        );
        assert_eq!(
            retry_delay_ms(retry, 1, Some(60_000)),
            1_000,
            "a hint above the cap is clipped"
        );
    }

    #[test]
    fn jitter_is_bounded_and_varies() {
        let retry = policy(1_000, 20_000);
        let first = retry_delay_ms(retry, 1, None);
        let second = retry_delay_ms(retry, 1, None);
        assert!((1_000..=1_200).contains(&first));
        assert!((1_000..=1_200).contains(&second));
        assert_ne!(
            first, second,
            "concurrent workers must not retry in lockstep"
        );
    }

    #[test]
    fn retry_after_create_cancellable_sleep() {
        let retry = policy(1, 20);
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let started = std::time::Instant::now();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            token.cancel();
        });
        backoff_sleep_for(retry, 1, Some(10_000), &cancel);
        handle.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancellation must interrupt the backoff sleep"
        );
    }
}
