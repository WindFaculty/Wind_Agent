//! Các tiện ích riêng của vòng lượt: nhãn finish reason và backoff thử lại stream.

use std::time::Duration;

use windagent_gateway_api::FinishReason;

pub(super) fn finish_reason(reason: FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::Other => "other",
    }
}

pub(super) fn stream_retry_backoff(base: Duration, cap: Duration, attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(30);
    let ceiling_ns = base
        .as_nanos()
        .saturating_mul(1u128 << shift)
        .min(cap.as_nanos())
        .min(u128::from(u64::MAX));
    if ceiling_ns == 0 {
        return Duration::ZERO;
    }
    let jitter_ns = u128::from(jitter_u64()) % ceiling_ns.saturating_add(1);
    Duration::from_nanos(u64::try_from(jitter_ns).unwrap_or(u64::MAX))
}

pub(super) fn jitter_u64() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut z = (nanos as u64) ^ ((nanos >> 64) as u64) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
