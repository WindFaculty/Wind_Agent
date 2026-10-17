//! Ports of the Local Decision Model.
//!
//! [`LocalModelRuntime`] is the engine contract: `desktop/14` benchmarks the
//! candidates and `desktop/15` implements the winner against this trait.
//! [`DecisionTraceStore`] is the durable contract implemented by the
//! persistence adapters (SQLite), never by this crate.

use crate::domain::{
    DecisionLogEntry, DecisionLogsQuery, DecisionMetrics, DecisionRecord, DecisionRecordsQuery,
    DecisionResult, LocalRuntimeInfo, LogLevel, RuntimeLoadQuery,
};

/// Errors a runtime or the decision service can answer with.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DecisionError {
    /// Nothing installed/selected: the honest `not_configured` answer.
    #[error("local model runtime is not configured: {reason}")]
    NotConfigured { reason: String },
    #[error("local model runtime `{name}` is not installed")]
    UnknownRuntime { name: String },
    #[error("local model runtime failed: {reason}")]
    Runtime { reason: String },
    #[error("decision trace store failed: {0}")]
    Store(String),
}

/// Result of probing an engine without loading it (health).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeProbe {
    /// Human-readable engine label (display only; never an engine choice).
    pub label: String,
    pub available: bool,
    /// Why the runtime is unavailable; required when `available` is false.
    pub reason: Option<String>,
    pub device: Option<String>,
    pub vram_mb: Option<i64>,
    pub context_window: Option<i64>,
    pub default_model: Option<String>,
}

/// One engine-agnostic decision request.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionRequest {
    pub kind: crate::domain::DecisionKind,
    pub input: String,
    pub timeout_ms: Option<u64>,
}

/// One engine-agnostic decision response.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionResponse {
    pub output: String,
    pub confidence: Option<f64>,
    pub result: DecisionResult,
    pub latency_ms: i64,
    pub telemetry: Option<TelemetrySample>,
}

/// Telemetry sample reported by an engine after a decision.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySample {
    pub decode_tps: Option<f64>,
    pub prefill_tps: Option<f64>,
    pub context_used_pct: Option<f64>,
    pub vram_used_mb: Option<i64>,
}

/// The engine port. Implemented by real engines in `desktop/15`; this branch
/// ships the two honest doubles in [`crate::runtimes`].
pub trait LocalModelRuntime: Send + Sync {
    /// Registry key.
    fn name(&self) -> &str;
    /// Health, without loading anything.
    fn probe(&self) -> RuntimeProbe;
    /// Load the model. On success the returned info is `ready` and carries a
    /// `last_loaded_at` timestamp.
    fn load(&self, request: &RuntimeLoadQuery) -> Result<LocalRuntimeInfo, DecisionError>;
    /// Unload the model and free its resources.
    fn unload(&self) -> Result<LocalRuntimeInfo, DecisionError>;
    /// Answer one decision request. Never falls back silently: unavailability
    /// is an error, and the service records the fallback.
    fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse, DecisionError>;
    /// Latest engine telemetry; all-`None` when the engine cannot report it.
    fn telemetry(&self) -> TelemetrySample;
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("decision trace store failed: {0}")]
pub struct TraceError(pub String);

impl TraceError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// The durable decision-trace port, implemented by `wind-adapters` over
/// SQLite. Nothing in this crate knows how rows are stored.
pub trait DecisionTraceStore: Send + Sync {
    fn append_decision(&self, record: &DecisionRecord) -> Result<(), TraceError>;
    fn list_decisions(
        &self,
        query: &DecisionRecordsQuery,
    ) -> Result<Vec<DecisionRecord>, TraceError>;
    fn append_log(&self, at: i64, level: LogLevel, message: &str) -> Result<(), TraceError>;
    fn list_logs(&self, query: &DecisionLogsQuery) -> Result<Vec<DecisionLogEntry>, TraceError>;
    fn append_telemetry(&self, at: i64, sample: &TelemetrySample) -> Result<(), TraceError>;
    /// Aggregated over committed rows only; `None` where no sample exists.
    fn metrics(&self) -> Result<DecisionMetrics, TraceError>;
}
