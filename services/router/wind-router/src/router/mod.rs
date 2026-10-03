//! Router service core (ADR-017): owns the logical-request lifecycle on top of
//! an injectable [`RouterBackend`] and the durable [`RequestRegistry`].
//!
//! `submit` admits a request idempotently and spawns exactly one runner; the
//! runner dispatches the backend on a blocking thread under a fencing
//! generation, streams canonical events into the registry and records the
//! single committed outcome. The router owns retry, fallback, health and
//! cooldown (ADR-017 §3.5(4)); the embedded gateway opens exactly one physical
//! attempt per dispatch and the client only reconnects.
//!
//! Layout — one responsibility per file:
//!
//! ```text
//! router           RouterService: admission, recovery, status/cancel, accessors
//! router::backend  the two injectable seams (RouterBackend, PolicyReload)
//! router::runner   the per-request dispatch loop and its stream consumer
//! ```

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::Connection;
use wind_model::application::ModelGatewayService;
use wind_model::domain::{ProviderError, ProviderErrorKind, Timestamp};

use crate::budget::{BudgetLedger, CostEstimator};
use crate::dispatch::{DispatchPolicy, DispatchScheduler};
use crate::metrics::{MetricsGauges, MetricsSnapshot};
use crate::persistence::StoreError;
use crate::pool::CredentialPool;
use crate::protocol::{CreateRequest, RequestStatusResponse, SubmitOutcome};
use crate::retention::RetentionPolicy;
use crate::state::RequestRegistry;
use crate::timeout::{RealClock, RouterClock, TimeoutProfile};
use crate::writer_lock::acquire;

mod backend;
mod recovery;
mod runner;

pub use backend::{PolicyReload, RouterBackend};
use runner::run_request;

/// The router service. Cheap to clone-share behind an `Arc`.
pub struct RouterService {
    registry: Arc<RequestRegistry>,
    backend: Arc<dyn RouterBackend>,
    auth_token: Option<String>,
    pool: Option<Arc<CredentialPool>>,
    policy: DispatchPolicy,
    timeout: TimeoutProfile,
    clock: Arc<dyn RouterClock>,
    scheduler: Arc<DispatchScheduler>,
    retention: Option<RetentionPolicy>,
    budget: Option<Arc<BudgetLedger>>,
    estimator: Option<Arc<dyn CostEstimator>>,
    config_revision: Arc<AtomicU64>,
    reload: Option<Arc<dyn PolicyReload>>,
    _writer_lock: Option<Mutex<Connection>>,
}

impl RouterService {
    /// In-memory service (Phase 1 contract tests and unit tests).
    pub fn new(backend: Arc<dyn RouterBackend>, auth_token: Option<String>) -> Self {
        let policy = DispatchPolicy::default();
        Self {
            registry: Arc::new(RequestRegistry::new()),
            backend,
            auth_token,
            pool: None,
            policy,
            timeout: TimeoutProfile::default(),
            clock: Arc::new(RealClock),
            scheduler: Arc::new(DispatchScheduler::new(policy.max_transport_slots)),
            retention: None,
            budget: None,
            estimator: None,
            config_revision: Arc::new(AtomicU64::new(1)),
            reload: None,
            _writer_lock: None,
        }
    }

    /// Convenience constructor over the concrete `wind-model` gateway.
    pub fn with_gateway(gateway: Arc<ModelGatewayService>, auth_token: Option<String>) -> Self {
        Self::new(gateway, auth_token)
    }

    /// Durable service over a file-backed store. The startup recovery sweep runs
    /// immediately; call [`RouterService::resume`] once the service is behind an
    /// `Arc` to dispatch recovered requests.
    pub fn open(
        backend: Arc<dyn RouterBackend>,
        auth_token: Option<String>,
        db_path: impl AsRef<Path>,
    ) -> Result<Self, StoreError> {
        let writer_lock = acquire(db_path.as_ref())?;
        let mut service = Self::with_registry(
            backend,
            auth_token,
            Arc::new(RequestRegistry::open(db_path)?),
        )?;
        service._writer_lock = Some(Mutex::new(writer_lock));
        Ok(service)
    }

    pub fn open_in_memory(
        backend: Arc<dyn RouterBackend>,
        auth_token: Option<String>,
    ) -> Result<Self, StoreError> {
        Self::with_registry(backend, auth_token, Arc::new(RequestRegistry::in_memory()?))
    }

