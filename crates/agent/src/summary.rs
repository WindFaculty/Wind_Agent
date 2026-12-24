//! Tóm tắt ngữ cảnh, dò lỗi context overflow và mốc dừng của run nền.

use std::pin::pin;

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{GatewayError, ModelEvent, ModelGateway, ModelRequest};
use windagent_platform::trace;

/// Marker in the turn error when a background run's per-run turn cap stops
/// the loop (DES-G5-309); the host executor maps it to the run stop reason.
pub const BACKGROUND_TURN_CAP_MARKER: &str = "per-run turn cap exceeded";
/// Marker in the turn error when a background run's per-run token cap stops
/// the loop (DES-G5-309).
pub const BACKGROUND_TOKEN_CAP_MARKER: &str = "per-run token cap exceeded";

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
