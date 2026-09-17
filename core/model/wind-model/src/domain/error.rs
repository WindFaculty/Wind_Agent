//! Provider error taxonomy (G03 §12).
//!
//! Moved from `wind-contracts::model` at P05.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_kernel::{ErrorCode, RuntimeError};

/// Canonical provider error kinds. Exact names are part of the frozen contract;
/// new variants are additive and never rename existing ones.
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
    /// The provider itself is temporarily unavailable (HTTP 503, "stream
    /// failed: temporarily unavailable"). Provider scope: another provider may
    /// work immediately.
    ServiceUnavailable,
    /// The provider reports overload (HTTP 529, "overloaded"). Provider scope.
    Overloaded,
    /// A specific model is temporarily unavailable while the provider serves
    /// other models. Model scope.
    ModelUnavailable,
    /// A specific model does not exist for this provider. Model scope.
    ModelNotFound,
    /// The provider rejected the content by policy. Request scope.
    ContentFiltered,
    /// The provider violated the streaming protocol deterministically. Provider
    /// scope; never retried on the same route.
    ProtocolViolation,
    /// P36: no candidate is authorized/eligible under the model cost access
    /// policy (paid without authorization, or unknown pricing). Local policy
    /// decision; no network call happened.
    ModelAccessDenied,
}