    pub fn with_registry(
        backend: Arc<dyn RouterBackend>,
        auth_token: Option<String>,
        registry: Arc<RequestRegistry>,
    ) -> Result<Self, StoreError> {
        registry.recover()?;
        let policy = DispatchPolicy::default();
        Ok(Self {
            registry,
            backend,
            auth_token,
            pool: None,
            policy,
            timeout: TimeoutProfile::default(),
            clock: Arc::new(RealClock),
            scheduler: Arc::new(DispatchScheduler::new(policy.max_transport_slots)),
            retention: None,
            budget: None,
            estimator: None,
            config_revision: Arc::new(AtomicU64::new(1)),
            reload: None,
            _writer_lock: None,
        })
    }

    /// Attach the Phase 3 credential pool. When present, every dispatch is
    /// gated by seven-step credential selection and quota-group coordination.
    pub fn with_pool(mut self, pool: CredentialPool) -> Self {
        self.pool = Some(Arc::new(pool));
        self
    }

    /// Override the Phase 4 dispatch policy (dual attempt budget, backoff,
    /// transport slot count and bounded-queue ceiling). Rebuilds the fair gate.
    pub fn with_dispatch_policy(mut self, policy: DispatchPolicy) -> Self {
        self.policy = policy;
        self.scheduler = Arc::new(DispatchScheduler::new(policy.max_transport_slots));
        self
    }

    pub fn dispatch_policy(&self) -> DispatchPolicy {
        self.policy
    }

    /// Override the Phase 5 time-bound profile (attempt / first-event / idle /
    /// cleanup grace / minimum viable attempt budget).
    pub fn with_timeout_profile(mut self, timeout: TimeoutProfile) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn timeout_profile(&self) -> &TimeoutProfile {
        &self.timeout
    }

    /// Attach the durable-data retention policy (terminal requests only).
    pub fn with_retention(mut self, retention: RetentionPolicy) -> Self {
        self.retention = Some(retention);
        self
    }

    pub fn retention(&self) -> Option<&RetentionPolicy> {
        self.retention.as_ref()
    }

    /// Attach the WP02 cost/budget ledger. Before a runner opens any physical
    /// attempt it reserves the estimated cost (`input + max_output` tokens
    /// against verified pricing) plus an optional retry cushion; a reservation
    /// that would cross the shared cap fails the logical request immediately.
    /// The estimator resolves a catalog model to verified USD; unknown pricing
    /// reserves zero and never invents a price.
    pub fn with_budget(
        mut self,
        ledger: Arc<BudgetLedger>,
        estimator: Arc<dyn CostEstimator>,
    ) -> Self {
        self.budget = Some(ledger);
        self.estimator = Some(estimator);
        self
    }

    /// The effective policy revision new admissions are pinned to.
    pub fn config_revision(&self) -> u64 {
        self.config_revision.load(Ordering::SeqCst)
    }

    /// Attach the reload hook and the starting revision (production build).
    pub fn with_reload(mut self, revision: u64, reload: Arc<dyn PolicyReload>) -> Self {
        self.config_revision = Arc::new(AtomicU64::new(revision.max(1)));
        self.reload = Some(reload);
        self
    }

    /// Reload the effective policy from the source configuration. Returns the
    /// new revision; `Err` when the hook could not apply the whole file, which
    /// the admin endpoint surfaces as a rejection rather than a success.
    /// `None` when no reload hook is attached (in-memory/unit services).
    pub fn reload(&self) -> Result<Option<u64>, String> {
        match &self.reload {
            Some(reload) => {
                let revision = reload.reload()?;
                self.config_revision
                    .store(revision.max(1), Ordering::SeqCst);
                Ok(Some(revision))
            }
            None => Ok(None),
        }
    }

    pub fn budget(&self) -> Option<&Arc<BudgetLedger>> {
        self.budget.as_ref()
    }

    /// Prune terminal requests according to the configured policy. Returns the
    /// number of deleted logical requests; `0` when no policy is attached.
    pub fn prune(&self) -> Result<u64, StoreError> {
        match &self.retention {
            Some(policy) => self.registry.prune(policy),
            None => Ok(0),
        }
    }

    /// Point-in-time counters + live gauges for `GET /metrics`.
    pub fn metrics_snapshot(&self) -> Result<MetricsSnapshot, StoreError> {
        let gauges = MetricsGauges {
            transport_in_flight: self.scheduler.in_flight() as u64,
            transport_waiters: self.scheduler.waiting() as u64,
            transport_capacity: self.scheduler.capacity() as u64,
            active_requests: self.registry.active_count()? as u64,
        };
        Ok(self.registry.metrics().snapshot(gauges))
    }

