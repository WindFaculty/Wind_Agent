//! Bounded retry backoff (moved from the gateway at P05).
//!
//! Sleep advances in small slices so cancellation is observed promptly.

use crate::application::config::RetryPolicy;
use crate::domain::CancelToken;
use std::time::Duration;

pub fn backoff_sleep(retry: RetryPolicy, attempt: u32, cancel: &CancelToken) {
    let exponent = attempt.saturating_sub(1).min(10);
    let delay = retry
        .base_backoff_ms
        .saturating_mul(1u64 << exponent)
        .min(retry.max_backoff_ms);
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
