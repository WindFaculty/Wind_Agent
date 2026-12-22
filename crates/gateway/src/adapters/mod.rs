//! Protocol adapters. Each adapter performs exactly one HTTP request and never
//! retries; retry policy lives in the scheduler.

pub mod anthropic_messages;
pub mod gemini_decisions;
pub mod gemini_generate_content;
pub mod gemini_live;
pub mod openai_chat;
pub mod openai_responses;

use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_protocol::redaction::redact_secrets;

use crate::error::{GatewayError, classify_wrapped_provider_error};
use crate::sse::{SseEvent, SseParser};
use crate::types::{FinishReason, ModelEvent};

/// Timeouts for one streamed provider call: `first_byte` bounds sending the
/// request and receiving the first non-empty response body chunk, while `idle`
/// bounds the gap between subsequent chunks.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StreamTimeouts {
    pub first_byte: Duration,
    pub idle: Duration,
    /// No explicit first-byte timeout configured: keep the legacy behavior,
    /// where sending the request and waiting for the first body chunk each
    /// get their own `idle` window.
    pub legacy_split: bool,
}

impl StreamTimeouts {
    /// Deadline for the first body chunk once response headers arrived.
    pub(crate) fn body_deadline(
        &self,
        first_byte_deadline: tokio::time::Instant,
    ) -> tokio::time::Instant {
        if self.legacy_split {
            tokio::time::Instant::now() + self.idle
        } else {
            first_byte_deadline
        }
    }
}

/// Control flow of one upstream SSE frame; public so the translation
/// conformance tests drive the same parser as `stream()`.
#[doc(hidden)]
pub enum Flow {
    Continue,
    Done,
}

pub(crate) async fn send(
    builder: reqwest::RequestBuilder,
    first_byte_deadline: tokio::time::Instant,
    idle: Duration,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, GatewayError> {
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
        result = tokio::time::timeout_at(first_byte_deadline, builder.send()) => match result {
            Err(_) => return Err(GatewayError::Timeout),
            Ok(Err(error)) => return Err(GatewayError::from_reqwest(&error)),
            Ok(Ok(response)) => response,
        },
    };
    let status = response.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(response);
    }
    let headers = response.headers().clone();
    let body = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
        result = tokio::time::timeout(idle, response.text()) => match result {
            Err(_) => String::new(),
            Ok(Ok(body)) => body,
            Ok(Err(_)) => String::new(),
        },
    };
    Err(GatewayError::from_response(status, &headers, &body))
}

pub(crate) async fn drive_sse(
    response: reqwest::Response,
    first_byte_deadline: tokio::time::Instant,
    idle: Duration,
    cancel: &CancellationToken,
    on_event: &mut (dyn FnMut(&SseEvent) -> Result<Flow, GatewayError> + Send),
) -> Result<(), GatewayError> {
    const RAW_CAP: usize = 8192;
    let mut chunks = response.bytes_stream();
    let mut parser = SseParser::new();
    let mut events = Vec::new();
    let mut raw = Vec::new();
    let mut saw_event = false;
    let mut saw_first_byte = false;
    loop {
        let chunk = if saw_first_byte {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                result = tokio::time::timeout(idle, chunks.next()) => match result {
                    Err(_) => return Err(GatewayError::Timeout),
                    Ok(None) => break,
                    Ok(Some(Err(error))) => return Err(GatewayError::from_reqwest(&error)),
                    Ok(Some(Ok(chunk))) => chunk,
                },
            }
        } else {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                result = tokio::time::timeout_at(first_byte_deadline, chunks.next()) => match result {
                    Err(_) => return Err(GatewayError::Timeout),
                    Ok(None) => break,
                    Ok(Some(Err(error))) => return Err(GatewayError::from_reqwest(&error)),
                    Ok(Some(Ok(chunk))) => chunk,
                },
            }
        };
        // Any chunk (even an empty frame) ends the first-byte wait, so later
        // waits get a fresh idle window as in the legacy per-chunk timeout.
        saw_first_byte = true;
        if !saw_event && raw.len() < RAW_CAP {
            let take = (RAW_CAP - raw.len()).min(chunk.len());
            raw.extend_from_slice(&chunk[..take]);
        }
        parser.feed(&chunk, &mut events)?;
        for event in events.drain(..) {
            saw_event = true;
            if matches!(on_event(&event)?, Flow::Done) {
                return Ok(());
            }
        }
    }
    parser.finish(&mut events)?;
    for event in events.drain(..) {
        saw_event = true;
        if matches!(on_event(&event)?, Flow::Done) {
            return Ok(());
        }
    }
    if !saw_event && !raw.is_empty() {
        return Err(non_sse_200_error(&raw));
    }
    Ok(())
}

fn non_sse_200_error(raw: &[u8]) -> GatewayError {
    if let Ok(text) = std::str::from_utf8(raw)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(text.trim())
        && value.get("error").is_some_and(|error| !error.is_null())
    {
        return provider_error(&value);
    }
    GatewayError::Network("phản hồi 200 không phải SSE hợp lệ".to_string())
}

/// Tracks whether a 200 stream delivered user-visible content and holds the
/// `Finish` event back until it does, so an empty 200 response fails over
/// instead of counting as success.
#[derive(Default)]
pub(crate) struct ContentGuard {
    saw_content: bool,
    saw_reasoning: bool,
    finish_sent: bool,
    held_finish: Option<FinishReason>,
}

