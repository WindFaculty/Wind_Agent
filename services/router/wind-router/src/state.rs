//! Durable request lifecycle store (ADR-017 Phase 2).
//!
//! One logical request maps to one `router_requests` row: the state machine
//! (`Queued -> Running -> Succeeded/Failed/Cancelled/Expired`, with
//! `WaitingRetry` and `RecoveryRequired`), an append-only event log whose
//! position is the SSE sequence number, attempt provenance, the deadline and an
//! owner generation (fencing token).
//!
//! All state lives in the SQLite [`RequestStore`]; the registry only caches the
//! live cancellation tokens and the SSE wake-up handle. A write carries the
//! generation it was dispatched under: an attempt from an older generation can
//! never append an event or commit an outcome for a newer one.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use wind_model::application::AttemptRecord;
use wind_model::domain::{
    CancelToken, CommitmentReason, ModelRequest, ModelResponse, ModelStreamEvent, ProviderError,
    ProviderErrorKind, Timestamp, TokenBudget,
};

use crate::metrics::RouterMetrics;
use crate::persistence::{
    NewRequest, PersistedAttempt, RequestStore, ResumeEntry, StoreError, StoredRequest,
    ATTEMPT_FAILED, ATTEMPT_INTERRUPTED,
};
use crate::protocol::{CreateRequest, RequestState, RequestStatusResponse, SubmitOutcome};
use crate::retention::RetentionPolicy;

/// Ownership row key for the single router instance.
const SERVICE_ID: &str = "wind-router";
const LEASE_SECONDS: i64 = 3_600;

/// Everything the runner needs to dispatch one logical request.
pub struct RunInput {
    pub model_request: ModelRequest,
    pub cancel: CancelToken,
    pub time_budget_ms: Option<u64>,
    /// Fencing token this dispatch writes under.
    pub generation: u64,
}

/// Immutable routing scope of one logical request, read once per runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestScope {
    pub model_id: String,
    pub provider_id: Option<String>,
    /// Session that submitted the request; drives the Phase 4 fairness gate.
    pub session_id: String,
    /// Absolute logical request deadline (starts at acceptance, never resets).
    pub deadline_utc: Timestamp,
    /// Wind-supplied task deadline from above, when present. The effective
    /// deadline is the earlier of this and `deadline_utc` (Phase 5).
    pub task_deadline_utc: Option<Timestamp>,
    /// Original time budget, used to arm the expiry supervisor.
    pub time_budget_ms: Option<u64>,
    /// Token budget of the request; the budget ledger reserves against
    /// `max_input_tokens`/`max_output_tokens` before dispatch (WP02).
    pub token_budget: TokenBudget,
}

impl RequestScope {
    /// The effective logical deadline: the earlier of the request budget and
    /// the task deadline supplied from above.
    pub fn effective_deadline_utc(&self) -> Timestamp {
        match self.task_deadline_utc {
            Some(task) if task < self.deadline_utc => task,
            _ => self.deadline_utc,
        }
    }
}

/// Shared durable registry. All mutations publish one wake-up so SSE readers
/// observe new events and terminal transitions without polling.
pub struct RequestRegistry {
    store: Arc<RequestStore>,
    generation: AtomicU64,
    tokens: Mutex<HashMap<String, CancelToken>>,
    resumable: Mutex<Vec<ResumeEntry>>,
    notify: Arc<Notify>,
    metrics: Arc<RouterMetrics>,
}

impl Default for RequestRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestRegistry {
    /// In-memory registry (Phase 1 unit tests and the deterministic contract).
    pub fn new() -> Self {
        Self::in_memory().expect("in-memory request store opens")
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        Ok(Self::with_store(Arc::new(RequestStore::open_in_memory()?)))
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Ok(Self::with_store(Arc::new(RequestStore::open(path)?)))
    }

    pub fn with_store(store: Arc<RequestStore>) -> Self {
        Self {
            store,
            generation: AtomicU64::new(1),
            tokens: Mutex::new(HashMap::new()),
            resumable: Mutex::new(Vec::new()),
            notify: Arc::new(Notify::new()),
            metrics: Arc::new(RouterMetrics::default()),
        }
    }

    /// Share one metrics registry with the service that owns this registry.
    pub fn with_metrics(mut self, metrics: Arc<RouterMetrics>) -> Self {
        self.metrics = metrics;
        self
    }

