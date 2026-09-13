//! Compatibility bridge (P05): the canonical model domain moved to
//! `wind-model` (`core/model/wind-model`).
//!
//! Every item is re-exported explicitly; no owner logic lives here. Existing
//! callers keep using `wind_contracts::model::...` until P11 dissolves this
//! module.

pub use wind_model::domain::{
    CancelToken, CanonicalToolCall, CapabilitySupport, CommitmentReason, CommitmentState,
    FinishReason, GenerationOptions, ModelCapability, ModelCapabilitySet, ModelRequest,
    ModelResponse, ModelStreamEvent, ProviderError, ProviderErrorKind, ProviderMetadata,
    ProviderOptions, RequestTimeouts, StructuredOutputSpec, TokenBudget, ToolCallFragment,
    ToolCallStatus, Usage, MODEL_PROTOCOL_VERSION,
};
