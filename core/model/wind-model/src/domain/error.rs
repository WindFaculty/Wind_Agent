//! Provider error taxonomy (G03 §12).
//!
//! Moved from `wind-contracts::model` at P05.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_kernel::{ErrorCode, RuntimeError};

/// Canonical provider error kinds. Exact names are part of the frozen contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProviderErrorKind {
    Authentication,
    Permission,
    RateLimit,
    Quota,
    InvalidRequest,
    CapabilityUnsupported,
    ContextOverflow,
    Timeout,
    Connection,
    MalformedResponse,
    StreamInterrupted,
    ProviderInternal,
    Cancelled,
    Unknown,
}

impl ProviderErrorKind {
    pub const ALL: [ProviderErrorKind; 14] = [
        ProviderErrorKind::Authentication,
        ProviderErrorKind::Permission,
        ProviderErrorKind::RateLimit,
        ProviderErrorKind::Quota,
        ProviderErrorKind::InvalidRequest,
        ProviderErrorKind::CapabilityUnsupported,
        ProviderErrorKind::ContextOverflow,
        ProviderErrorKind::Timeout,
        ProviderErrorKind::Connection,
        ProviderErrorKind::MalformedResponse,
        ProviderErrorKind::StreamInterrupted,
        ProviderErrorKind::ProviderInternal,
        ProviderErrorKind::Cancelled,
        ProviderErrorKind::Unknown,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ProviderErrorKind::Authentication => "AUTHENTICATION",
            ProviderErrorKind::Permission => "PERMISSION",
            ProviderErrorKind::RateLimit => "RATE_LIMIT",
            ProviderErrorKind::Quota => "QUOTA",
            ProviderErrorKind::InvalidRequest => "INVALID_REQUEST",
            ProviderErrorKind::CapabilityUnsupported => "CAPABILITY_UNSUPPORTED",
            ProviderErrorKind::ContextOverflow => "CONTEXT_OVERFLOW",
            ProviderErrorKind::Timeout => "TIMEOUT",
            ProviderErrorKind::Connection => "CONNECTION",
            ProviderErrorKind::MalformedResponse => "MALFORMED_RESPONSE",
            ProviderErrorKind::StreamInterrupted => "STREAM_INTERRUPTED",
            ProviderErrorKind::ProviderInternal => "PROVIDER_INTERNAL",
            ProviderErrorKind::Cancelled => "CANCELLED",
            ProviderErrorKind::Unknown => "UNKNOWN",
        }
    }

    /// Technical retryability. Authentication, permission, invalid request and
    /// capability errors are never retried (G03 §78).
    pub const fn default_retryable(self) -> bool {
        matches!(
            self,
            ProviderErrorKind::RateLimit
                | ProviderErrorKind::Timeout
                | ProviderErrorKind::Connection
                | ProviderErrorKind::ProviderInternal
        )
    }

    /// Public error code used when the error crosses into `RuntimeError`.
    pub const fn public_code(self) -> ErrorCode {
        match self {
            ProviderErrorKind::Authentication => ErrorCode::ProviderAuthentication,
            ProviderErrorKind::Permission => ErrorCode::PolicyDenied,
            ProviderErrorKind::RateLimit | ProviderErrorKind::Quota => {
                ErrorCode::ProviderRateLimited
            }
            ProviderErrorKind::InvalidRequest => ErrorCode::InvalidCommand,
            ProviderErrorKind::CapabilityUnsupported => ErrorCode::CapabilityUnsupported,
            ProviderErrorKind::ContextOverflow => ErrorCode::ContextOverflow,
            ProviderErrorKind::Timeout => ErrorCode::ProviderTimeout,
            ProviderErrorKind::Connection => ErrorCode::ProviderConnection,
            ProviderErrorKind::MalformedResponse | ProviderErrorKind::StreamInterrupted => {
                ErrorCode::ProviderMalformedStream
            }
            ProviderErrorKind::ProviderInternal => ErrorCode::ProviderInternal,
            ProviderErrorKind::Cancelled => ErrorCode::Cancelled,
            ProviderErrorKind::Unknown => ErrorCode::Internal,
        }
    }
}

fn default_retryable_for(kind: ProviderErrorKind) -> bool {
    kind.default_retryable()
}

