//! Compatibility re-export (P11): model domain is owned by
//! `wind-model::domain`.

pub use wind_model::domain::{
    CancelToken, CanonicalToolCall, CapabilitySupport, CommitmentReason, CommitmentState,
    FinishReason, GenerationOptions, ModelCapability, ModelCapabilitySet, ModelRequest,
    ModelResponse, ModelStreamEvent, ProviderError, ProviderErrorKind, ProviderMetadata,
    ProviderOptions, RequestTimeouts, StructuredOutputSpec, TokenBudget, ToolCallFragment,
    ToolCallStatus, Usage, MODEL_PROTOCOL_VERSION,
};