impl ProviderErrorKind {
    pub const ALL: [ProviderErrorKind; 21] = [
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
        ProviderErrorKind::ServiceUnavailable,
        ProviderErrorKind::Overloaded,
        ProviderErrorKind::ModelUnavailable,
        ProviderErrorKind::ModelNotFound,
        ProviderErrorKind::ContentFiltered,
        ProviderErrorKind::ProtocolViolation,
        ProviderErrorKind::ModelAccessDenied,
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
            ProviderErrorKind::ServiceUnavailable => "SERVICE_UNAVAILABLE",
            ProviderErrorKind::Overloaded => "OVERLOADED",
            ProviderErrorKind::ModelUnavailable => "MODEL_UNAVAILABLE",
            ProviderErrorKind::ModelNotFound => "MODEL_NOT_FOUND",
            ProviderErrorKind::ContentFiltered => "CONTENT_FILTERED",
            ProviderErrorKind::ProtocolViolation => "PROTOCOL_VIOLATION",
            ProviderErrorKind::ModelAccessDenied => "MODEL_ACCESS_DENIED",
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
                | ProviderErrorKind::ServiceUnavailable
                | ProviderErrorKind::Overloaded
                | ProviderErrorKind::StreamInterrupted
                | ProviderErrorKind::MalformedResponse
        )
    }

    /// Public error code used when the error crosses into `RuntimeError`.
    pub const fn public_code(self) -> ErrorCode {
        match self {
            ProviderErrorKind::Authentication => ErrorCode::ProviderAuthentication,
            ProviderErrorKind::Permission => ErrorCode::PolicyDenied,
            ProviderErrorKind::RateLimit
            | ProviderErrorKind::Quota
            | ProviderErrorKind::Overloaded => ErrorCode::ProviderRateLimited,
            ProviderErrorKind::InvalidRequest | ProviderErrorKind::ContentFiltered => {
                ErrorCode::InvalidCommand
            }
            ProviderErrorKind::CapabilityUnsupported
            | ProviderErrorKind::ModelUnavailable
            | ProviderErrorKind::ModelNotFound => ErrorCode::CapabilityUnsupported,
            ProviderErrorKind::ModelAccessDenied => ErrorCode::PolicyDenied,
            ProviderErrorKind::ContextOverflow => ErrorCode::ContextOverflow,
            ProviderErrorKind::Timeout => ErrorCode::ProviderTimeout,
            ProviderErrorKind::Connection => ErrorCode::ProviderConnection,
            ProviderErrorKind::MalformedResponse
            | ProviderErrorKind::StreamInterrupted
            | ProviderErrorKind::ProtocolViolation => ErrorCode::ProviderMalformedStream,
            ProviderErrorKind::ProviderInternal | ProviderErrorKind::ServiceUnavailable => {
                ErrorCode::ProviderInternal
            }
            ProviderErrorKind::Cancelled => ErrorCode::Cancelled,
            ProviderErrorKind::Unknown => ErrorCode::Internal,
        }
    }

    /// What has to change for another attempt to be useful. This is the only
    /// routing input the router reads; it never inspects provider payloads.
    pub const fn failure_scope(self) -> FailureScope {
        match self {
            ProviderErrorKind::Authentication | ProviderErrorKind::Permission => {
                FailureScope::Credential
            }
            ProviderErrorKind::Quota => FailureScope::Credential,
            ProviderErrorKind::RateLimit => FailureScope::Provider,
            ProviderErrorKind::InvalidRequest
            | ProviderErrorKind::ContextOverflow
            | ProviderErrorKind::ContentFiltered
            | ProviderErrorKind::ModelAccessDenied
            | ProviderErrorKind::Cancelled => FailureScope::Request,
            ProviderErrorKind::CapabilityUnsupported
            | ProviderErrorKind::ModelUnavailable
            | ProviderErrorKind::ModelNotFound => FailureScope::Model,
            ProviderErrorKind::Timeout
            | ProviderErrorKind::Connection
            | ProviderErrorKind::MalformedResponse
            | ProviderErrorKind::StreamInterrupted
            | ProviderErrorKind::ProviderInternal
            | ProviderErrorKind::ServiceUnavailable
            | ProviderErrorKind::Overloaded
            | ProviderErrorKind::ProtocolViolation => FailureScope::Provider,
            ProviderErrorKind::Unknown => FailureScope::Global,
        }
    }

    /// Routing permissions for a canonical failure (spec §11).
    pub const fn retry_directive(self) -> RetryDirective {
        use ProviderErrorKind as K;
        match self {
            K::Timeout | K::Connection | K::ProviderInternal | K::ServiceUnavailable => {
                RetryDirective::RETRY_THEN_SWITCH
            }
            K::Overloaded => RetryDirective::RETRY_THEN_SWITCH,
            K::MalformedResponse | K::StreamInterrupted => RetryDirective::RETRY_THEN_SWITCH,
            K::CapabilityUnsupported | K::ModelUnavailable | K::ModelNotFound => {
                RetryDirective::SWITCH_MODEL
            }
            K::ContextOverflow => RetryDirective::SWITCH_MODEL,
            K::RateLimit => RetryDirective::SWITCH_PROVIDER,
            K::Unknown => RetryDirective::SWITCH_PROVIDER,
            K::ProtocolViolation => RetryDirective::NEVER,
            K::Authentication
            | K::Permission
            | K::Quota
            | K::InvalidRequest
            | K::ContentFiltered
            | K::ModelAccessDenied
            | K::Cancelled => RetryDirective::NEVER,
        }
    }

    /// Whether a failure counts toward the transient circuit breaker. Rate
    /// limits use their own cooldown; credential and request failures never
    /// degrade provider health (spec §19).
    pub const fn counts_toward_circuit_breaker(self) -> bool {
        matches!(
            self,
            ProviderErrorKind::Timeout
                | ProviderErrorKind::Connection
                | ProviderErrorKind::ProviderInternal
                | ProviderErrorKind::ServiceUnavailable
                | ProviderErrorKind::Overloaded
                | ProviderErrorKind::StreamInterrupted
                | ProviderErrorKind::MalformedResponse
        )
    }
}

/// Scope of a provider failure: how far the routing decision must move to have
/// a chance of succeeding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureScope {
    /// The exact request is invalid; no other route changes that.
    Request,
    /// The model is the problem; another model may work.
    Model,
    /// The provider is the problem; another provider may work.
    Provider,
    /// The credential is the problem; retrying is pointless.
    Credential,
    /// Unknown scope; only a different provider is worth trying.
    Global,
}

