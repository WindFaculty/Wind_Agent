//! Router service core (ADR-017): owns the logical-request lifecycle on top of
//! an injectable [`RouterBackend`] and the durable [`RequestRegistry`].
//!
//! `submit` admits a request idempotently and spawns exactly one runner; the
//! runner dispatches the backend on a blocking thread under a fencing
//! generation, streams canonical events into the registry and records the
//! single committed outcome. The router owns retry, fallback, health and
//! cooldown (ADR-017 §3.5(4)); the embedded gateway opens exactly one physical
//! attempt per dispatch and the client only reconnects.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::Connection;
use wind_model::application::{
    AttemptRecord, ConsumeOutcome, FailurePhase, GatewayConsumer, GatewayError, GatewayOutcome,
    ModelGatewayService,
};
use wind_model::domain::{
    CancelToken, CommitmentState, ModelRequest, ModelStreamEvent, ProviderError, ProviderErrorKind,
    Timestamp,
};

use crate::budget::{reserve_budget, BudgetLedger, CostEstimator};
use crate::dispatch::{
    classify_failure, transient_delay_ms, DispatchPolicy, DispatchScheduler, FailureClass,
};
use crate::metrics::{MetricsGauges, MetricsSnapshot};
use crate::persistence::StoreError;
use crate::pool::{AcquireOutcome, CredentialLease, CredentialPool};
use crate::protocol::{CreateRequest, RequestStatusResponse, SubmitOutcome};
use crate::retention::RetentionPolicy;
use crate::runner_support::{
    acquire_turn_until, await_dispatch, budget_exhausted_error, feed_pool_outcome,
    finalize_attempt_timeout, is_terminal, pool_error, quota_wait_error, sleep_backoff,
    stop_boundary, wait_for_pool_change, DispatchCompletion, TurnWait,
};
use crate::state::{RequestRegistry, RunInput};
use crate::timeout::{
    viable_attempt_budget, AttemptMonitor, AttemptProgress, RealClock, RouterClock, TimeoutKind,
    TimeoutProfile,
};
use crate::writer_lock::acquire;

/// Dispatch seam: production uses the `wind-model` gateway; tests inject
/// deterministic backends.
pub trait RouterBackend: Send + Sync {
    fn run(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError>;

    /// Phase 3 dispatch with the credential pool's selection. The default
    /// ignores the selection and delegates to [`RouterBackend::run`], so Phase
    /// 1/2 backends keep working unchanged; a credential-aware backend can
    /// resolve the key from the `credential_id` reference.
    fn run_with_credential(
        &self,
        _credential_id: Option<&str>,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        self.run(request, consumer, cancel)
    }
}

impl RouterBackend for ModelGatewayService {
    fn run(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        self.stream(request, consumer, cancel)
    }
}

/// Bridges the gateway consumer vocabulary into the registry event log and
/// observes cancellation so the backend aborts promptly.
struct RegistryConsumer {
    registry: Arc<RequestRegistry>,
    request_id: String,
    generation: u64,
    cancel: CancelToken,
    /// Phase 5 stream progress tracker for the attempt this consumer belongs to.
    progress: Option<Arc<AttemptProgress>>,
}

impl GatewayConsumer for RegistryConsumer {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let Some(progress) = &self.progress {
            progress.observe(event);
        }
        let sequence = self
            .registry
            .push_event(&self.request_id, self.generation, event.clone())
            .map_err(|error| {
                let mut provider_error = ProviderError::new(
                    ProviderErrorKind::ProviderInternal,
                    format!("router persistence failed: {error}"),
                );
                provider_error.retryable = false;
                provider_error
            })?;
        if sequence.is_none() {
            return Ok(ConsumeOutcome::Stop);
        }
        if self.cancel.is_cancelled() {
            Ok(ConsumeOutcome::Stop)
        } else {
            Ok(ConsumeOutcome::Continue)
        }
    }
}

