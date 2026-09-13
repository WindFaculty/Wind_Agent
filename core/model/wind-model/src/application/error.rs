//! Gateway errors: canonical provider error plus attempt history and whether
//! the stream had already committed. Moved from `wind-model-gateway` at P05.

use crate::domain::{CommitmentReason, ProviderError, ProviderErrorKind};
use serde::{Deserialize, Serialize};
use wind_kernel::{ErrorCode, RuntimeError};

/// One physical attempt, recorded for persistence and evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptRecord {
    pub instance_id: String,
    pub model_id: String,
    pub provider_id: String,
    pub attempt: u32,
    pub committed: bool,
    #[serde(default)]
    pub error: Option<ProviderError>,
    pub elapsed_ms: u64,
    /// True when this attempt was a fallback candidate (not the primary).
    pub fallback: bool,
}

/// A gateway failure with full provenance. `committed` is true when visible
/// content (or an external action) had already been emitted; after that point
/// fallback and retry are forbidden.
#[derive(Debug, Clone, PartialEq)]
pub struct GatewayError {
    pub error: ProviderError,
    pub committed: bool,
    pub commitment_reason: Option<CommitmentReason>,
    pub attempts: Vec<AttemptRecord>,
}

impl GatewayError {
    pub fn new(error: ProviderError) -> Self {
        Self {
            error,
            committed: false,
            commitment_reason: None,
            attempts: Vec::new(),
        }
    }

    pub fn with_attempts(mut self, attempts: Vec<AttemptRecord>) -> Self {
        self.attempts = attempts;
        self
    }

    pub fn is_retryable(&self) -> bool {
        !self.committed && self.error.retryable
    }

    pub fn public_code(&self) -> ErrorCode {
        self.error.kind.public_code()
    }

    pub fn to_runtime_error(&self, correlation_id: &str) -> RuntimeError {
        let mut runtime = self.error.to_runtime_error(correlation_id);
        let mut details = runtime
            .details_safe
            .take()
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        details.insert(
            "committed".to_string(),
            serde_json::Value::Bool(self.committed),
        );
        details.insert(
            "attempts".to_string(),
            serde_json::Value::from(self.attempts.len() as u64),
        );
        if let Some(reason) = self.commitment_reason {
            details.insert(
                "commitment_reason".to_string(),
                serde_json::Value::String(format!("{reason:?}").to_lowercase()),
            );
        }
        runtime.details_safe = Some(serde_json::Value::Object(details));
        runtime
    }
}

impl From<ProviderError> for GatewayError {
    fn from(error: ProviderError) -> Self {
        GatewayError::new(error)
    }
}

impl std::fmt::Display for GatewayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} (committed={}, attempts={})",
            self.error,
            self.committed,
            self.attempts.len()
        )
    }
}

impl std::error::Error for GatewayError {}

/// Local pre-dispatch rejection kinds; these never touch the network.
pub fn preflight_error(kind: ProviderErrorKind, message: impl Into<String>) -> ProviderError {
    ProviderError::new(kind, message)
}
