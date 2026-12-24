//! Tóm tắt ngữ cảnh, dò lỗi context overflow và backoff thử lại stream.

use std::pin::pin;
use std::time::Duration;

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{FinishReason, GatewayError, ModelEvent, ModelGateway, ModelRequest};
use windagent_platform::trace;

/// True when the provider rejected the request as too large for the model
/// context window: an HTTP 400 (or 413) client error whose body says the
/// context/prompt is too long. This class is recoverable by compaction;
/// every other client error is not.
pub(crate) fn is_context_overflow(error: &GatewayError) -> bool {
    let GatewayError::Client { status, body } = error else {
        return false;
    };
    if *status != 400 && *status != 413 {
        return false;
    }
    let body = body.to_ascii_lowercase();
    [
        "context length",
        "context_length",
        "context window",
        "maximum context",
        "max context",
        "too long",
        "too many tokens",
        "maximum tokens",
        "max_tokens",
        "max tokens",
    ]
    .iter()
    .any(|needle| body.contains(needle))
}

/// Collects a summary from a model call, ignoring non-text events.
pub(crate) async fn collect_summary<G>(
    gateway: &G,
    request: ModelRequest,
    cancel: &CancellationToken,
) -> Result<String, String>
where
    G: ModelGateway + ?Sized,
{
    collect_summary_typed(gateway, request, cancel)
        .await
        .map_err(|error| {
            if matches!(error, GatewayError::Cancelled) {
                "cancelled".to_string()
            } else {
                error.to_string()
            }
        })
}

/// Typed variant of [`collect_summary`] so callers can tell a
/// context-overflow rejection (recoverable by shrinking) from other errors.
pub(crate) async fn collect_summary_typed<G>(
    gateway: &G,
    request: ModelRequest,
    cancel: &CancellationToken,
) -> Result<String, GatewayError>
where
    G: ModelGateway + ?Sized,
{
    let span = trace::span(request.model.model_id.as_str(), "model");
    let mut stream = pin!(gateway.stream(request, cancel.clone()));
    let mut text = String::new();
    loop {
        tokio::select! {
            item = stream.next() => match item {
                None => break,
                Some(Ok(ModelEvent::TextDelta(delta))) => text.push_str(&delta),
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error),
            },
            () = cancel.cancelled() => return Err(GatewayError::Cancelled),
        }
    }
    span.finish(true);
    Ok(text)
}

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