/// Reload hook for the effective policy (P02 item 8). The production
/// implementation re-reads the router configuration file, revalidates it and
/// applies the reloadable knobs (quota, budget cap/in-flight) for future
/// admissions; it returns the new revision. It returns `Err` when the file
/// carries a change the hook cannot apply, so a reload never reports success
/// for a configuration that was not taken up. In-flight requests keep the
/// revision they were admitted under.
pub trait PolicyReload: Send + Sync {
    fn reload(&self) -> Result<u64, String>;
}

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

    pub fn timeout_profile(&self) -> TimeoutProfile {
        self.timeout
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

/// One runner per logical request: the Phase 4 wait-based dispatch loop.
///
/// The loop owns credential/key selection on top of the Phase 3 pool:
///
/// ```text
/// acquire fair transport turn -> select credential (excluding spent keys)
///   -> open one physical attempt (the only budget-consuming step)
///   -> blocking dispatch
///   -> classify the failure and either commit, terminate or wait + retry
/// ```
///
/// Waiting (cooldown/backoff) releases both the transport turn and the
/// credential lease, so a sleeping request holds no provider slot (the "wait
/// slot vs transport slot" separation). Every wait is cancellable and bounded
/// by the logical request deadline (Phase 5), which is never reset on retry.
///
/// Phase 5 adds the six-level time-bound hierarchy on top of the Phase 4 loop:
/// the fair transport turn is bounded (queue timeout), a physical attempt is
/// only opened when a minimum viable budget remains, and the attempt itself is
/// watched by [`AttemptMonitor`] so first-event/idle/attempt timeouts stop a
/// stalled stream and explain themselves with [`TimeoutDiagnostics`].
#[allow(clippy::too_many_arguments)]
async fn run_request(
    registry: Arc<RequestRegistry>,
    backend: Arc<dyn RouterBackend>,
    pool: Option<Arc<CredentialPool>>,
    scheduler: Arc<DispatchScheduler>,
    policy: DispatchPolicy,
    profile: TimeoutProfile,
    clock: Arc<dyn RouterClock>,
    budget: Option<Arc<BudgetLedger>>,
    estimator: Option<Arc<dyn CostEstimator>>,
    request_id: String,
) -> Result<(), StoreError> {
    let Some(scope) = registry.scope(&request_id)? else {
        return Ok(());
    };
    let deadline = scope.effective_deadline_utc();
    let cancel = registry.cancel_token(&request_id);
    let runner_started_monotonic = clock.monotonic_ms();
    let runner_started_at = clock.now_utc();
    let mut attempt_total: u32 = 0;
    let mut per_key: HashMap<String, u32> = HashMap::new();
    let mut all_attempts: Vec<AttemptRecord> = Vec::new();
    let mut last_error: Option<ProviderError> = None;

    // WP02: reserve before any dispatch. The hold lives for the whole logical
    // request so a bounded retry stays covered by the retry cushion. It settles
    // exactly once: with the observed usage on success, or with the reserved
    // upper bound (conservative) if the runner stops early for any reason.
    let mut budget_hold = match reserve_budget(&budget, &estimator, &scope, &request_id, policy) {
        Ok(hold) => hold,
        Err(error) => {
            registry.finish_failure(
                &request_id,
                registry.generation(),
                error,
                Vec::new(),
                false,
                None,
            )?;
            return Ok(());
        }
    };

    // Commit a request-level (queue/quota/logical) timeout: these are local
    // bounds, so they must never touch provider or credential health.
    loop {
        if is_terminal(&registry, &request_id)? {
            return Ok(());
        }
        if Timestamp::now_utc() >= deadline {
            stop_boundary(
                &registry,
                &request_id,
                clock.as_ref(),
                TimeoutKind::LogicalDeadlineExceeded,
                runner_started_at,
                runner_started_monotonic,
                &scope.model_id,
            )?;
            return Ok(());
        }

        // Session-fair transport turn. Held only across a real provider worker,
        // so a waiting request never occupies a slot. The wait itself is bounded
        // by the logical deadline (queue timeout).
        let turn = match acquire_turn_until(&scheduler, &scope.session_id, &cancel, deadline).await
        {
            TurnWait::Granted(turn) => turn,
            TurnWait::Cancelled => return Ok(()),
            TurnWait::Deadline => {
                stop_boundary(
                    &registry,
                    &request_id,
                    clock.as_ref(),
                    TimeoutKind::QueueTimeout,
                    runner_started_at,
                    runner_started_monotonic,
                    &scope.model_id,
                )?;
                return Ok(());
            }
        };

        // Credential selection (single shot; park on cooldown/concurrency).
        let mut lease: Option<CredentialLease> = None;
        let mut credential_ref: Option<String> = None;
        if let Some(pool) = &pool {
            let excluded: Vec<String> = per_key
                .iter()
                .filter(|(_, used)| **used >= policy.max_attempts_per_key)
                .map(|(id, _)| id.clone())
                .collect();
            match pool.acquire_excluding(
                &scope.model_id,
                scope.provider_id.as_deref(),
                &excluded,
                Timestamp::now_utc(),
            ) {
                AcquireOutcome::Acquired(held) => {
                    credential_ref = Some(held.credential_id().to_string());
                    lease = Some(held);
                }
                AcquireOutcome::Unavailable { error } => {
                    drop(turn);
                    let provider_error = if excluded.is_empty() {
                        pool_error(&error, &scope.model_id)
                    } else {
                        budget_exhausted_error(
                            last_error.as_ref(),
                            &scope.model_id,
                            "every credential spent its per-key attempt budget",
                        )
                    };
                    registry.finish_failure(
                        &request_id,
                        registry.generation(),
                        provider_error,
                        all_attempts,
                        false,
                        None,
                    )?;
                    return Ok(());
                }
                AcquireOutcome::Wait {
                    next_eligible_at_utc,
                    reason,
                } => {
                    drop(turn);
                    if next_eligible_at_utc >= deadline {
                        if attempt_total == 0 {
                            // Nothing dispatched yet and no budget to wait for
                            // the cooldown: report the concrete exhaustion
                            // (Phase 3 contract, preserved).
                            let error = CredentialPool::exhausted_error(
                                next_eligible_at_utc,
                                &scope.model_id,
                            );
                            registry.finish_failure(
                                &request_id,
                                registry.generation(),
                                error,
                                all_attempts,
                                false,
                                None,
                            )?;
                        } else {
                            // Already dispatched: the quota wait outlives the
                            // logical deadline. Typed `QuotaWaitTimeout`; no
                            // attempt is opened that cannot finish in time.
                            stop_boundary(
                                &registry,
                                &request_id,
                                clock.as_ref(),
                                TimeoutKind::QuotaWaitTimeout,
                                runner_started_at,
                                runner_started_monotonic,
                                &scope.model_id,
                            )?;
                        }
                        return Ok(());
                    }
                    let error = quota_wait_error(&next_eligible_at_utc, reason, &scope.model_id);
                    registry.wait_for_quota(
                        &request_id,
                        registry.generation(),
                        next_eligible_at_utc,
                        &error,
                    )?;
                    wait_for_pool_change(pool, next_eligible_at_utc, &cancel).await;
                    if is_terminal(&registry, &request_id)? {
                        return Ok(());
                    }
                    // Same as the backoff path below: a false here means "still
                    // parked" as often as it means "terminal", and abandoning a
                    // parked request loses it. Re-drive; the loop head re-checks.
                    let _ready = registry.activate_ready(&request_id)?;
                    continue;
                }
            }
        }

        // Pre-attempt feasibility (Phase 5 §4): never open a physical attempt
        // that cannot finish inside the logical deadline. This runs after a
        // queue/quota/backoff wait, so a request that just left a cooldown with
        // too little budget expires immediately instead of spending a provider
        // call (and tokens) for nothing.
        if !viable_attempt_budget(
            Timestamp::now_utc(),
            deadline,
            profile.min_viable_attempt_budget_ms,
        ) {
            drop(lease.take());
            drop(turn);
            stop_boundary(
                &registry,
                &request_id,
                clock.as_ref(),
                TimeoutKind::LogicalDeadlineExceeded,
                runner_started_at,
                runner_started_monotonic,
                &scope.model_id,
            )?;
            return Ok(());
        }

        // Dual attempt budget: total ceiling across every credential.
        if attempt_total >= policy.max_total_attempts {
            drop(lease.take());
            drop(turn);
            let error = budget_exhausted_error(
                last_error.as_ref(),
                &scope.model_id,
                "total attempt budget exhausted",
            );
            registry.finish_failure(
                &request_id,
                registry.generation(),
                error,
                all_attempts,
                false,
                None,
            )?;
            return Ok(());
        }

        // Open exactly one physical attempt; this is the only step that spends
        // the attempt budget.
        let Some(RunInput {
            model_request,
            generation,
            ..
        }) = registry.begin_run_scoped(&request_id, credential_ref.as_deref())?
        else {
            return Ok(());
        };
        attempt_total += 1;
        if let Some(id) = &credential_ref {
            *per_key.entry(id.clone()).or_insert(0) += 1;
        }

        // Phase 5: per-attempt progress tracker + timeout watchdog. The tracker
        // counts reasoning deltas as progress; the watchdog turns first-event,
        // idle and attempt ceilings into a typed stop.
        let progress = Arc::new(AttemptProgress::new(Arc::clone(&clock)));
        let monitor =
            AttemptMonitor::spawn(profile, Arc::clone(&progress), cancel.clone(), deadline);

        let dispatch_registry = Arc::clone(&registry);
        let dispatch_backend = Arc::clone(&backend);
        let dispatch_id = request_id.clone();
        let dispatch_cancel = cancel.clone();
        let dispatch_credential = credential_ref.clone();
        let dispatch_progress = Arc::clone(&progress);
        let handle = tokio::task::spawn_blocking(move || {
            let mut consumer = RegistryConsumer {
                registry: dispatch_registry,
                request_id: dispatch_id,
                generation,
                cancel: dispatch_cancel.clone(),
                progress: Some(dispatch_progress),
            };
            dispatch_backend.run_with_credential(
                dispatch_credential.as_deref(),
                &model_request,
                &mut consumer,
                &dispatch_cancel,
            )
        });

        let completion = await_dispatch(
            handle,
            &progress,
            &cancel,
            Duration::from_millis(profile.transport_cleanup_grace_ms),
        )
        .await;
        let timed_out = progress.timeout_kind();
        drop(monitor);

        // A worker that ignored cancellation past the cleanup grace is
        // abandoned: the request is finalized now, but the worker keeps its
        // transport turn and credential lease until it actually returns. This
        // is the hard bound that keeps physical provider concurrency at or
        // below the configured ceilings even when a provider hangs (a truly
        // stuck worker is only recovered by restarting the service).
        if let DispatchCompletion::Abandoned(handle) = completion {
            let abandoned_turn = turn;
            let abandoned_lease = lease.take();
            let metrics = Arc::clone(registry.metrics());
            metrics.abandoned_worker_started();
            tokio::spawn(async move {
                if let Err(error) = handle.await {
                    tracing::warn!(
                        component = "wind-router",
                        event = "router.abandoned_worker_failed",
                        error = %error,
                        "abandoned provider worker failed before retirement"
                    );
                }
                drop(abandoned_lease);
                drop(abandoned_turn);
                metrics.abandoned_worker_retired();
            });
            let kind = timed_out.unwrap_or(TimeoutKind::AttemptDurationTimeout);
            finalize_attempt_timeout(
                &registry,
                &request_id,
                generation,
                &progress,
                kind,
                &scope.model_id,
                all_attempts,
            )?;
            return Ok(());
        }

        // Feed the pool so a rate limit or auth failure changes future selection
        // and a success banks its observed usage, then release the transport turn
        // (and lease) *before* any sleep: a waiting request must not hold a
        // provider slot.
        feed_pool_outcome(
            pool.as_deref(),
            lease.as_ref(),
            &completion,
            timed_out,
            &scope.model_id,
        );
        drop(lease.take());
        drop(turn);
        match completion {
            DispatchCompletion::Finished(Ok(outcome)) => {
                all_attempts.extend(outcome.attempts.iter().cloned());
                let commitment_reason = match &outcome.response.commitment {
                    CommitmentState::Committed { reason, .. } => Some(*reason),
                    CommitmentState::Uncommitted => None,
                };
                // Settle the budget with the provider-reported cost when present;
                // otherwise keep the reserved upper bound (never under-count a
                // successful, potentially billable call). An estimated cost is
                // best-effort reporting, never a settlement (Phase 5 §6.3).
                budget_hold.settle(&outcome.response.usage);
                registry.finish_success(
                    &request_id,
                    generation,
                    outcome.response,
                    all_attempts,
                    outcome.committed,
                    commitment_reason,
                    outcome.instance_id,
                )?;
                return Ok(());
            }
            DispatchCompletion::Finished(Err(mut error)) => {
                all_attempts.extend(error.attempts.iter().cloned());
                if let Some(kind) = timed_out {
                    finalize_attempt_timeout(
                        &registry,
                        &request_id,
                        generation,
                        &progress,
                        kind,
                        &scope.model_id,
                        all_attempts,
                    )?;
                    return Ok(());
                }
                let last_attempt = error.attempts.iter().rev().find(|attempt| !attempt.skipped);
                let ambiguous = last_attempt.is_some_and(|attempt| {
                    attempt.provider_id != "scripted"
                        && matches!(
                            attempt.phase,
                            Some(FailurePhase::RequestSent | FailurePhase::StreamStarted)
                        )
                });
                let terminal_attempt = last_attempt
                    .and_then(|attempt| attempt.phase)
                    .is_some_and(FailurePhase::is_terminal);
                if terminal_attempt
                    || (ambiguous
                        && matches!(
                            error.error.kind,
                            ProviderErrorKind::Timeout
                                | ProviderErrorKind::Connection
                                | ProviderErrorKind::ProviderInternal
                                | ProviderErrorKind::ServiceUnavailable
                                | ProviderErrorKind::MalformedResponse
                                | ProviderErrorKind::StreamInterrupted
                                | ProviderErrorKind::Unknown
                        ))
                {
                    error.error.retryable = false;
                }
                last_error = Some(error.error.clone());
                let class = classify_failure(&error.error, error.committed);
                if !class.retryable() {
                    // Committed, invalid payload, context overflow, cancelled or
                    // an unfixable request/model failure: terminal now.
                    registry.finish_failure(
                        &request_id,
                        generation,
                        error.error,
                        all_attempts,
                        error.committed,
                        error.commitment_reason,
                    )?;
                    return Ok(());
                }

                let delay_ms = if class == FailureClass::Transient {
                    transient_delay_ms(policy, attempt_total, error.error.retry_after_ms)
                } else {
                    // Rate limits and auth failures move to another key (or a
                    // pool cooldown wait) immediately; Retry-After is honoured
                    // by the pool's cooldown, never shortened here.
                    0
                };
                let next = Timestamp::now_utc()
                    .plus_millis(delay_ms.min(i64::MAX as u64) as i64)
                    .unwrap_or(deadline);
                registry.schedule_retry(&request_id, generation, next, &error.error)?;
                if is_terminal(&registry, &request_id)? {
                    return Ok(());
                }
                if next >= deadline {
                    stop_boundary(
                        &registry,
                        &request_id,
                        clock.as_ref(),
                        TimeoutKind::QuotaWaitTimeout,
                        runner_started_at,
                        runner_started_monotonic,
                        &scope.model_id,
                    )?;
                    return Ok(());
                }
                if delay_ms > 0 {
                    sleep_backoff(next, &cancel).await;
                }
                // `activate_ready` transitions the request when its retry is due,
                // so the call stays; only its `false` branch was the bug. It is
                // false both when the request is terminal and when it is merely
                // still parked (backoff not elapsed, quota wait not due), and
                // returning here stranded the second case: nothing in the service
                // re-drives a parked request except `recover()` on restart, so the
                // client waited for an event that never came. The loop head
                // re-checks terminality and the deadline, so re-driving is safe
                // and re-parks properly instead of spinning.
                let _ready = registry.activate_ready(&request_id)?;
                continue;
            }
            DispatchCompletion::WorkerFailed(message) => {
                registry.finish_failure(
                    &request_id,
                    generation,
                    ProviderError::new(
                        ProviderErrorKind::ProviderInternal,
                        format!("router worker failed: {message}"),
                    ),
                    all_attempts,
                    false,
                    None,
                )?;
                return Ok(());
            }
            DispatchCompletion::Abandoned(_) => {
                // Handled above: the abandoned branch finalizes the request and
                // returns before pool feedback, keeping the worker's slot.
                unreachable!("abandoned completions are finalized before pool feedback");
            }
        }
    }
}