impl ContentGuard {
    pub(crate) fn forward(&mut self, event: ModelEvent, emit: &mut (dyn FnMut(ModelEvent) + Send)) {
        match &event {
            ModelEvent::Finish { reason } => {
                if self.finish_sent {
                    return;
                }
                self.finish_sent = true;
                if self.saw_content {
                    emit(event);
                } else {
                    self.held_finish = Some(*reason);
                }
            }
            _ => {
                if matches!(&event, ModelEvent::TextDelta(text) if !text.is_empty())
                    || matches!(&event, ModelEvent::ToolCallStart { .. })
                {
                    self.saw_content = true;
                }
                if matches!(&event, ModelEvent::ReasoningDelta { text, .. } if !text.is_empty()) {
                    self.saw_reasoning = true;
                }
                emit(event);
                if self.saw_content
                    && let Some(reason) = self.held_finish.take()
                {
                    emit(ModelEvent::Finish { reason });
                }
            }
        }
    }

    /// Ends the stream. Empty responses only pass with a `ContentFilter`
    /// finish, or a `Length` finish after reasoning (the model used its whole
    /// output budget thinking: not a provider fault, the agent loop asks it to
    /// continue); otherwise they become a transient provider-stream error.
    pub(crate) fn finish(
        self,
        fallback: FinishReason,
        emit: &mut (dyn FnMut(ModelEvent) + Send),
    ) -> Result<(), GatewayError> {
        if self.saw_content {
            if !self.finish_sent {
                emit(ModelEvent::Finish { reason: fallback });
            }
            return Ok(());
        }
        match self.held_finish {
            Some(FinishReason::ContentFilter) => {
                emit(ModelEvent::Finish {
                    reason: FinishReason::ContentFilter,
                });
                Ok(())
            }
            Some(FinishReason::Length) if self.saw_reasoning => {
                emit(ModelEvent::Finish {
                    reason: FinishReason::Length,
                });
                Ok(())
            }
            _ => Err(GatewayError::Server { status: 0 }),
        }
    }
}

pub(crate) fn parse_json(data: &str) -> Result<Value, GatewayError> {
    serde_json::from_str(data)
        .map_err(|error| GatewayError::Network(format!("invalid provider stream payload: {error}")))
}

/// Maps a provider error payload (Responses/Messages style) to a gateway class.
pub(crate) fn provider_error(value: &Value) -> GatewayError {
    if let Some(error) = classify_wrapped_provider_error(None, value) {
        return error;
    }
    let error = value.get("error").unwrap_or(value);
    let kind = error
        .get("type")
        .or_else(|| error.get("status"))
        .or_else(|| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let numeric_code = error.get("code").and_then(|code| match code {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    });
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if numeric_code == Some(429)
        || kind.contains("rate_limit")
        || kind.contains("rate-limit")
        || kind.contains("resource_exhausted")
    {
        if let Some(detail) = crate::ratelimit::parse_google_error_value(value) {
            let retry_after = detail.retry_delay.unwrap_or(Duration::from_secs(60));
            return GatewayError::QuotaExceeded {
                retry_after,
                detail: Box::new(detail),
            };
        }
        GatewayError::RateLimited {
            retry_after: Duration::from_secs(60),
        }
    } else if kind.contains("overloaded") {
        GatewayError::Overloaded { retry_after: None }
    } else if matches!(numeric_code, Some(401 | 403))
        || kind.contains("auth")
        || kind.contains("permission")
        || kind.contains("unauthorized")
        || kind.contains("invalid_api_key")
    {
        GatewayError::Auth
    } else if numeric_code == Some(402)
        || kind.contains("billing")
        || kind.contains("insufficient_quota")
        || kind.contains("insufficient_user_quota")
    {
        GatewayError::AccountQuota { status: 402 }
    } else if kind.contains("invalid_request") || kind.contains("invalid_params") {
        let (clean, _) = redact_secrets(&message);
        GatewayError::Client {
            status: 400,
            body: clean,
        }
    } else if kind.contains("server") || kind.contains("api_error") {
        GatewayError::Server { status: 500 }
    } else {
        GatewayError::Server { status: 0 }
    }
}

#[cfg(test)]
mod content_guard_tests {
    use super::*;

    fn finish(events: Vec<ModelEvent>) -> (Result<(), GatewayError>, Vec<ModelEvent>) {
        let mut guard = ContentGuard::default();
        let mut out = Vec::new();
        for event in events {
            guard.forward(event, &mut |event| out.push(event));
        }
        let result = guard.finish(FinishReason::Other, &mut |event| out.push(event));
        (result, out)
    }

    #[test]
    fn length_after_only_reasoning_is_not_a_provider_fault() {
        let length = ModelEvent::Finish {
            reason: FinishReason::Length,
        };
        let thinking = ModelEvent::ReasoningDelta {
            text: "hmm".to_string(),
            signature: None,
        };
        let (result, out) = finish(vec![thinking.clone(), length.clone()]);
        assert_eq!(result, Ok(()));
        assert!(matches!(
            out.last(),
            Some(ModelEvent::Finish {
                reason: FinishReason::Length
            })
        ));
        // Empty stream, or reasoning then a normal stop: still an error.
        assert!(finish(vec![length]).0.is_err());
        let stop = ModelEvent::Finish {
            reason: FinishReason::Stop,
        };
        assert!(finish(vec![thinking, stop]).0.is_err());
    }
}
