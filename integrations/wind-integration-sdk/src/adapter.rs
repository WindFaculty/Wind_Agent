//! The integration adapter trait and its call/outcome vocabulary.
//!
//! Adapters implement *mechanics* for one external integration. They never
//! authorize themselves: the execution gate calls an adapter only after
//! validation, authorization and a resource lease.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use wind_kernel::Timestamp;

use crate::contract::{ToolDefinition, VerificationSpec};
use crate::handshake::{Health, IntegrationHandshake};
use crate::receipt::ArtifactRef;

/// One invocation handed to an adapter by the gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterCall {
    pub operation_id: String,
    pub attempt_id: String,
    pub tool: String,
    pub tool_version: u32,
    pub arguments: Value,
}

/// A successful observation produced by an adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterObservation {
    pub external_operation_id: Option<String>,
    #[serde(default)]
    pub revisions: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    pub observed_at: Timestamp,
    #[serde(default)]
    pub payload: Value,
}

impl AdapterObservation {
    pub fn new(observed_at: Timestamp) -> Self {
        Self {
            external_operation_id: None,
            revisions: Vec::new(),
            artifacts: Vec::new(),
            observed_at,
            payload: Value::Null,
        }
    }
}

/// What an adapter reports back to the gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", tag = "outcome")]
pub enum AdapterOutcome {
    /// The operation completed with a verifiable observation.
    Completed { observation: AdapterObservation },
    /// The operation is correct but produced no external effect (a pure read).
    NoEffect { observed_at: Timestamp },
    /// The response was lost after the external system may have committed; the
    /// gate must reconcile by `external_operation_id` before deciding.
    Reconcile {
        external_operation_id: String,
        reason: String,
    },
    /// The environment changed (navigation, focus, DPI); reobserve instead of
    /// acting on a stale observation.
    Reobserve {
        reason: String,
        observation: AdapterObservation,
    },
    /// The operation is impossible or unsafe here (closed app, protected UI).
    Blocked { reason: String },
}

/// Typed adapter failure. `Crashed` and `Timeout` are recoverable at the host
/// level: the adapter is marked unhealthy but the host survives.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AdapterError {
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("invalid call: {0}")]
    Invalid(String),
    #[error("adapter crashed: {0}")]
    Crashed(String),
    #[error("adapter timed out after {ms} ms")]
    Timeout { ms: u64 },
    #[error("protocol error: {0}")]
    Protocol(String),
}

impl AdapterError {
    pub fn is_recoverable(&self) -> bool {
        matches!(
            self,
            AdapterError::Crashed(_) | AdapterError::Timeout { .. }
        )
    }
}

/// Result of postcondition verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", tag = "verification")]
pub enum VerificationResult {
    Satisfied,
    Failed { reason: String },
    Unverifiable { reason: String },
}

impl VerificationResult {
    pub fn is_satisfied(&self) -> bool {
        matches!(self, VerificationResult::Satisfied)
    }
}

/// Implemented by every integration (browser, desktop, MCP, script).
pub trait IntegrationAdapter {
    /// The handshake this adapter advertised at registration.
    fn handshake(&self) -> &IntegrationHandshake;

    /// The tools this adapter publishes, by capability.
    fn tools(&self) -> Vec<ToolDefinition>;

    /// Capability label used for discovery (e.g. `browser`, `desktop`).
    fn capability(&self) -> &str;

    /// Execute one call. Called only by the execution gate.
    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError>;

    /// Ensure the integration can accept a call (lazy process start or
    /// reconnect). The host calls this before the gate opens; a failure means
    /// the capability is unavailable right now, not that the tool is unknown.
    fn ensure_ready(&mut self) -> Result<(), AdapterError> {
        Ok(())
    }

    /// Liveness/health probe. It must never change external state.
    fn health_check(&mut self) -> Result<Health, AdapterError> {
        Ok(Health::Healthy)
    }

    /// Verify the tool's postcondition against the observed outcome.
    fn verify(&self, spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult;

    /// Reconcile an operation whose response was lost, by external id.
    fn reconcile(&mut self, external_operation_id: &str) -> Result<AdapterOutcome, AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "reconcile is not implemented for {external_operation_id}"
        )))
    }

    /// Reconcile a call that was interrupted before its receipt was durable
    /// (host crash or lost plugin). The adapter inspects the external state the
    /// call would have produced — it must not re-run the effect. An adapter
    /// that cannot prove the effect state returns `Unsupported`; the host then
    /// keeps the outcome UNKNOWN instead of guessing.
    fn reconcile_crash(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "crash reconciliation is not implemented for {}",
            call.tool
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recoverable_errors_are_classified() {
        assert!(AdapterError::Crashed("boom".to_string()).is_recoverable());
        assert!(AdapterError::Timeout { ms: 10 }.is_recoverable());
        assert!(!AdapterError::Unsupported("x".to_string()).is_recoverable());
    }
}
