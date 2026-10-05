//! `wind-model` — the model capability core (P05).
//!
//! This crate owns everything that is true for every model provider:
//!
//! * [`domain`] — the canonical model protocol (requests, responses, stream
//!   events, errors), message vocabulary, capability model and the
//!   multi-instance provider/credential vocabulary;
//! * [`catalog`] — provider/model identity, capability metadata, pricing with
//!   provenance and the canonical [`ModelCostClass`] classification;
//! * [`ports`] — [`ports::ProviderPort`] (implemented by provider adapters)
//!   and [`ports::CredentialResolver`] (implemented by the composition root);
//! * [`routing`] — instance/route-candidate selection, model cost/access
//!   policy, provider health and circuit breaking, routing budget and bounded
//!   retry backoff;
//! * [`streaming`] — stream assembly, commitment and effective timeouts;
//! * [`application`] — the gateway pipeline (validate → resolve → gate →
//!   dispatch → normalize → reconcile), concurrency limits and metrics.
//!
//! Architecture gate (P05): `wind-model` must not depend on provider
//! implementations, transports (`reqwest`, `tokio`), storage (`rusqlite`) or
//! secret stores. The workspace dependency policy and
//! `services/router/wind-model/ARCHITECTURE.md` enforce this.
//!
//! The P05–P13 compatibility bridges (`wind-model-gateway`,
//! `wind-model-catalog`, `wind-contracts`) were removed at P13; callers import
//! `wind_model::*` directly.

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
    GatewayLimits, GatewayMetrics, GatewayOutcome, ModelAttemptEvent, ModelAttemptSink,
    ModelAttemptSinkError, ModelGatewayService, ModelProfileInstrumentation, NoAttemptSink, Permit,
    ProviderInstanceConfig, RetryPolicy,
};
pub use catalog::{
    CatalogError, ModelRecord, ProviderProtocol, ProviderRecord, ResolvedModel, StaticModelCatalog,
};
pub use domain::{
    AccessDecision, CancelToken, CanonicalToolCall, CapabilitySupport, ChatMessage, ChatRole,
    CommitmentReason, CommitmentState, ContentBlock, CostRoutingMode, CredentialError,
    CredentialMaterial, CredentialReference, CredentialScheme, FailureScope, FinishReason,
    GenerationOptions, ModelAccessSkipReason, ModelCapability, ModelCapabilitySet, ModelCostClass,
    ModelId, ModelPricing, ModelRequest, ModelResponse, ModelStreamEvent, PaidModelAuthorization,
    ProviderError, ProviderErrorKind, ProviderHealth, ProviderId, ProviderInstanceId,
    ProviderMetadata, ProviderOptions, RequestTimeouts, RetryDirective, StructuredOutputSpec,
    TokenBudget, ToolCallFragment, ToolCallStatus, ToolSchema, UnknownCostPolicy, Usage,
    MODEL_PROTOCOL_VERSION,
};
pub use ports::{AdapterRequest, CredentialResolver, ProviderPort, SinkOutcome, StreamSink};
pub use routing::{
    CandidateAccess, ModelAccessPolicy, ModelAccessPolicyHandle, PolicySnapshot,
    INITIAL_POLICY_REVISION,
};
pub use streaming::StreamAssembler;
