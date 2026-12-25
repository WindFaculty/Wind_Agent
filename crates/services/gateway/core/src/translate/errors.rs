//! Gateway error -> client protocol error envelope, with status and
//! `Retry-After` preserved (DES-G4-021, P4 defect 6).

use serde_json::{Value, json};

use crate::error::GatewayError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorProtocol {
    Chat,
    Responses,
    Messages,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClientError {
    pub status: u16,
    /// Seconds; written as the HTTP `Retry-After` header by the loopback layer.
    pub retry_after: Option<u64>,
    pub body: Value,
}

#[must_use]
pub fn encode(protocol: ErrorProtocol, error: &GatewayError) -> ClientError {
    ClientError {
        status: status(error),
        retry_after: retry_after(error),
        body: match protocol {
            ErrorProtocol::Chat => chat_payload(error),
            ErrorProtocol::Responses => responses_payload(error),
            ErrorProtocol::Messages => messages_payload(error),
        },
    }
}

#[must_use]
pub fn status(error: &GatewayError) -> u16 {
    match error {
        GatewayError::Auth => 401,
        GatewayError::AccountQuota { .. } => 402,
        GatewayError::RateLimited { .. } | GatewayError::QuotaExceeded { .. } => 429,
        GatewayError::Overloaded { .. } => 503,
        GatewayError::Server { status: 0 } => 500,
        GatewayError::Server { status } | GatewayError::Client { status, .. } => *status,
        GatewayError::Timeout => 504,
        GatewayError::Service(_) => 503,
        GatewayError::Network(_) => 502,
        GatewayError::Cancelled => 499,
        GatewayError::BudgetExhausted { .. } => 402,
    }
}

fn retry_after(error: &GatewayError) -> Option<u64> {
    match error {
        GatewayError::RateLimited { retry_after }
        | GatewayError::QuotaExceeded { retry_after, .. } => Some(retry_after.as_secs()),
        GatewayError::Overloaded { retry_after } => retry_after.map(|delay| delay.as_secs()),
        _ => None,
    }
}

pub(crate) fn chat_payload(error: &GatewayError) -> Value {
    json!({
        "error": {
            "message": error.to_string(),
            "type": openai_type(error),
        },
    })
}

pub(crate) fn responses_payload(error: &GatewayError) -> Value {
    json!({
        "error": {
            "message": error.to_string(),
            "type": openai_type(error),
        },
    })
}

pub(crate) fn messages_payload(error: &GatewayError) -> Value {
    json!({
        "type": "error",
        "error": {
            "type": anthropic_type(error),
            "message": error.to_string(),
        },
    })
}

fn openai_type(error: &GatewayError) -> &'static str {
    match error {
        GatewayError::Auth => "authentication_error",
        GatewayError::AccountQuota { .. } => "insufficient_quota",
        GatewayError::RateLimited { .. } | GatewayError::QuotaExceeded { .. } => "rate_limit_error",
        GatewayError::Overloaded { .. } => "overloaded_error",
        GatewayError::Server { .. } => "server_error",
        GatewayError::Client { .. } => "invalid_request_error",
        GatewayError::Timeout => "timeout_error",
        GatewayError::Service(_) | GatewayError::Network(_) => "api_error",
        GatewayError::Cancelled => "request_cancelled",
        GatewayError::BudgetExhausted { .. } => "insufficient_quota",
    }
}

fn anthropic_type(error: &GatewayError) -> &'static str {
    match error {
        GatewayError::Auth => "authentication_error",
        GatewayError::AccountQuota { .. } => "billing_error",
        GatewayError::RateLimited { .. } | GatewayError::QuotaExceeded { .. } => "rate_limit_error",
        GatewayError::Overloaded { .. } => "overloaded_error",
        GatewayError::Server { .. } | GatewayError::Service(_) | GatewayError::Network(_) => {
            "api_error"
        }
        GatewayError::Client { .. } => "invalid_request_error",
        GatewayError::Timeout => "timeout_error",
        GatewayError::Cancelled => "request_cancelled",
        GatewayError::BudgetExhausted { .. } => "billing_error",
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn rate_limit_keeps_status_and_retry_after_for_every_client() {
        let error = GatewayError::RateLimited {
            retry_after: Duration::from_secs(7),
        };
        for protocol in [
            ErrorProtocol::Chat,
            ErrorProtocol::Responses,
            ErrorProtocol::Messages,
        ] {
            let encoded = encode(protocol, &error);
            assert_eq!(encoded.status, 429);
            assert_eq!(encoded.retry_after, Some(7));
        }
    }

    #[test]
    fn messages_error_envelope_is_anthropic_native() {
        let encoded = encode(
            ErrorProtocol::Messages,
            &GatewayError::Overloaded { retry_after: None },
        );
        assert_eq!(encoded.status, 503);
        assert_eq!(encoded.body["type"], "error");
        assert_eq!(encoded.body["error"]["type"], "overloaded_error");
    }
}
