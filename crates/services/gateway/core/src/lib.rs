//! WindAgent V2 model gateway (MOD-MODEL-001).
//!
//! One canonical request/event contract (DES-G3-050), three protocol adapters
//! (DES-G3-051), retry and circuit-breaker scheduling (DES-G3-052), a merged
//! provider/model catalogue (DES-G3-053) and usage accounting (DES-G3-054).

pub mod adapters;
pub mod auto;
pub mod budget;
pub mod catalog;
mod codex;
pub mod credentials;
pub mod decision;
pub mod error;
mod ledger;
mod live;
pub mod local;
pub mod loopback;
pub mod ollama;
pub mod providers;
pub mod ratelimit;
pub mod safety;
pub mod scheduler;
pub mod search;
mod service;
pub mod sse;
pub mod translate;
/// The request and event types of a call.
pub mod types {
    pub use windagent_gateway_api::{
        AutoResolution, AutoResolveInput, CallMeta, FinishReason, ImageSource, Message, ModelEvent,
        ModelGateway, ModelRequest, ModelStream, Part, ReasoningEffort, RerouteCause, Role,
        SpendScope, ToolChoice, ToolKindIr, ToolSpec, Usage, UsageSource,
    };
}

pub use auto::classify_deterministic;
pub use budget::{
    BudgetLedger, MemoryBudgetLedger, OPENROUTER_MODELS_URL, OpenRouterPriceCache, Price,
    PriceTable, binding_budget, budget_applies, budget_denied, budget_identity, budget_scope_rank,
    format_usd, parse_openrouter_models_prices, parse_usd_micros, usd_per_token_to_micros_per_mtok,
};
pub use catalog::{
    CatalogError, CatalogModel, DEFAULT_CONTEXT_WINDOW, ModelCatalogEntry, ModelKind,
    infer_google_protocol, infer_opencode_protocol, parse_protocol_hint,
};
pub use credentials::{
    CredentialSource, KeyError, MemoryCredentials, PlatformCredentials, normalise_key,
};
pub use decision::{
    DecisionAnswer, DecisionClient, DecisionError, DecisionQuestion, DecisionRequest,
    DecisionResult, HttpDecisionClient,
};
pub use error::{GatewayError, parse_retry_after};
pub use ledger::SqliteBudgetLedger;
pub use loopback::{
    LoopbackGateway, LoopbackLease, LoopbackRun, MAX_REQUEST_BODY_BYTES, TOKEN_BYTES,
};
pub use ollama::OllamaPullProgress;
pub use providers::{
    CODEX_PROVIDER_ID, DEFAULT_IDLE_TIMEOUT, OllamaModelInfo, Provider, ReasoningReplay,
};
pub use ratelimit::{
    QuotaDimension, QuotaViolation, RateLimitNotice, RateLimitTracker, next_pacific_midnight_ms,
    pacific_day_key, pacific_day_start_ms, parse_google_retry_delay, parse_rate_limit_response,
};
pub use scheduler::{
    DiagnosticEvent, DiagnosticEventSink, Gateway, GatewayConfig, GatewayCounters,
    GatewayDiagnostics, GatewayPolicy, GatewayPolicySnapshot, ModelBreakerSnapshot, NoopUsageSink,
    ProviderQuarantineSnapshot, RateLimitSnapshot, UsageRecord, UsageSink,
};
pub use types::{
    AutoResolution, AutoResolveInput, CallMeta, FinishReason, ImageSource, Message, ModelEvent,
    ModelGateway, ModelRequest, ModelStream, Part, ReasoningEffort, RerouteCause, Role, SpendScope,
    ToolChoice, ToolKindIr, ToolSpec, Usage, UsageSource,
};
pub use windagent_gateway_api::{LiveError, LiveEvent, LiveSocket, ModelService};
pub use windagent_model_routing::{
    CallerKind as AutoCaller, Cause as AutoRoutingCause, Classifier as AutoRoutingClassifier,
    Condition as AutoRoutingCondition, Config as AutoRoutingConfig,
    Decision as AutoRoutingDecision, Mode as AutoRoutingMode, ModelRef as AutoRoutingModelRef,
    Otherwise as AutoRoutingOtherwise, Problem as AutoRoutingProblem, Rule as AutoRoutingRule,
    Strength as AutoRoutingStrength, TaskKind as AutoRoutingTaskKind, Tiers as AutoRoutingTiers,
    TurnFacts as AutoTurnFacts, validate as validate_auto_routing,
};