    /// Inject a time source. Production uses [`RealClock`]; a deterministic test
    /// can accelerate monotonic time to exercise long reasoning streams quickly.
    pub fn with_clock(mut self, clock: Arc<dyn RouterClock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn clock(&self) -> &Arc<dyn RouterClock> {
        &self.clock
    }

    /// Session-fair transport gate (diagnostics and tests).
    pub fn scheduler(&self) -> &Arc<DispatchScheduler> {
        &self.scheduler
    }

    pub fn registry(&self) -> &Arc<RequestRegistry> {
        &self.registry
    }

    pub fn pool(&self) -> Option<&Arc<CredentialPool>> {
        self.pool.as_ref()
    }

    /// Local token required by `/v1/*`; `None` disables authentication (only
    /// acceptable for a loopback-only smoke run).
    pub fn auth_token(&self) -> Option<&str> {
        self.auth_token.as_deref()
    }

    /// Spawn runners for every request the recovery sweep marked resumable.
    /// Must be called from within a Tokio runtime.
    pub fn resume(self: &Arc<Self>) {
        for entry in self.registry.take_resumable() {
            let service = Arc::clone(self);
            tokio::spawn(async move {
                while Timestamp::now_utc() < entry.ready_at {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                match service.registry.activate_ready(&entry.request_id) {
                    Ok(true) => {
                        let request_id = entry.request_id.clone();
                        if let Err(error) = run_request(
                            Arc::clone(&service.registry),
                            Arc::clone(&service.backend),
                            service.pool.clone(),
                            Arc::clone(&service.scheduler),
                            service.policy,
                            service.timeout,
                            Arc::clone(&service.clock),
                            service.budget.clone(),
                            service.estimator.clone(),
                            request_id.clone(),
                        )
                        .await
                        {
                            tracing::error!(
                                component = "wind-router",
                                event = "router.runner_failed",
                                request_id = %request_id,
                                error = %error,
                                "router runner stopped after a persistence failure"
                            );
                        }
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::error!(
                            component = "wind-router",
                            event = "router.recovery_activation_failed",
                            request_id = %entry.request_id,
                            error = %error,
                            "router recovery activation failed"
                        );
                    }
                }
            });
        }
    }

    /// `POST /v1/model-requests`: idempotent admission + runner spawn. Admission
    /// is bounded (Phase 4): over the configured queue ceiling the outcome is
    /// [`SubmitOutcome::Rejected`] and no runner is spawned.
    pub fn submit(&self, create: &CreateRequest) -> Result<SubmitOutcome, StoreError> {
        let outcome = self
            .registry
            .submit_bounded(create, Some(self.policy.max_pending_requests))?;
        if matches!(outcome, SubmitOutcome::Created(_)) {
            // P02 item 8: pin the effective policy revision at admission so the
            // audit trail records which policy an attempt ran under.
            if let Err(error) = self
                .registry
                .record_policy_revision(&create.request_id, self.config_revision())
            {
                let mut policy_error = ProviderError::new(
                    ProviderErrorKind::ProviderInternal,
                    "router policy revision could not be persisted",
                );
                policy_error.retryable = false;
                if let Err(cleanup_error) = self.registry.finish_failure(
                    &create.request_id,
                    self.registry.generation(),
                    policy_error,
                    Vec::new(),
                    false,
                    None,
                ) {
                    tracing::error!(
                        component = "wind-router",
                        event = "router.policy_cleanup_failed",
                        request_id = %create.request_id,
                        error = %cleanup_error,
                        "router request cleanup failed after policy persistence error"
                    );
                }
                return Err(error);
            }
            let registry = Arc::clone(&self.registry);
            let backend = Arc::clone(&self.backend);
            let pool = self.pool.clone();
            let scheduler = Arc::clone(&self.scheduler);
            let policy = self.policy;
            let timeout = self.timeout;
            let clock = Arc::clone(&self.clock);
            let budget = self.budget.clone();
            let estimator = self.estimator.clone();
            let request_id = create.request_id.clone();
            tokio::spawn(async move {
                let runner_request_id = request_id.clone();
                if let Err(error) = run_request(
                    registry, backend, pool, scheduler, policy, timeout, clock, budget, estimator,
                    request_id,
                )
                .await
                {
                    tracing::error!(
                        component = "wind-router",
                        event = "router.runner_failed",
                        request_id = %runner_request_id,
                        error = %error,
                        "router runner stopped after a persistence failure"
                    );
                }
            });
        }
        Ok(outcome)
    }

    pub fn status(&self, request_id: &str) -> Result<Option<RequestStatusResponse>, StoreError> {
        self.registry.status(request_id)
    }

    /// Idempotent cancellation; returns the current status.
    pub fn cancel(&self, request_id: &str) -> Result<Option<RequestStatusResponse>, StoreError> {
        self.registry.request_cancel(request_id)
    }
}