/// Routing permissions derived from a canonical failure. The router and the
/// gateway read only this structure, never raw provider errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryDirective {
    /// May the same provider+model+instance be attempted again?
    pub same_route: bool,
    /// May another model of the same provider be tried?
    pub same_provider_other_model: bool,
    /// May another provider be tried?
    pub other_provider: bool,
}

impl RetryDirective {
    pub const NEVER: Self = Self {
        same_route: false,
        same_provider_other_model: false,
        other_provider: false,
    };
    pub const SWITCH_MODEL: Self = Self {
        same_route: false,
        same_provider_other_model: true,
        other_provider: true,
    };
    pub const SWITCH_PROVIDER: Self = Self {
        same_route: false,
        same_provider_other_model: false,
        other_provider: true,
    };
    pub const RETRY_THEN_SWITCH: Self = Self {
        same_route: true,
        same_provider_other_model: true,
        other_provider: true,
    };

    /// No route change is allowed at all.
    pub const fn is_never(self) -> bool {
        !self.same_route && !self.same_provider_other_model && !self.other_provider
    }

    /// Any route change beyond this exact route is allowed.
    pub const fn allows_switch(self) -> bool {
        self.same_provider_other_model || self.other_provider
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
    /// Semantic inspection of the body belongs to the provider normalizer; this
    /// is the conservative default when no normalizer refined it.
    pub fn from_http_status(status: u16, provider_code: Option<&str>) -> Self {
        let kind = match status {
            401 => ProviderErrorKind::Authentication,
            403 => ProviderErrorKind::Permission,
            408 => ProviderErrorKind::Timeout,
            409 | 422 => ProviderErrorKind::InvalidRequest,
            429 => ProviderErrorKind::RateLimit,
            400 => match provider_code {
                Some("context_length_exceeded") => ProviderErrorKind::ContextOverflow,
                Some("model_not_found") => ProviderErrorKind::ModelNotFound,
                _ => ProviderErrorKind::InvalidRequest,
            },
            402 => ProviderErrorKind::Quota,
            503 => ProviderErrorKind::ServiceUnavailable,
            504 => ProviderErrorKind::Timeout,
            529 => ProviderErrorKind::Overloaded,
            _ if status >= 500 => ProviderErrorKind::ProviderInternal,
            _ => ProviderErrorKind::Unknown,
        };
        Self::new(kind, format!("provider returned HTTP {status}")).with_status(status)
    }

    pub fn cancelled() -> Self {
        Self::new(ProviderErrorKind::Cancelled, "request was cancelled")
    }

    /// Canonical failure scope (see [`FailureScope`]).
    pub fn scope(&self) -> FailureScope {
        self.kind.failure_scope()
    }

    /// Routing permissions for this failure. A kind marked non-retryable never
    /// permits a same-route retry, whatever the kind's default directive says.
    pub fn retry_directive(&self) -> RetryDirective {
        let mut directive = self.kind.retry_directive();
        if !self.retryable {
            directive.same_route = false;
        }
        directive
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

    #[test]
    fn auth_failures_have_credential_scope_and_never_retry() {
        for kind in [
            ProviderErrorKind::Authentication,
            ProviderErrorKind::Permission,
            ProviderErrorKind::Quota,
        ] {
            assert_eq!(kind.failure_scope(), FailureScope::Credential);
            assert_eq!(kind.retry_directive(), RetryDirective::NEVER);
        }
        let error = ProviderError::new(ProviderErrorKind::Authentication, "bad key");
        assert!(!error.retry_directive().allows_switch());
        assert!(!error.retry_directive().same_route);
    }

    #[test]
    fn model_failures_switch_model_but_not_the_same_route() {
        for kind in [
            ProviderErrorKind::ModelUnavailable,
            ProviderErrorKind::ModelNotFound,
            ProviderErrorKind::CapabilityUnsupported,
        ] {
            assert_eq!(kind.failure_scope(), FailureScope::Model);
            let directive = kind.retry_directive();
            assert!(!directive.same_route);
            assert!(directive.same_provider_other_model);
            assert!(directive.other_provider);
        }
    }

    #[test]
    fn rate_limit_cools_down_and_switches_provider() {
        let error = ProviderError::new(ProviderErrorKind::RateLimit, "slow down");
        assert_eq!(error.scope(), FailureScope::Provider);
        let directive = error.retry_directive();
        assert!(!directive.same_route, "the same route is rate limited");
        assert!(
            !directive.same_provider_other_model,
            "the provider shares one rate-limit pool"
        );
        assert!(directive.other_provider);
        assert!(!ProviderErrorKind::RateLimit.counts_toward_circuit_breaker());
    }

    #[test]
    fn transient_provider_failures_retry_then_switch() {
        for kind in [
            ProviderErrorKind::Timeout,
            ProviderErrorKind::Connection,
            ProviderErrorKind::ServiceUnavailable,
            ProviderErrorKind::Overloaded,
            ProviderErrorKind::ProviderInternal,
            ProviderErrorKind::StreamInterrupted,
            ProviderErrorKind::MalformedResponse,
        ] {
            assert_eq!(kind.failure_scope(), FailureScope::Provider);
            let directive = kind.retry_directive();
            assert!(directive.same_route, "{kind:?} may retry once");
            assert!(directive.same_provider_other_model);
            assert!(directive.other_provider);
            assert!(kind.counts_toward_circuit_breaker(), "{kind:?} counts");
        }
    }

    #[test]
    fn request_failures_never_retry_or_degrade_provider_health() {
        for kind in [
            ProviderErrorKind::InvalidRequest,
            ProviderErrorKind::ContextOverflow,
            ProviderErrorKind::ContentFiltered,
            ProviderErrorKind::Cancelled,
        ] {
            assert_eq!(kind.failure_scope(), FailureScope::Request);
            assert!(!kind.counts_toward_circuit_breaker());
        }
        assert_eq!(
            ProviderErrorKind::InvalidRequest.retry_directive(),
            RetryDirective::NEVER
        );
        assert!(
            !ProviderErrorKind::ContextOverflow
                .retry_directive()
                .same_route
        );
    }

    #[test]
    fn non_retryable_flag_forbids_same_route_retry() {
        let mut error = ProviderError::new(ProviderErrorKind::Timeout, "timeout");
        assert!(error.retry_directive().same_route);
        error.retryable = false;
        assert!(!error.retry_directive().same_route);
        // Switching is still governed by the kind: another provider may work.
        assert!(error.retry_directive().other_provider);
    }

    #[test]
    fn http_status_defaults_are_conservative() {
        assert_eq!(
            ProviderError::from_http_status(401, None).kind,
            ProviderErrorKind::Authentication
        );
        assert_eq!(
            ProviderError::from_http_status(503, None).kind,
            ProviderErrorKind::ServiceUnavailable
        );
        assert_eq!(
            ProviderError::from_http_status(504, None).kind,
            ProviderErrorKind::Timeout
        );
        assert_eq!(
            ProviderError::from_http_status(529, None).kind,
            ProviderErrorKind::Overloaded
        );
        assert_eq!(
            ProviderError::from_http_status(500, None).kind,
            ProviderErrorKind::ProviderInternal
        );
        assert_eq!(
            ProviderError::from_http_status(400, Some("model_not_found")).kind,
            ProviderErrorKind::ModelNotFound
        );
        assert_eq!(
            ProviderError::from_http_status(599, None).kind,
            ProviderErrorKind::ProviderInternal
        );
    }

    #[test]
    fn new_kinds_roundtrip_and_have_public_codes() {
        for kind in ProviderErrorKind::ALL {
            let raw = serde_json::to_string(&kind).unwrap();
            let parsed: ProviderErrorKind = serde_json::from_str(&raw).unwrap();
            assert_eq!(parsed, kind);
            assert!(!kind.as_str().is_empty());
            let _ = kind.public_code();
        }
        assert_eq!(
            ProviderErrorKind::ServiceUnavailable.public_code(),
            ErrorCode::ProviderInternal
        );
        assert_eq!(
            ProviderErrorKind::ModelNotFound.public_code(),
            ErrorCode::CapabilityUnsupported
        );
    }
}
