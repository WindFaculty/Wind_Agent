//! `wind-model` — the model capability core (P05).
//!
//! This crate owns everything that is true for every model provider:
//!
//! * [`domain`] — the canonical model protocol (requests, responses, stream
//!   events, errors), message vocabulary, capability model and the
//!   multi-instance provider/credential vocabulary;
//! * [`catalog`] — provider/model identity, capability metadata and pricing
//!   with provenance;
//! * [`ports`] — [`ports::ProviderPort`] (implemented by provider adapters)
//!   and [`ports::CredentialResolver`] (implemented by the composition root);
//! * [`routing`] — instance selection, provider-option protocol agreement and
//!   bounded retry backoff;
//! * [`streaming`] — stream assembly, commitment and effective timeouts;
//! * [`application`] — the gateway pipeline (validate → resolve → gate →
//!   dispatch → normalize → reconcile), concurrency limits and metrics.
//!
//! Architecture gate (P05): `wind-model` must not depend on provider
//! implementations (`wind-providers`), transports (`reqwest`, `tokio`),
//! storage (`rusqlite`) or credential stores (`wind-secrets`). The workspace
//! dependency policy and `core/model/wind-model/ARCHITECTURE.md` enforce this.
//!
//! Compatibility bridges (P05 → P13): `wind-model-gateway`,
//! `wind-model-catalog` and the `wind-contracts::{model,dto}` modules
//! re-export these items, so existing callers keep compiling unchanged.

#![allow(clippy::result_large_err)]

pub mod application;
pub mod catalog;
pub mod domain;
pub mod ports;
pub mod routing;
pub mod schema;
pub mod streaming;

pub use application::{
    AttemptRecord, BoundedSemaphore, ConsumeOutcome, GatewayConfig, GatewayConsumer, GatewayError,
    GatewayLimits, GatewayMetrics, GatewayOutcome, ModelGatewayService, Permit,
    ProviderInstanceConfig, RetryPolicy,
};
pub use catalog::{
    CatalogError, ModelRecord, ProviderProtocol, ProviderRecord, ResolvedModel, StaticModelCatalog,
};
pub use domain::{
    CancelToken, CanonicalToolCall, CapabilitySupport, ChatMessage, ChatRole, CommitmentReason,
    CommitmentState, ContentBlock, CredentialError, CredentialMaterial, CredentialReference,
    CredentialScheme, FinishReason, GenerationOptions, ModelCapability, ModelCapabilitySet,
    ModelId, ModelPricing, ModelRequest, ModelResponse, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderHealth, ProviderId, ProviderInstanceId, ProviderMetadata,
    ProviderOptions, RequestTimeouts, StructuredOutputSpec, TokenBudget, ToolCallFragment,
    ToolCallStatus, ToolSchema, Usage, MODEL_PROTOCOL_VERSION,
};
pub use ports::{AdapterRequest, CredentialResolver, ProviderPort, SinkOutcome, StreamSink};
pub use streaming::StreamAssembler;
