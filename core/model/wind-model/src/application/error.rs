//! Gateway errors: canonical provider error plus attempt history and whether
//! the stream had already committed. Moved from `wind-model-gateway` at P05.
//!
//! This module also owns the attempt *phase* model: where in the stream
//! lifecycle a failure happened. The phase is the input to the stream-safety
//! policy — after tool-call emission (or commitment) a route is never retried
//! or stitched (spec §23/§24).

use crate::domain::{
    CommitmentReason, ModelAccessSkipReason, ModelCostClass, ProviderError, ProviderErrorKind,
};
use serde::{Deserialize, Serialize};
use wind_kernel::{ErrorCode, RuntimeError};

/// How far a physical attempt progressed before failing. Ordered from
/// "nothing was sent" to "the stream is committed".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailurePhase {
    /// Rejected before dispatch (capability/budget/options/credential/health).
    NotDispatched,
    /// The adapter was called but no stream event was observed.
    RequestSent,
    /// The stream showed activity (reasoning/usage) without visible output.
    StreamStarted,
    /// Visible output was emitted; the stream is committed.
    PartialOutput,
    /// Tool-call fragments were emitted. The attempt is action-bearing and must
    /// never be retried or stitched onto another provider.
    ToolCallEmitted,
}

impl FailurePhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            FailurePhase::NotDispatched => "not_dispatched",
            FailurePhase::RequestSent => "request_sent",
            FailurePhase::StreamStarted => "stream_started",
            FailurePhase::PartialOutput => "partial_output",
            FailurePhase::ToolCallEmitted => "tool_call_emitted",
        }
    }

    /// Phases after which retry/fallback is forbidden.
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            FailurePhase::PartialOutput | FailurePhase::ToolCallEmitted
        )
    }
}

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
    /// True when the route was skipped without a dispatch (cooling down,
    /// circuit open, or a pre-dispatch rejection).
    #[serde(default)]
    pub skipped: bool,
    /// Where the attempt failed; `None` when it succeeded (not recorded).
    #[serde(default)]
    pub phase: Option<FailurePhase>,
    /// Canonical cost class of the route (P36 diagnostics; never a credential).
    #[serde(default)]
    pub cost_class: Option<ModelCostClass>,
    /// Why the cost/access policy skipped this route (P36 diagnostics).
    #[serde(default)]
    pub access_skip_reason: Option<ModelAccessSkipReason>,
}

impl AttemptRecord {
    /// Safe one-line summary for structured diagnostics; no credentials, no
    /// provider payload bodies.
    pub fn safe_summary(&self) -> serde_json::Value {
        let mut summary = serde_json::json!({
            "instance": self.instance_id,
            "provider": self.provider_id,
            "model": self.model_id,
            "attempt": self.attempt,
            "fallback": self.fallback,
            "skipped": self.skipped,
            "committed": self.committed,
            "elapsed_ms": self.elapsed_ms,
        });
        if let Some(error) = &self.error {
            summary["kind"] = serde_json::Value::String(error.kind.as_str().to_string());
            summary["message_safe"] = serde_json::Value::String(error.message_safe.clone());
            if let Some(status) = error.http_status {
                summary["http_status"] = serde_json::Value::from(status);
            }
            if let Some(code) = &error.provider_code {
                summary["provider_code"] = serde_json::Value::String(code.clone());
            }
            if let Some(retry_after) = error.retry_after_ms {
                summary["retry_after_ms"] = serde_json::Value::from(retry_after);
            }
        }
        if let Some(phase) = self.phase {
            summary["phase"] = serde_json::Value::String(phase.as_str().to_string());
        }
        if let Some(cost_class) = self.cost_class {
            summary["cost_class"] = serde_json::Value::String(cost_class.as_str().to_string());
        }
        if let Some(reason) = self.access_skip_reason {
            summary["access_skip_reason"] = serde_json::Value::String(reason.as_str().to_string());
        }
        summary
    }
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
    /// True when every compatible route was attempted or skipped and none
    /// succeeded: the deterministic `ProviderRoutesExhausted` outcome.
    pub exhausted: bool,
}

