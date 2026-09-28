//! `wind-router` — standalone model router service (ADR-017, Phase 1).
//!
//! The router owns the **logical request lifecycle** (queue -> dispatch ->
//! retry/fallback -> one committed outcome) and exposes it to Wind over a
//! loopback REST + SSE contract. Wind keeps owning the **task lifecycle**.
//!
//! Modules:
//!
//! ```text
//! protocol     wire DTOs (CreateRequest, RequestStatusResponse, RequestState)
//! pool         credential pool + quota-group coordinator + selection algorithm
//! dispatch     Phase 4 dispatch policy, failure table + session-fair gate
//! timeout      Phase 5 six-level time bounds + stream progress + typed stops
//! persistence  SQLite store: requests, attempts, events, ownership (WAL)
//! state        durable request registry + canonical event log (seq numbers)
//! router       RouterService, the RouterBackend seam and the runner
//! http         axum REST/SSE surface (GET/POST /v1/model-requests, /health/*)
//! client       RouterClient (HTTP/SSE) and RouterModelPort (ModelPort impl)
//! admin        blocking RouterAdmin facade for `wind router` diagnostics
//! progress     RouterProgress vocabulary + sink (Phase 6, secret-free)
//! report       redacted attempt-history diagnostics (Phase 6)
//! ids          monotonic IdSource for the standalone service
//! ```
//!
//! Phase 1 kept request state in memory; Phase 2 persists it in SQLite (WAL)
//! and recovers across restart: one logical request still has exactly one
//! committed outcome, but a crash mid-stream marks the attempt `UnknownOutcome`
//! and fails the request as interrupted instead of replaying it. Phase 3 adds
//! the shared credential pool: keys are selected by quota group, priority and
//! concurrency, cooldown per key/group, and a half-open probe lease that cannot
//! get stuck across a crash or restart.
//!
//! Phase 4 replaces the one-shot runner with a **wait-based dispatch loop**:
//! every failure is classified by the canonical [`ProviderErrorKind`], rate
//! limits and auth failures switch keys (cooldown/quarantine in the pool),
//! transient `5xx` failures retry with bounded exponential backoff + jitter,
//! and payload/context/committed failures are terminal immediately. The loop
//! enforces a dual attempt budget (total + per key), a bounded wait queue, a
//! cancellable sleep, and a session-fair transport gate that keeps "waiting"
//! strictly separate from "running". [`RequestState`] continues to make every
//! transition durable and fenced by the owner generation.
//!
//! Phase 5 replaces the single inherited 120s ceiling with the six-level
//! [`TimeoutProfile`] hierarchy: task and logical request deadlines, a per
//! attempt ceiling for long reasoning models, a first meaningful event bound, a
//! stream idle bound and a transport cleanup grace. [`AttemptProgress`] counts
//! reasoning/content/tool chunks as progress (internal events and keepalives do
//! not), and every stop commits a typed [`TimeoutDiagnostics`] explaining which
//! [`TimeoutKind`] fired with its timestamps and chunk counts. Queue/quota/
//! deadline timeouts are local and never degrade provider or credential health.
//!
//! [`ProviderErrorKind`]: wind_model::domain::ProviderErrorKind
//! [`RequestState`]: crate::RequestState

#![allow(clippy::result_large_err)]

pub mod admin;
pub mod budget;
pub mod budget_journal;
pub mod client;
pub mod credential_config;
pub mod dispatch;
pub mod fault;
pub mod http;
pub mod ids;
pub mod metrics;
mod network;
pub mod persistence;
pub mod pool;
pub mod production;
pub mod progress;
pub mod protocol;
pub mod quota_scope;
pub mod report;
pub mod retention;
pub mod router;
pub mod runner_support;
pub mod security;
pub mod state;
pub mod timeout;
mod writer_lock;

pub use admin::RouterAdmin;
pub use budget::{
    BudgetError, BudgetHold, BudgetJournal, BudgetJournalError, BudgetJournalState, BudgetLedger,
    BudgetPolicy, BudgetReservationEntry, BudgetSnapshot, CatalogCostEstimator, CostEstimator,
    Reservation, DEFAULT_BUDGET_CAP_USD, DEFAULT_MAX_INFLIGHT,
};
pub use budget_journal::{
    SqliteBudgetJournal, BUDGET_STATE_HELD, BUDGET_STATE_SETTLED, BUDGET_STATE_UNKNOWN,
};
pub use client::{RouterClient, RouterClientError, RouterModelPort, SseControl, StreamOutcome};
pub use credential_config::{CredentialConfig, QuotaPolicy};
pub use dispatch::{
    classify_failure, transient_delay_ms, DispatchPolicy, DispatchScheduler, FailureClass,
    TurnGuard,
};
pub use ids::RouterIdSource;
pub use metrics::{MetricsGauges, MetricsSnapshot, RouterMetrics};
pub use persistence::{
    PersistedAttempt, QuotaWindowStore, RequestStore, ResumeEntry, StoreError, ATTEMPT_UNKNOWN,
};
pub use pool::{
    AcquireOutcome, CredentialAction, CredentialAuditEvent, CredentialLease, CredentialPool,
    CredentialSnapshot, PoolError, PoolWaitReason, QuotaGroupSnapshot, QuotaWindow,
};
pub use production::{
    build_pool, build_service, summarize, validate_config, PooledGatewayBackend, ProductionError,
    QuotaWindowLayer, RouterConfig,
};
pub use progress::{RouterProgress, RouterProgressSink};
pub use protocol::{
    CreateRequest, ListRequestsResponse, RequestBudget, RequestState, RequestStatusResponse,
    SubmitOutcome, API_VERSION, API_VERSION_HEADER,
};
pub use quota_scope::{QuotaScope, QuotaScopeError};
pub use report::format_redacted_attempt_report;
pub use retention::RetentionPolicy;
pub use router::{PolicyReload, RouterBackend, RouterService};
pub use security::validate_bind_security;
pub use state::{RequestRegistry, RequestScope, RunInput};
pub use timeout::{
    is_meaningful_event, is_visible_output_event, viable_attempt_budget, AttemptProgress,
    RealClock, RouterClock, TimeoutDiagnostics, TimeoutHierarchy, TimeoutKind, TimeoutProfile,
};
