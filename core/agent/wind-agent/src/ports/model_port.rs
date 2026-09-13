//! Model interaction port.
//!
//! The agent composes a [`ModelRequest`] and receives canonical responses and
//! stream events. It never knows which provider, transport or credential
//! served the request — routing, retry, fallback and parsing stay behind this
//! port.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_contracts::model::{
    CancelToken, CommitmentReason, ModelRequest, ModelResponse, ModelStreamEvent, ProviderError,
};
use wind_domain::RuntimeError;

/// Consumer of canonical stream events (CLI renderer, tests).
pub trait ModelStreamConsumer: Send {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError>;
}

/// Whether the stream consumer wants the request to continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumeOutcome {
    Continue,
    Stop,
}

/// One physical attempt, recorded for persistence and evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptSummary {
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

/// Successful model execution.
#[derive(Debug, Clone)]
pub struct ModelOutcome {
    pub response: ModelResponse,
    pub instance_id: String,
    pub attempts: Vec<AttemptSummary>,
    pub committed: bool,
}

/// A model failure with full provenance. `committed` is true when visible
/// content had already been emitted; after that point retry is forbidden.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelError {
    pub error: ProviderError,
    pub committed: bool,
    pub commitment_reason: Option<CommitmentReason>,
    pub attempts: Vec<AttemptSummary>,
}

impl ModelError {
    pub fn to_runtime_error(&self, correlation_id: &str) -> RuntimeError {
        let mut runtime = self.error.to_runtime_error(correlation_id);
        let mut details = runtime
            .details_safe
            .take()
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        details.insert("committed".to_string(), Value::Bool(self.committed));
        details.insert(
            "attempts".to_string(),
            Value::from(self.attempts.len() as u64),
        );
        if let Some(reason) = self.commitment_reason {
            details.insert(
                "commitment_reason".to_string(),
                Value::String(format!("{reason:?}").to_lowercase()),
            );
        }
        runtime.details_safe = Some(Value::Object(details));
        runtime
    }
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} (committed={}, attempts={})",
            self.error,
            self.committed,
            self.attempts.len()
        )
    }
}

impl std::error::Error for ModelError {}

/// Resolved catalog metadata the agent needs to build context and persist the
/// request route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModelInfo {
    pub model_id: String,
    pub provider_id: String,
    pub provider_model_id: String,
    /// `None` means the limit is unknown; the context port must not guess.
    pub context_limit: Option<u64>,
}

/// A configured provider instance (used to persist the instance that will
/// serve the request before dispatch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInstanceInfo {
    pub instance_id: String,
    pub model_id: String,
}

/// Pricing provenance recorded with usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PricingInfo {
    pub source: String,
    pub version: Option<String>,
}

/// Port implemented by the composition root: the single model entry point.
pub trait ModelPort: Send + Sync {
    /// Resolve catalog metadata for a model id.
    fn resolve(&self, model_id: &str) -> Result<ResolvedModelInfo, RuntimeError>;

    /// The configured instance that will serve `model_id`, when one is known.
    fn instance_id_for_model(&self, model_id: &str) -> Option<String>;

    /// Pricing provenance for a model, when the catalog has one.
    fn pricing(&self, model_id: &str) -> Option<PricingInfo>;

    /// Execute one model request, streaming canonical events to `consumer`.
    fn stream(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> Result<ModelOutcome, ModelError>;
}