impl GatewayError {
    pub fn new(error: ProviderError) -> Self {
        Self {
            error,
            committed: false,
            commitment_reason: None,
            attempts: Vec::new(),
            exhausted: false,
        }
    }

    pub fn with_attempts(mut self, attempts: Vec<AttemptRecord>) -> Self {
        self.attempts = attempts;
        self
    }

    pub fn with_exhausted(mut self, exhausted: bool) -> Self {
        self.exhausted = exhausted;
        self
    }

    pub fn is_retryable(&self) -> bool {
        !self.committed && self.error.retryable && !self.exhausted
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
        if self.exhausted {
            details.insert("exhausted".to_string(), serde_json::Value::Bool(true));
            details.insert(
                "routes".to_string(),
                serde_json::Value::Array(
                    self.attempts
                        .iter()
                        .map(AttemptRecord::safe_summary)
                        .collect(),
                ),
            );
        }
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
            "{} (committed={}, exhausted={}, attempts={})",
            self.error,
            self.committed,
            self.exhausted,
            self.attempts.len()
        )
    }
}

impl std::error::Error for GatewayError {}

/// Local pre-dispatch rejection kinds; these never touch the network.
pub fn preflight_error(kind: ProviderErrorKind, message: impl Into<String>) -> ProviderError {
    ProviderError::new(kind, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(instance: &str, error: Option<ProviderError>, skipped: bool) -> AttemptRecord {
        AttemptRecord {
            instance_id: instance.to_string(),
            model_id: "m".to_string(),
            provider_id: "p".to_string(),
            attempt: 1,
            committed: false,
            error,
            elapsed_ms: 5,
            fallback: false,
            skipped,
            phase: Some(FailurePhase::RequestSent),
            cost_class: None,
            access_skip_reason: None,
        }
    }

    #[test]
    fn exhausted_diagnostics_contain_routes_and_no_secrets() {
        let error = GatewayError {
            error: ProviderError::new(ProviderErrorKind::ServiceUnavailable, "HTTP 503"),
            committed: false,
            commitment_reason: None,
            attempts: vec![
                record(
                    "a",
                    Some(ProviderError::new(ProviderErrorKind::Timeout, "t")),
                    false,
                ),
                record("b", None, true),
            ],
            exhausted: true,
        };
        let runtime = error.to_runtime_error("corr_x");
        let details = runtime.details_safe.as_ref().unwrap();
        assert_eq!(details["exhausted"], serde_json::Value::Bool(true));
        let routes = details["routes"].as_array().unwrap();
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0]["kind"], "TIMEOUT");
        assert_eq!(routes[1]["skipped"], serde_json::Value::Bool(true));
        let serialized = serde_json::to_string(&runtime).unwrap().to_lowercase();
        assert!(!serialized.contains("bearer"));
        assert!(!serialized.contains("api_key"));
        assert!(!serialized.contains("authorization"));
    }

    #[test]
    fn non_exhausted_errors_do_not_payload_routes() {
        let error = GatewayError::new(ProviderError::new(
            ProviderErrorKind::Authentication,
            "bad key",
        ));
        assert!(!error.is_retryable());
        let runtime = error.to_runtime_error("corr_x");
        let details = runtime.details_safe.unwrap();
        assert!(details.get("exhausted").is_none());
        assert!(details.get("routes").is_none());
    }

    #[test]
    fn tool_call_phase_is_terminal() {
        assert!(FailurePhase::ToolCallEmitted.is_terminal());
        assert!(FailurePhase::PartialOutput.is_terminal());
        assert!(!FailurePhase::StreamStarted.is_terminal());
        assert!(!FailurePhase::RequestSent.is_terminal());
        assert!(!FailurePhase::NotDispatched.is_terminal());
    }
}
