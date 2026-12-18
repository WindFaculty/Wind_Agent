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

use crate::error::GatewayError;
use crate::sse::{SseEvent, SseParser};

/// Control flow of one upstream SSE frame; public so the translation
/// conformance tests drive the same parser as `stream()`.
#[doc(hidden)]
pub enum Flow {
    Continue,
    Done,
}

pub(crate) async fn send(
    builder: reqwest::RequestBuilder,
    idle: Duration,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, GatewayError> {
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
        result = tokio::time::timeout(idle, builder.send()) => match result {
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
    idle: Duration,
    cancel: &CancellationToken,
    on_event: &mut (dyn FnMut(&SseEvent) -> Result<Flow, GatewayError> + Send),
) -> Result<(), GatewayError> {
    let mut chunks = response.bytes_stream();
    let mut parser = SseParser::new();
    let mut events = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
            result = tokio::time::timeout(idle, chunks.next()) => match result {
                Err(_) => return Err(GatewayError::Timeout),
                Ok(None) => break,
                Ok(Some(Err(error))) => return Err(GatewayError::from_reqwest(&error)),
                Ok(Some(Ok(chunk))) => chunk,
            },
        };
        parser.feed(&chunk, &mut events)?;
        for event in events.drain(..) {
            if matches!(on_event(&event)?, Flow::Done) {
                return Ok(());
            }
        }
    }
    parser.finish(&mut events)?;
    for event in events.drain(..) {
        if matches!(on_event(&event)?, Flow::Done) {
            return Ok(());
        }
    }
    Ok(())
}

pub(crate) fn parse_json(data: &str) -> Result<Value, GatewayError> {
    serde_json::from_str(data)
        .map_err(|error| GatewayError::Network(format!("invalid provider stream payload: {error}")))
}

/// Maps a provider error payload (Responses/Messages style) to a gateway class.
pub(crate) fn provider_error(value: &Value) -> GatewayError {
    let error = value.get("error").unwrap_or(value);
    let kind = error
        .get("type")
        .or_else(|| error.get("status"))
        .or_else(|| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let numeric_code = error.get("code").and_then(Value::as_u64);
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
        return GatewayError::RateLimited {
            retry_after: Duration::from_secs(60),
        };
    } else if kind.contains("overloaded") {
        GatewayError::Overloaded { retry_after: None }
    } else if kind.contains("auth")
        || kind.contains("permission")
        || kind.contains("unauthorized")
        || kind.contains("invalid_api_key")
    {
        GatewayError::Auth
    } else if kind.contains("invalid_request") || kind.contains("invalid_params") {
        GatewayError::Client {
            status: 400,
            body: message,
        }
    } else if kind.contains("server") || kind.contains("api_error") {
        GatewayError::Server { status: 500 }
    } else {
        GatewayError::Server { status: 0 }
    }
}