    /// Process-wide router counters.
    pub fn metrics(&self) -> &Arc<RouterMetrics> {
        &self.metrics
    }

    /// Wake-up handle for SSE streams (see the replay-then-live loop).
    pub fn notify_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    pub fn store(&self) -> &Arc<RequestStore> {
        &self.store
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn lock_tokens(&self) -> std::sync::MutexGuard<'_, HashMap<String, CancelToken>> {
        self.tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_resumable(&self) -> std::sync::MutexGuard<'_, Vec<ResumeEntry>> {
        self.resumable
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn token(&self, request_id: &str) -> CancelToken {
        let mut tokens = self.lock_tokens();
        tokens.entry(request_id.to_string()).or_default().clone()
    }

    /// Idempotent admission. Same key + same payload hash returns the existing
    /// request; same key + different hash is a conflict.
    pub fn submit(&self, create: &CreateRequest) -> Result<SubmitOutcome, StoreError> {
        self.submit_bounded(create, None)
    }

    /// `submit` with the Phase 4 bounded-queue ceiling: when the number of
    /// non-terminal requests is already at `max_active`, a new logical request
    /// is rejected (retryable overload) instead of being queued. Existing
    /// idempotent replays still resolve normally, so a client can always query
    /// the state of a request it already submitted.
    pub fn submit_bounded(
        &self,
        create: &CreateRequest,
        max_active: Option<usize>,
    ) -> Result<SubmitOutcome, StoreError> {
        if create.payload_hash.trim().is_empty() {
            return Err(StoreError::InvalidState(
                "payload_hash must be non-empty".to_string(),
            ));
        }
        if create.payload_hash != create.canonical_hash() {
            return Err(StoreError::InvalidState(
                "payload_hash does not match the canonical request payload".to_string(),
            ));
        }
        if let Some(existing) = self.store.get_by_idempotency(&create.idempotency_key)? {
            return self.classify(existing, create);
        }
        if let Some(existing) = self.store.get_request(&create.request_id)? {
            return self.classify(existing, create);
        }
        if let Some(max_active) = max_active {
            if self.store.count_non_terminal()? >= max_active {
                self.metrics.request_rejected_full();
                return Ok(SubmitOutcome::Rejected {
                    reason: format!(
                        "router wait queue is full ({max_active} non-terminal requests); retry later"
                    ),
                });
            }
        }

        let now = Timestamp::now_utc();
        let payload_json = serde_json::to_string(create)?;
        self.store.insert_request(&NewRequest {
            request_id: &create.request_id,
            idempotency_key: &create.idempotency_key,
            payload_hash: &create.payload_hash,
            payload_json: &payload_json,
            created_at: now,
            deadline: deadline_for(create, now),
            generation: self.generation(),
        })?;
        let stored = self
            .store
            .get_request(&create.request_id)?
            .ok_or_else(|| StoreError::NotFound(create.request_id.clone()))?;
        self.metrics.request_submitted();
        self.notify.notify_waiters();
        Ok(SubmitOutcome::Created(self.status_of(&stored)?))
    }

    fn classify(
        &self,
        existing: StoredRequest,
        create: &CreateRequest,
    ) -> Result<SubmitOutcome, StoreError> {
        if existing.payload_hash == create.payload_hash {
            self.metrics.idempotent_replay();
            Ok(SubmitOutcome::Existing(self.status_of(&existing)?))
        } else {
            Ok(SubmitOutcome::Conflict {
                request_id: existing.request_id,
                existing_payload_hash: existing.payload_hash,
                incoming_payload_hash: create.payload_hash.clone(),
            })
        }
    }

    /// Pin the effective policy revision at admission (P02 item 8).
    pub fn record_policy_revision(
        &self,
        request_id: &str,
        revision: u64,
    ) -> Result<(), StoreError> {
        self.store.set_policy_revision(request_id, revision)
    }

    /// Move a freshly accepted request to `Running`, open its attempt row and
    /// hand the runner its dispatch input. Fenced by the current generation.
    pub fn begin_run(&self, request_id: &str) -> Result<Option<RunInput>, StoreError> {
        self.begin_run_scoped(request_id, None)
    }

    /// `begin_run` variant that records the credential pool's selection on the
    /// attempt row. `None` keeps the Phase 1/2 `router-managed` reference when no
    /// pool is configured.
    pub fn begin_run_scoped(
        &self,
        request_id: &str,
        credential_ref: Option<&str>,
    ) -> Result<Option<RunInput>, StoreError> {
        let Some(stored) = self.store.get_request(request_id)? else {
            return Ok(None);
        };
        let create: CreateRequest = serde_json::from_str(&stored.payload_json)?;
        let generation = self.generation();
        let provider_id = create
            .provider_id
            .clone()
            .unwrap_or_else(|| "router".to_string());
        let cancel = self.token(request_id);
        let opened = self.store.begin_run(
            request_id,
            generation,
            &provider_id,
            &create.model_id,
            credential_ref.unwrap_or("router-managed"),
            Timestamp::now_utc(),
        )?;
        if opened.is_none() {
            return Ok(None);
        }
        self.metrics.attempt_opened();
        self.notify.notify_waiters();
        Ok(Some(RunInput {
            model_request: create.to_model_request(),
            cancel,
            time_budget_ms: create.budget.time_budget_ms,
            generation,
        }))
    }

    /// The selection scope for one request: `(model_id, provider_id, deadline)`.
    /// Used by the Phase 3 quota dispatcher before any attempt is opened.
    pub fn quota_scope(
        &self,
        request_id: &str,
    ) -> Result<Option<(String, Option<String>, Timestamp)>, StoreError> {
        let Some(stored) = self.store.get_request(request_id)? else {
            return Ok(None);
        };
        let create: CreateRequest = serde_json::from_str(&stored.payload_json)?;
        Ok(Some((
            create.model_id,
            create.provider_id,
            stored.deadline_utc,
        )))
    }

    /// Full immutable routing scope of one request (Phase 4 wait-based
    /// dispatcher): model/provider, the owning session for fairness, the
    /// absolute deadline and the original time budget.
    pub fn scope(&self, request_id: &str) -> Result<Option<RequestScope>, StoreError> {
        let Some(stored) = self.store.get_request(request_id)? else {
            return Ok(None);
        };
        let create: CreateRequest = serde_json::from_str(&stored.payload_json)?;
        let task_deadline_utc = create.budget.task_deadline_ms.and_then(|ms| {
            if ms == 0 {
                None
            } else {
                stored
                    .created_at_utc
                    .plus_millis(ms.min(i64::MAX as u64) as i64)
            }
        });
        Ok(Some(RequestScope {
            model_id: create.model_id,
            provider_id: create.provider_id,
            session_id: create.session_id.as_str().to_string(),
            deadline_utc: stored.deadline_utc,
            task_deadline_utc,
            time_budget_ms: create.budget.time_budget_ms,
            token_budget: create.budget.token_budget,
        }))
    }

    /// Live cancellation token for a request; `cancel()`/`mark_expired()` flip
    /// it so a sleeping runner wakes immediately (Phase 4 cancellable wait).
    pub fn cancel_token(&self, request_id: &str) -> CancelToken {
        self.token(request_id)
    }

    /// Number of non-terminal logical requests (bounded-queue occupancy).
    pub fn active_count(&self) -> Result<usize, StoreError> {
        self.store.count_non_terminal()
    }

    /// Recent logical requests, newest first (diagnostics / CLI listing).
    pub fn list_recent(&self, limit: usize) -> Result<Vec<RequestStatusResponse>, StoreError> {
        let stored = self.store.list_recent(limit)?;
        stored.iter().map(|row| self.status_of(row)).collect()
    }

    /// `Queued | Running -> WaitingRetry` while waiting for a credential to free
    /// up (or its cooldown to elapse). No physical attempt is opened.
    pub fn wait_for_quota(
        &self,
        request_id: &str,
        generation: u64,
        next_eligible_at: Timestamp,
        error: &ProviderError,
    ) -> Result<bool, StoreError> {
        let error_json = serde_json::to_string(error)?;
        let updated = self.store.wait_for_quota(
            request_id,
            generation,
            next_eligible_at,
            &error_json,
            Timestamp::now_utc(),
        )?;
        if updated {
            self.notify.notify_waiters();
        }
        Ok(updated)
    }

    /// Append one canonical event. Returns the assigned 1-based sequence, or
    /// `None` when the writer is fenced or the request is terminal.
    pub fn push_event(
        &self,
        request_id: &str,
        generation: u64,
        event: ModelStreamEvent,
    ) -> Result<Option<u64>, StoreError> {
        let seq = self
            .store
            .append_event(request_id, generation, &event, Timestamp::now_utc())?;
        if seq.is_some() {
            self.notify.notify_waiters();
        }
        Ok(seq)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_success(
        &self,
        request_id: &str,
        generation: u64,
        response: ModelResponse,
        attempts: Vec<AttemptRecord>,
        committed: bool,
        commitment_reason: Option<CommitmentReason>,
        instance_id: String,
    ) -> Result<(), StoreError> {
        let now = Timestamp::now_utc();
        let final_json = serde_json::to_string(&response)?;
        let attempts_json = serde_json::to_string(&attempts)?;
        let usage_json = Some(serde_json::to_string(&response.usage)?);
        let updated = self.store.finalize_success(
            request_id,
            generation,
            &final_json,
            &attempts_json,
            &instance_id,
            committed,
            commitment_reason,
            usage_json.as_deref(),
            now,
        )?;
        if updated {
            self.metrics.request_succeeded();
        }
        self.lock_tokens().remove(request_id);
        self.notify.notify_waiters();
        Ok(())
    }

    /// Terminal failure (or cancellation). `committed` attempts are recorded as
    /// `Interrupted`; nothing is ever stitched onto another attempt.
    pub fn finish_failure(
        &self,
        request_id: &str,
        generation: u64,
        error: ProviderError,
        attempts: Vec<AttemptRecord>,
        committed: bool,
        commitment_reason: Option<CommitmentReason>,
    ) -> Result<(), StoreError> {
        let now = Timestamp::now_utc();
        let cancelled = error.kind == ProviderErrorKind::Cancelled;
        let state = if cancelled {
            RequestState::Cancelled
        } else {
            RequestState::Failed
        };
        let error_json = if cancelled {
            None
        } else {
            Some(serde_json::to_string(&error)?)
        };
        let attempts_json = serde_json::to_string(&attempts)?;
        let outcome = if committed {
            ATTEMPT_INTERRUPTED
        } else {
            ATTEMPT_FAILED
        };
        let updated = self.store.finalize_failure(
            request_id,
            generation,
            state,
            error_json.as_deref(),
            &attempts_json,
            outcome,
            committed,
            commitment_reason,
            now,
        )?;
        if updated {
            if cancelled {
                self.metrics.request_cancelled();
            } else {
                self.metrics.request_failed();
            }
        }
        self.lock_tokens().remove(request_id);
        self.notify.notify_waiters();
        Ok(())
    }

    /// Durable expiry: cancel the backend and commit `Expired` immediately.
    pub fn mark_expired(&self, request_id: &str, generation: u64) -> Result<(), StoreError> {
        let error = ProviderError::new(
            ProviderErrorKind::Timeout,
            "router request time budget expired",
        );
        self.expire_with(request_id, generation, error)
    }

    /// Durable expiry carrying a specific typed error (Phase 5). Used for the
    /// queue/quota/logical-deadline bounds so the committed outcome explains
    /// itself with a [`crate::TimeoutDiagnostics`] payload.
    pub fn expire_with(
        &self,
        request_id: &str,
        generation: u64,
        error: ProviderError,
    ) -> Result<(), StoreError> {
        let error_json = serde_json::to_string(&error)?;
        let expired =
            self.store
                .expire(request_id, generation, &error_json, Timestamp::now_utc())?;
        if expired {
            self.metrics.request_expired();
        }
        if let Some(token) = self.lock_tokens().get(request_id) {
            token.cancel();
        }
        self.notify.notify_waiters();
        Ok(())
    }

    /// Idempotent cancellation, durable across restart. Returns the current
    /// status (unchanged when the request is already terminal).
    pub fn request_cancel(
        &self,
        request_id: &str,
    ) -> Result<Option<RequestStatusResponse>, StoreError> {
        let before = self.store.get_request(request_id)?;
        if let Some(token) = self.lock_tokens().get(request_id) {
            token.cancel();
        }
        let stored = self.store.cancel(request_id, Timestamp::now_utc())?;
        if let (Some(before), Some(after)) = (&before, &stored) {
            if !before.state.is_terminal() && after.state == RequestState::Cancelled {
                self.metrics.request_cancelled();
            }
        }
        self.notify.notify_waiters();
        match stored {
            Some(stored) => Ok(Some(self.status_of(&stored)?)),
            None => Ok(None),
        }
    }

    /// Retention prune over terminal requests (age and/or count bounds).
    pub fn prune(&self, policy: &RetentionPolicy) -> Result<u64, StoreError> {
        if !policy.is_enabled() {
            return Ok(0);
        }
        let (before, max_keep) = policy.bounds(Timestamp::now_utc());
        let deleted = self.store.prune_terminal(before, max_keep)?;
        if deleted > 0 {
            self.notify.notify_waiters();
        }
        Ok(deleted)
    }

    /// Move a `Running` request into `WaitingRetry` with a cooldown deadline.
    /// Used by the wait-based dispatcher (Phase 4) and recovery tests.
    pub fn schedule_retry(
        &self,
        request_id: &str,
        generation: u64,
        next_eligible_at: Timestamp,
        error: &ProviderError,
    ) -> Result<bool, StoreError> {
        let error_json = serde_json::to_string(error)?;
        let updated = self.store.schedule_retry(
            request_id,
            generation,
            next_eligible_at,
            &error_json,
            Timestamp::now_utc(),
        )?;
        if updated {
            self.notify.notify_waiters();
        }
        Ok(updated)
    }

    pub fn status(&self, request_id: &str) -> Result<Option<RequestStatusResponse>, StoreError> {
        match self.store.get_request(request_id)? {
            Some(stored) => Ok(Some(self.status_of(&stored)?)),
            None => Ok(None),
        }
    }

    /// Events with `seq > after_seq`, plus whether the request is terminal.
    /// `None` means the request does not exist.
    #[allow(clippy::type_complexity)]
    pub fn events_after(
        &self,
        request_id: &str,
        after_seq: u64,
    ) -> Result<Option<(Vec<(u64, ModelStreamEvent)>, bool)>, StoreError> {
        let Some(stored) = self.store.get_request(request_id)? else {
            return Ok(None);
        };
        let batch = self.store.events_after(request_id, after_seq)?;
        Ok(Some((batch, stored.state.is_terminal())))
    }

    /// Startup recovery sweep (ADR-017 Phase 2 §4). Bumps the owner generation,
    /// walks every non-terminal state and records what must be resumed.
    pub fn recover(&self) -> Result<(), StoreError> {
        let now = Timestamp::now_utc();
        let lease = now.plus_seconds(LEASE_SECONDS).unwrap_or_else(far_future);
        let generation = self.store.bump_ownership(SERVICE_ID, lease)?;
        self.generation.store(generation, Ordering::SeqCst);

        let mut resumable = Vec::new();

        for stored in self.store.list_by_state(RequestState::Running)? {
            self.store
                .set_owner_generation(&stored.request_id, generation, now)?;
            let unknown = self
                .store
                .mark_running_attempts_unknown(&stored.request_id, now)?;
            self.metrics.attempt_unknown(unknown as u64);
            self.store.mark_recovery_required(&stored.request_id, now)?;
            if stored.committed {
                let error = interrupted_error();
                let error_json = serde_json::to_string(&error)?;
                self.store.force_state(
                    &stored.request_id,
                    RequestState::Failed,
                    Some(&error_json),
                    now,
                )?;
                self.metrics.request_failed();
            } else if stored.deadline_utc <= now {
                let error_json = serde_json::to_string(&deadline_error())?;
                self.store.force_state(
                    &stored.request_id,
                    RequestState::Expired,
                    Some(&error_json),
                    now,
                )?;
                self.metrics.request_expired();
            } else {
                self.store
                    .force_state(&stored.request_id, RequestState::Queued, None, now)?;
                resumable.push(ResumeEntry {
                    request_id: stored.request_id.clone(),
                    ready_at: now,
                });
            }
        }

        for stored in self.store.list_by_state(RequestState::WaitingRetry)? {
            self.store
                .set_owner_generation(&stored.request_id, generation, now)?;
            if stored.deadline_utc <= now {
                let error_json = serde_json::to_string(&deadline_error())?;
                self.store.force_state(
                    &stored.request_id,
                    RequestState::Expired,
                    Some(&error_json),
                    now,
                )?;
                self.metrics.request_expired();
            } else {
                resumable.push(ResumeEntry {
                    request_id: stored.request_id.clone(),
                    ready_at: stored.next_eligible_at_utc.unwrap_or(now),
                });
            }
        }

        for stored in self.store.list_by_state(RequestState::Queued)? {
            self.store
                .set_owner_generation(&stored.request_id, generation, now)?;
            if stored.deadline_utc <= now {
                let error_json = serde_json::to_string(&deadline_error())?;
                self.store.force_state(
                    &stored.request_id,
                    RequestState::Expired,
                    Some(&error_json),
                    now,
                )?;
                self.metrics.request_expired();
            } else {
                resumable.push(ResumeEntry {
                    request_id: stored.request_id.clone(),
                    ready_at: now,
                });
            }
        }

        *self.lock_resumable() = resumable;
        self.notify.notify_waiters();
        Ok(())
    }

    pub fn take_resumable(&self) -> Vec<ResumeEntry> {
        std::mem::take(&mut *self.lock_resumable())
    }

    /// `WaitingRetry -> Queued` once the cooldown elapsed (or `Expired` when the
    /// deadline passed). Returns whether the request is ready to run.
    pub fn activate_ready(&self, request_id: &str) -> Result<bool, StoreError> {
        self.store.activate_ready(request_id, Timestamp::now_utc())
    }

    fn status_of(&self, stored: &StoredRequest) -> Result<RequestStatusResponse, StoreError> {
        let final_response = match &stored.final_response_json {
            Some(raw) => Some(serde_json::from_str(raw)?),
            None => None,
        };
        let error = match &stored.error_json {
            Some(raw) => Some(serde_json::from_str(raw)?),
            None => None,
        };
        Ok(RequestStatusResponse {
            request_id: stored.request_id.clone(),
            state: stored.state,
            final_response,
            error,
            attempts_count: stored.attempts_count,
            attempts: self.attempts_for(stored)?,
            committed: stored.committed,
            commitment_reason: stored.commitment_reason,
            instance_id: stored.instance_id.clone(),
            last_seq: self.last_seq(&stored.request_id)?,
            next_eligible_at_utc: stored.next_eligible_at_utc,
            policy_revision: self.store.policy_revision(&stored.request_id)?,
        })
    }

    fn attempts_for(&self, stored: &StoredRequest) -> Result<Vec<AttemptRecord>, StoreError> {
        if let Some(raw) = &stored.attempts_json {
            return Ok(serde_json::from_str::<Vec<AttemptRecord>>(raw)?);
        }
        Ok(self
            .store
            .attempts_for(&stored.request_id)?
            .into_iter()
            .map(persisted_to_record)
            .collect())
    }

    fn last_seq(&self, request_id: &str) -> Result<u64, StoreError> {
        self.store.last_seq(request_id)
    }
}

fn persisted_to_record(attempt: PersistedAttempt) -> AttemptRecord {
    AttemptRecord {
        instance_id: attempt.provider_id.clone(),
        model_id: attempt.model_id,
        provider_id: attempt.provider_id,
        attempt: attempt.attempt_number,
        committed: false,
        error: None,
        elapsed_ms: 0,
        fallback: false,
        skipped: false,
        phase: None,
        cost_class: None,
        access_skip_reason: None,
    }
}

fn deadline_for(create: &CreateRequest, now: Timestamp) -> Timestamp {
    let logical = match create.budget.time_budget_ms {
        Some(ms) if ms > 0 => now
            .plus_millis(ms.min(i64::MAX as u64) as i64)
            .unwrap_or_else(far_future),
        _ => far_future(),
    };
    let task = match create.budget.task_deadline_ms {
        Some(ms) if ms > 0 => Some(
            now.plus_millis(ms.min(i64::MAX as u64) as i64)
                .unwrap_or_else(far_future),
        ),
        _ => None,
    };
    match task {
        Some(task) if task < logical => task,
        _ => logical,
    }
}

fn far_future() -> Timestamp {
    Timestamp::parse("9999-12-31T23:59:59Z").expect("sentinel timestamp parses")
}

fn interrupted_error() -> ProviderError {
    ProviderError::new(
        ProviderErrorKind::StreamInterrupted,
        "InterruptedDuringExecution: router restarted while the request was committed; \
         the outcome is terminal and the stream is never replayed or stitched",
    )
}

fn deadline_error() -> ProviderError {
    ProviderError::new(
        ProviderErrorKind::Timeout,
        "router request deadline expired during recovery",
    )
}