/// Canonical provider failure. `message_safe` never contains credentials, raw
/// request headers or provider payload bodies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderError {
    pub kind: ProviderErrorKind,
    pub message_safe: String,
    pub retryable: bool,
    #[serde(default)]
    pub http_status: Option<u16>,
    #[serde(default)]
    pub provider_code: Option<String>,
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
    #[serde(default)]
    pub details_safe: Option<Value>,
}

impl ProviderError {
    pub fn new(kind: ProviderErrorKind, message_safe: impl Into<String>) -> Self {
        Self {
            kind,
            message_safe: message_safe.into(),
            retryable: default_retryable_for(kind),
            http_status: None,
            provider_code: None,
            retry_after_ms: None,
            details_safe: None,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }

    pub fn with_provider_code(mut self, code: impl Into<String>) -> Self {
        self.provider_code = Some(code.into());
        self
    }

    pub fn with_retry_after_ms(mut self, retry_after_ms: u64) -> Self {
        self.retry_after_ms = Some(retry_after_ms);
        self
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details_safe = Some(details);
        self
    }

    /// Map HTTP status + structured provider body to the canonical taxonomy.
    pub fn from_http_status(status: u16, provider_code: Option<&str>) -> Self {
        let kind = match status {
            401 => ProviderErrorKind::Authentication,
            403 => ProviderErrorKind::Permission,
            408 => ProviderErrorKind::Timeout,
            409 | 422 => ProviderErrorKind::InvalidRequest,
            429 => ProviderErrorKind::RateLimit,
            400 => match provider_code {
                Some("context_length_exceeded") => ProviderErrorKind::ContextOverflow,
                _ => ProviderErrorKind::InvalidRequest,
            },
            402 => ProviderErrorKind::Quota,
            _ if status >= 500 => ProviderErrorKind::ProviderInternal,
            _ => ProviderErrorKind::Unknown,
        };
        Self::new(kind, format!("provider returned HTTP {status}")).with_status(status)
    }

    pub fn cancelled() -> Self {
        Self::new(ProviderErrorKind::Cancelled, "request was cancelled")
    }

    /// Convert to the public runtime error, keeping the exact provider kind in
    /// `details_safe` for diagnostics.
    pub fn to_runtime_error(&self, correlation_id: &str) -> RuntimeError {
        let mut runtime = RuntimeError::new(
            self.kind.public_code(),
            self.message_safe.clone(),
            correlation_id,
        );
        runtime.retryable = self.retryable;
        let mut details = Map::new();
        details.insert(
            "provider_kind".to_string(),
            Value::String(self.kind.as_str().to_string()),
        );
        if let Some(status) = self.http_status {
            details.insert("http_status".to_string(), Value::from(status));
        }
        if let Some(code) = &self.provider_code {
            details.insert("provider_code".to_string(), Value::String(code.clone()));
        }
        runtime.details_safe = Some(Value::Object(details));
        runtime
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message_safe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_provider_options_are_rejected() {
        let mut options = super::super::request::ProviderOptions::new("openrouter");
        options
            .values
            .insert("magic_undocumented_flag".to_string(), Value::Bool(true));
        let error = options.validate().unwrap_err();
        assert_eq!(error.kind, ProviderErrorKind::InvalidRequest);
    }

    #[test]
    fn known_provider_options_are_validated() {
        let mut options = super::super::request::ProviderOptions::new("openrouter");
        options.values.insert(
            "provider".to_string(),
            serde_json::json!({"only": ["OpenAI"], "allow_fallbacks": false}),
        );
        options.values.insert(
            "reasoning".to_string(),
            serde_json::json!({"effort": "low", "exclude": true}),
        );
        assert!(options.validate().is_ok());

        let mut bad = super::super::request::ProviderOptions::new("openrouter");
        bad.values.insert(
            "provider".to_string(),
            serde_json::json!({"allow_fallbacks": "yes"}),
        );
        assert!(bad.validate().is_err());
    }

    #[test]
    fn capability_gate_rejects_unknown_and_unsupported() {
        use super::super::capability::{CapabilitySupport, ModelCapability, ModelCapabilitySet};
        let set = ModelCapabilitySet::new().supported(ModelCapability::Text);
        assert!(set.require(&[ModelCapability::Text]).is_ok());
        assert_eq!(
            set.require(&[ModelCapability::Vision]).unwrap_err().kind,
            ProviderErrorKind::CapabilityUnsupported
        );
        let unknown =
            ModelCapabilitySet::new().with(ModelCapability::Tools, CapabilitySupport::Unknown);
        assert!(unknown.require(&[ModelCapability::Tools]).is_err());
    }
}
