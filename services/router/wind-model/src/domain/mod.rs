//! Canonical model domain (P05): protocol vocabulary, capability model,
//! multi-instance provider/credential types and pricing.
//!
//! This module is pure data + validation. It has no transport, no storage and
//! no credential store implementation.

pub mod access;
pub mod cancel;
pub mod capability;
pub mod credential;
pub mod error;
pub mod message;
pub mod pricing;
pub mod provenance;
pub mod provider;
pub mod request;
pub mod response;
pub mod stream;

pub use access::{
    AccessDecision, CostRoutingMode, ModelAccessSkipReason, ModelCostClass, ModelCostEvidence,
    PaidModelAuthorization, UnknownCostPolicy, DEFAULT_PRICING_TTL_MS,
};
pub use cancel::CancelToken;
pub use capability::{CapabilitySupport, ModelCapability, ModelCapabilitySet};
pub use credential::{CredentialError, CredentialMaterial, CredentialReference, CredentialScheme};
pub use error::{FailureScope, ProviderError, ProviderErrorKind, RetryDirective};
pub use message::{ChatMessage, ChatRole, ContentBlock, ToolSchema};
pub use pricing::{pricing_cost_class, CostEstimate, ModelPricing, Pricing};
pub use provenance::CallerProvenance;
pub use provider::{ModelId, ProviderHealth, ProviderId, ProviderInstanceId};
pub use request::{
    GenerationOptions, ModelRequest, ProviderOptions, RequestTimeouts, StructuredOutputSpec,
    TokenBudget, MODEL_PROTOCOL_VERSION,
};
pub use response::{
    CanonicalToolCall, CommitmentReason, CommitmentState, FinishReason, ModelResponse,
    ProviderMetadata, ToolCallFragment, ToolCallStatus, Usage,
};
pub use stream::ModelStreamEvent;

/// Kernel time type re-exported so core and adapters share one vocabulary.
pub use wind_kernel::time::Timestamp;
