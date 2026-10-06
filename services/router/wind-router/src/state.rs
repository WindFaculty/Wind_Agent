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

use std::collections::{BTreeMap, HashMap};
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
    NewRequest, PersistedAttempt, RecoverRow, RequestStore, ResumeEntry, StoreError, StoredRequest,
    ATTEMPT_COMPLETED, ATTEMPT_FAILED, ATTEMPT_INTERRUPTED, ATTEMPT_UNKNOWN,
};
use crate::protocol::{CreateRequest, RequestState, RequestStatusResponse, SubmitOutcome};
use crate::retention::RetentionPolicy;

/// Ownership row key for the single router instance.
const SERVICE_ID: &str = "wind-router";
const LEASE_SECONDS: i64 = 3_600;

/// Requests per recovery page (ADR-017 Phase 4 H6). The sweep then holds one
/// page of [`RecoverRow`] — no `payload_json`, no `final_response_json` —
/// instead of a `Vec<StoredRequest>` per state, so peak memory is O(page).
/// ponytail: 256 is a round number, not a tuned one; a page costs a few tens of
/// KB and one index seek, so this only trades round-trips against memory. Make
/// it a cursor-streaming store method (rows handed over as they are stepped, so
/// nothing is buffered) if startup sweep latency on a 100k-row store shows up
/// in profiles.
pub const RECOVERY_PAGE: usize = 256;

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

    /// Count one durable attempt write, then hand its result back unchanged.
    ///
    /// Every attempt-terminal write goes through here so P3.1's observed-vs-
    /// persisted metric cannot be bypassed by adding a new write path later. A
    /// write that landed counts as persisted; one that failed counts as a
    /// failure *and still propagates* — the error is never swallowed to keep a
    /// counter tidy, because losing the durable write is exactly what the row's
    /// gate forbids.
    ///
    /// `updated == false` is a fenced write (a newer generation owns the
    /// request), not a failure and not a persist: nothing was written because
    /// the caller no longer owns the row, so it is deliberately counted as
    /// neither.
    fn record_attempt_write(&self, result: Result<bool, StoreError>) -> Result<bool, StoreError> {
        match result {
            Ok(true) => {
                self.metrics.attempt_persisted();
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(error) => {
                self.metrics.attempt_persist_failed();
                Err(error)
            }
        }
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
        if create.payload_hash != create.canonical_hash()? {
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
        let now = Timestamp::now_utc();
        let payload_json = serde_json::to_string(create)?;
        // The ceiling check and the insert are one `BEGIN IMMEDIATE`
        // transaction: N concurrent submits cannot all pass the gate.
        let admitted = self.store.insert_request_bounded(
            &NewRequest {
                request_id: &create.request_id,
                idempotency_key: &create.idempotency_key,
                payload_hash: &create.payload_hash,
                payload_json: &payload_json,
                created_at: now,
                deadline: deadline_for(create, now),
                generation: self.generation(),
            },
            max_active,
        )?;
        if let (false, Some(max_active)) = (admitted, max_active) {
            self.metrics.request_rejected_full();
            return Ok(SubmitOutcome::Rejected {
                reason: format!(
                    "router wait queue is full ({max_active} non-terminal requests); retry later"
                ),
            });
        }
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

    /// Live cancellation token for a request; `request_cancel()`/`expire_with()`
    /// flip it so a sleeping runner wakes immediately (Phase 4 cancellable wait).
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
        let updated = self.record_attempt_write(self.store.finalize_success(
            request_id,
            generation,
            &final_json,
            &attempts_json,
            &instance_id,
            committed,
            commitment_reason,
            usage_json.as_deref(),
            now,
        ))?;
        if updated {
            self.metrics.request_succeeded();
            // Only a landed write may drop the abort handle: a fenced write
            // (`updated == false`) means another generation owns the request
            // while this attempt is still running, and `POST /cancel` must
            // still find the token to abort it.
            self.lock_tokens().remove(request_id);
        }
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
        let updated = self.record_attempt_write(self.store.finalize_failure(
            request_id,
            generation,
            state,
            error_json.as_deref(),
            &attempts_json,
            outcome,
            committed,
            commitment_reason,
            now,
        ))?;
        if updated {
            if cancelled {
                self.metrics.request_cancelled();
            } else {
                self.metrics.request_failed();
            }
            // Fenced writes keep the token: the request belongs to a newer
            // generation now, and cancelling it must still abort this attempt.
            self.lock_tokens().remove(request_id);
        }
        self.notify.notify_waiters();
        Ok(())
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
            // Only the writer that actually landed may wake the runner. A fenced
            // expiry means a newer generation owns this request, so cancelling
            // here would pull its runner out of a wait without expiring anything
            // — the runner then finds the request still parked, gets `false` from
            // `activate_ready` and abandons it: no dispatch, no event, no terminal
            // state. The owning generation expires (or settles) it instead.
            if let Some(token) = self.lock_tokens().get(request_id) {
                token.cancel();
            }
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
    /// pages every non-terminal state and records what must be resumed.
    ///
    /// The three walks stay separate on purpose: the first *creates* `Queued`
    /// rows, so one `state IN ('Queued','WaitingRetry')` walk after it would
    /// re-read rows it just made. Only the paging and the expire-or-resume body
    /// are shared, never the row set.
    pub fn recover(&self) -> Result<(), StoreError> {
        let now = Timestamp::now_utc();
        let lease = now.plus_seconds(LEASE_SECONDS).unwrap_or_else(far_future);
        let generation = self.store.bump_ownership(SERVICE_ID, lease)?;
        self.generation.store(generation, Ordering::SeqCst);

        // Keyed by id, so a request the `Running` pass requeued and the `Queued`
        // pass then reads is one entry, not two: it used to be two, i.e. a second
        // spawned runner per recovered request (the first wins the atomic
        // `Queued -> Running`) and a count over the list twice the truth. The
        // map also drops the order the passes produced, which nothing read.
        let mut resumable: BTreeMap<String, Timestamp> = BTreeMap::new();

        self.sweep_running(now, &mut resumable)?;
        // `WaitingRetry` keeps the cooldown the row already carries; `Queued` is
        // ready now.
        self.sweep_parked(
            RequestState::WaitingRetry,
            now,
            &mut resumable,
            |row, now| row.next_eligible_at_utc.unwrap_or(now),
        )?;
        self.sweep_parked(RequestState::Queued, now, &mut resumable, |_, now| now)?;

        *self.lock_resumable() = resumable
            .into_iter()
            .map(|(request_id, ready_at)| ResumeEntry {
                request_id,
                ready_at,
            })
            .collect();
        self.notify.notify_waiters();
        Ok(())
    }

    /// Pass 1: a `Running` row lost its runner, so its attempt outcome is
    /// unknown and the row is either settled (`committed`, past deadline) or
    /// requeued for a fresh attempt.
    fn sweep_running(
        &self,
        now: Timestamp,
        resumable: &mut BTreeMap<String, Timestamp>,
    ) -> Result<(), StoreError> {
        let generation = self.generation();
        self.sweep_state(RequestState::Running, |row| {
            let id = &row.request_id;
            self.store.set_owner_generation(id, generation, now)?;
            let unknown = self.store.mark_running_attempts_unknown(id, now)?;
            self.metrics.attempt_unknown(unknown as u64);
            self.store.mark_recovery_required(id, now)?;
            if row.committed {
                let error_json = serde_json::to_string(&interrupted_error())?;
                self.store
                    .force_state(id, RequestState::Failed, Some(&error_json), now)?;
                self.metrics.request_failed();
            } else if row.deadline_utc <= now {
                let error_json = serde_json::to_string(&deadline_error())?;
                self.store
                    .force_state(id, RequestState::Expired, Some(&error_json), now)?;
                self.metrics.request_expired();
            } else {
                self.store
                    .force_state(id, RequestState::Queued, None, now)?;
                resumable.insert(id.clone(), now);
            }
            Ok(())
        })
    }

    /// Passes 2 and 3: identical except for `ready_at`, so one body serves both
    /// while the caller keeps the two walks apart.
    fn sweep_parked(
        &self,
        state: RequestState,
        now: Timestamp,
        resumable: &mut BTreeMap<String, Timestamp>,
        ready_at: impl Fn(&RecoverRow, Timestamp) -> Timestamp,
    ) -> Result<(), StoreError> {
        let generation = self.generation();
        self.sweep_state(state, |row| {
            let id = &row.request_id;
            self.store.set_owner_generation(id, generation, now)?;
            if row.deadline_utc <= now {
                let error_json = serde_json::to_string(&deadline_error())?;
                self.store
                    .force_state(id, RequestState::Expired, Some(&error_json), now)?;
                self.metrics.request_expired();
            } else {
                resumable.insert(id.clone(), ready_at(row, now));
            }
            Ok(())
        })
    }

    /// Page one state and hand each row to `visit`, so paging lives in one place
    /// and the caller never holds more than a page.
    ///
    /// The cursor is the last id of the page just read and the next page asks
    /// for `request_id >` it. `visit` mutating rows out of `state` under the
    /// cursor therefore cannot make the walk skip or repeat a row: a visited id
    /// is `<= cursor` and can never satisfy `> cursor` again, and every id `>
    /// cursor` is either still in the set (so it comes back) or never was. A
    /// short or empty page ends the walk, sound because nothing inserts into a
    /// state being swept — recovery runs once, under a generation it just claimed.
    fn sweep_state(
        &self,
        state: RequestState,
        mut visit: impl FnMut(&RecoverRow) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let mut after: Option<String> = None;
        loop {
            let page = self
                .store
                .list_by_state_page(state, after.as_deref(), RECOVERY_PAGE)?;
            let exhausted = page.len() < RECOVERY_PAGE;
            after = page.last().map(|row| row.request_id.clone());
            for row in &page {
                visit(row)?;
            }
            if exhausted {
                return Ok(());
            }
        }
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

/// Rebuild an [`AttemptRecord`] from its durable `router_attempts` row.
///
/// Reached only when `attempts_json` is absent — i.e. the request never reached
/// `finalize_success`/`finalize_failure` (cancelled, expired, or swept by
/// recovery). Those paths stamp the attempt row but do not write the JSON
/// projection, so this function is the only account of those attempts.
///
/// Two rules, both from the P3.1 gate ("missing là UNKNOWN"):
///
/// * A value that is genuinely known is taken from the row — the provider error
///   from `error_kind`, and the elapsed time from
///   `finished_at_utc - started_at_utc` when both stamps are present.
/// * `committed` is the one field that is **inferred, not read**, and the
///   distinction matters. `router_attempts` has no commitment column; the
///   commitment lives on the parent `router_requests` row
///   (`persistence/schema.rs`, `REQUEST_COLUMNS`), which this function is not
///   given. So `committed` is derived from `outcome == Completed`: an attempt
///   that finalized successfully is treated as having committed. That is a
///   reasonable inference and it is strictly better than the `false` this used
///   to hardcode — a finalized success reported as never-committed was wrong in
///   the other direction — but it is not a stored fact, and a completed attempt
///   that emitted nothing visible would still read as committed here.
///   `AttemptRecord::committed` is a plain `bool`, so "unknown" has no
///   representation; changing that is a wire-type change and out of scope for
///   P3.1. `a_completed_attempt_reports_its_measured_elapsed_time` pins the
///   inference so it cannot drift silently.
/// * A value that is genuinely unknown is **not** presented as a measured zero.
///   `AttemptRecord::elapsed_ms` is a plain `u64`, so an unknown duration has
///   no representation of its own; emitting a bare `0` would read as "this
///   attempt took no time", which is a fabricated measurement. Instead the
///   record carries an explicit `Unknown` error, so a consumer sees "outcome
///   unknown" rather than a clean-looking zero-length attempt. The same holds
///   for a `Finished` stamp that recovery wrote with the *restart* time
///   (`mark_running_attempts_unknown`): the elapsed span would measure the
///   downtime, not the attempt, so it is reported as unknown rather than as a
///   latency.
fn persisted_to_record(attempt: PersistedAttempt) -> AttemptRecord {
    let completed = attempt.outcome == ATTEMPT_COMPLETED;
    let interrupted = attempt.outcome == ATTEMPT_INTERRUPTED;
    let unknown = attempt.outcome == ATTEMPT_UNKNOWN;

    // Elapsed time is only a measurement when the row carries a finish stamp
    // that describes this attempt's own end. Recovery writes that stamp with
    // the sweep time, so an interrupted/unknown attempt has no true duration.
    let measured_elapsed = (!interrupted && !unknown)
        .then(|| elapsed_ms_between(&attempt.started_at_utc, attempt.finished_at_utc.as_deref()))
        .flatten();

    // `error` carries whatever the row actually recorded. A persisted failure
    // keeps its provider kind; an attempt whose outcome was never established
    // says so explicitly instead of looking like a clean success.
    let error = match attempt.error_kind.as_deref() {
        Some(kind) => Some(ProviderError::new(
            provider_error_kind(kind),
            format!("persisted attempt outcome {}", attempt.outcome),
        )),
        None if !completed => Some(ProviderError::new(
            ProviderErrorKind::Unknown,
            format!("persisted attempt outcome {}", attempt.outcome),
        )),
        None => None,
    };

    AttemptRecord {
        instance_id: attempt.provider_id.clone(),
        model_id: attempt.model_id,
        provider_id: attempt.provider_id,
        attempt: attempt.attempt_number,
        committed: completed,
        error,
        // Not derivable from this row without inventing a number, so it stays
        // at zero rather than guessing; see the module note above.
        elapsed_ms: measured_elapsed.unwrap_or(0),
        fallback: false,
        skipped: false,
        phase: None,
        cost_class: None,
        access_skip_reason: None,
    }
}

/// Elapsed milliseconds between two persisted RFC3339 stamps.
///
/// `None` whenever the span is not a real measurement: a missing finish stamp,
/// an unparseable stamp, or a finish that precedes the start (which a clock
/// step or a corrupt row can produce). Returning `None` rather than `Some(0)`
/// keeps "we do not know" from rendering as "it took no time".
fn elapsed_ms_between(started: &str, finished: Option<&str>) -> Option<u64> {
    let finished = finished?;
    let start = Timestamp::parse(started).ok()?;
    let end = Timestamp::parse(finished).ok()?;
    // Seconds alone would silently drop sub-second precision — a 200 ms
    // attempt would read as 0 ms, which is precisely the fabricated zero this
    // function exists to avoid. `saturating_sub` keeps a backwards pair
    // negative so the `try_from` below rejects it rather than wrapping.
    let span_ms = end.unix_millis().saturating_sub(start.unix_millis());
    u64::try_from(span_ms).ok()
}

/// Map a persisted `error_kind` string back onto the canonical enum.
///
/// Falls back to [`ProviderErrorKind::Unknown`] for a name this build does not
/// recognise. A kind written by a newer worker must not be silently promoted to
/// a different one; "we saw a failure we cannot classify" is the honest reading
/// and matches the row's missing-is-UNKNOWN rule.
fn provider_error_kind(kind: &str) -> ProviderErrorKind {
    ProviderErrorKind::ALL
        .into_iter()
        .find(|candidate| candidate.as_str() == kind)
        .unwrap_or(ProviderErrorKind::Unknown)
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use wind_kernel::{SessionId, TurnId};
    use wind_model::domain::{
        ChatMessage, ChatRole, ContentBlock, GenerationOptions, RequestTimeouts,
    };

    use super::*;

    fn create_request(request_id: &str) -> CreateRequest {
        CreateRequest {
            request_id: request_id.to_string(),
            session_id: SessionId::new("ses_state").expect("session id"),
            turn_id: TurnId::new("trn_state").expect("turn id"),
            idempotency_key: format!("idem-{request_id}"),
            payload_hash: String::new(),
            model_id: "scripted/main".to_string(),
            provider_id: Some("scripted".to_string()),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                blocks: vec![ContentBlock::Text {
                    text: "hello".to_string(),
                }],
            }],
            tools: Vec::new(),
            settings: GenerationOptions::default(),
            provider_options: None,
            timeouts: RequestTimeouts::default(),
            budget: crate::protocol::RequestBudget::default(),
            routing_profile: None,
            correlation_id: "corr_state".to_string(),
        }
        .with_computed_hash()
    }

    /// The bounded-queue gate is a check-then-act: N concurrent submits must not
    /// all pass it, so occupancy never exceeds the ceiling.
    #[test]
    fn bounded_queue_ceiling_holds_under_concurrent_submits() {
        const WORKERS: usize = 32;
        const MAX_ACTIVE: usize = 4;

        let registry = Arc::new(RequestRegistry::new());
        let start = Arc::new(Barrier::new(WORKERS));
        let workers: Vec<_> = (0..WORKERS)
            .map(|index| {
                let registry = Arc::clone(&registry);
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    let create = create_request(&format!("mreq_race_{index}"));
                    start.wait();
                    registry.submit_bounded(&create, Some(MAX_ACTIVE))
                })
            })
            .collect();

        let mut created = 0;
        let mut rejected = 0;
        for worker in workers {
            match worker.join().expect("submit thread") {
                Ok(SubmitOutcome::Created(_)) => created += 1,
                Ok(SubmitOutcome::Rejected { reason }) => {
                    assert!(
                        reason.contains(&format!("{MAX_ACTIVE} non-terminal requests")),
                        "{reason}"
                    );
                    rejected += 1;
                }
                Ok(other) => panic!("unexpected submit outcome: {other:?}"),
                Err(error) => panic!("submit failed: {error}"),
            }
        }
        assert_eq!(
            created, MAX_ACTIVE,
            "the ceiling must admit exactly {MAX_ACTIVE}"
        );
        assert_eq!(rejected, WORKERS - MAX_ACTIVE);
        assert_eq!(
            registry.active_count().expect("occupancy"),
            MAX_ACTIVE,
            "no submit may overshoot the ceiling"
        );
    }

    /// P3.1: a reconstructed attempt must carry the facts its row actually
    /// recorded, not a hardcoded clean-looking zero.
    fn persisted_attempt(outcome: &str, started: &str, finished: Option<&str>) -> PersistedAttempt {
        PersistedAttempt {
            attempt_id: "req:1".to_string(),
            attempt_number: 1,
            generation: 1,
            provider_id: "scripted".to_string(),
            model_id: "scripted/main".to_string(),
            started_at_utc: started.to_string(),
            finished_at_utc: finished.map(str::to_string),
            outcome: outcome.to_string(),
            error_kind: None,
            usage_json: None,
        }
    }

    /// A completed attempt reports its real duration instead of a fabricated 0.
    /// Both stamps come from the row, so the span is a genuine measurement.
    #[test]
    fn a_completed_attempt_reports_its_measured_elapsed_time() {
        let record = persisted_to_record(persisted_attempt(
            ATTEMPT_COMPLETED,
            "2026-01-01T00:00:00Z",
            Some("2026-01-01T00:00:02Z"),
        ));
        assert!(
            record.committed,
            "a Completed attempt is the one that produced the outcome"
        );
        assert_eq!(record.elapsed_ms, 2000, "the row's own stamps must be used");
        assert!(record.error.is_none(), "a clean success carries no error");
    }

    /// An attempt whose outcome was never established must say UNKNOWN rather
    /// than present as a clean, zero-length success.
    ///
    /// This is the case the previous implementation got wrong: it hardcoded
    /// `error: None, elapsed_ms: 0`, so a recovered attempt read exactly like a
    /// healthy instantaneous one.
    #[test]
    fn an_unknown_outcome_attempt_is_not_reported_as_a_clean_zero() {
        let record = persisted_to_record(persisted_attempt(
            ATTEMPT_UNKNOWN,
            "2026-01-01T00:00:00Z",
            // Recovery stamps `finished_at_utc` with the RESTART time, so the
            // span below is a 30-minute downtime, not the attempt's latency.
            Some("2026-01-01T00:30:00Z"),
        ));
        assert!(!record.committed, "an unknown outcome never committed");
        assert_eq!(
            record.error.as_ref().map(|error| error.kind),
            Some(ProviderErrorKind::Unknown),
            "a missing outcome is UNKNOWN, not a silent success"
        );
        assert_eq!(
            record.elapsed_ms, 0,
            "the restart gap must not be presented as a measured latency"
        );
        assert!(
            record.error.is_some(),
            "the record must be self-describing so a consumer cannot mistake \
             it for a clean zero-length attempt"
        );
    }

    /// An interrupted attempt likewise has no true duration, and is not
    /// committed.
    #[test]
    fn an_interrupted_attempt_is_not_reported_as_committed() {
        let record = persisted_to_record(persisted_attempt(
            ATTEMPT_INTERRUPTED,
            "2026-01-01T00:00:00Z",
            Some("2026-01-01T00:00:05Z"),
        ));
        assert!(!record.committed, "Interrupted is not a committed outcome");
        assert_eq!(
            record.error.as_ref().map(|error| error.kind),
            Some(ProviderErrorKind::Unknown)
        );
    }

    /// A persisted provider failure keeps the kind the row recorded, so a
    /// reconstruction does not erase the reason the attempt failed.
    #[test]
    fn a_persisted_failure_keeps_its_recorded_error_kind() {
        let mut attempt = persisted_attempt(
            ATTEMPT_FAILED,
            "2026-01-01T00:00:00Z",
            Some("2026-01-01T00:00:01Z"),
        );
        attempt.error_kind = Some("RATE_LIMIT".to_string());
        let record = persisted_to_record(attempt);
        assert_eq!(
            record.error.as_ref().map(|error| error.kind),
            Some(ProviderErrorKind::RateLimit),
            "the persisted kind must survive the round trip"
        );
        assert_eq!(record.elapsed_ms, 1000);
    }

    /// An error kind written by a newer worker must not be silently promoted to
    /// a different failure; unclassifiable means Unknown.
    #[test]
    fn an_unrecognised_error_kind_degrades_to_unknown() {
        let mut attempt = persisted_attempt(
            ATTEMPT_FAILED,
            "2026-01-01T00:00:00Z",
            Some("2026-01-01T00:00:01Z"),
        );
        attempt.error_kind = Some("SOME_FUTURE_KIND".to_string());
        let record = persisted_to_record(attempt);
        assert_eq!(
            record.error.as_ref().map(|error| error.kind),
            Some(ProviderErrorKind::Unknown)
        );
    }

    /// A finish stamp that precedes the start (clock step, corrupt row) yields
    /// no measurement rather than a wrapped-around huge one.
    #[test]
    fn a_backwards_timestamp_yields_no_measurement() {
        assert_eq!(
            elapsed_ms_between("2026-01-01T00:00:05Z", Some("2026-01-01T00:00:00Z")),
            None
        );
        assert_eq!(elapsed_ms_between("2026-01-01T00:00:00Z", None), None);
        assert_eq!(
            elapsed_ms_between("not-a-timestamp", Some("2026-01-01T00:00:00Z")),
            None
        );
        assert_eq!(
            elapsed_ms_between("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:03Z")),
            Some(3000)
        );
        // Sub-second: deriving the span from whole seconds would report 0,
        // which is the fabricated zero this function exists to prevent.
        assert_eq!(
            elapsed_ms_between("2026-01-01T00:00:00.000Z", Some("2026-01-01T00:00:00.250Z")),
            Some(250),
            "sub-second precision must survive the reconstruction"
        );
    }

    /// P3.1 observed vs persisted: a landed terminal write counts as persisted.
    #[test]
    fn a_landed_terminal_write_counts_as_persisted() {
        let dir = tempfile::tempdir().expect("temp dir");
        let registry = RequestRegistry::open(dir.path().join("router.db")).expect("registry");
        let metrics = Arc::clone(registry.metrics());

        let create = create_request("mreq_persisted");
        registry.submit(&create).expect("submit");
        registry.begin_run("mreq_persisted").expect("begin run");
        assert_eq!(
            metrics
                .snapshot(crate::metrics::MetricsGauges::default())
                .attempts_persisted,
            0,
            "opening an attempt is not a persisted outcome"
        );

        registry
            .finish_failure(
                "mreq_persisted",
                registry.generation(),
                ProviderError::new(ProviderErrorKind::Timeout, "timed out"),
                Vec::new(),
                false,
                None,
            )
            .expect("finish failure");

        let snapshot = metrics.snapshot(crate::metrics::MetricsGauges::default());
        assert_eq!(snapshot.attempts_opened, 1, "one physical attempt ran");
        assert_eq!(
            snapshot.attempts_persisted, 1,
            "its terminal outcome landed durably"
        );
        assert_eq!(
            snapshot.attempt_persist_failed, 0,
            "no durable write failed"
        );
    }

    /// P3.1 observed vs persisted: a write that errors is counted as a failure
    /// *and* the error still reaches the caller.
    ///
    /// Exercised through [`RequestRegistry::record_attempt_write`] directly
    /// because the real store is SQLite: manufacturing an I/O failure through
    /// the public surface would mean either dropping a table mid-flight or
    /// corrupting a file, both of which test the filesystem rather than the
    /// accounting. The three arms are the whole contract of the choke point, so
    /// all three are asserted here.
    #[test]
    fn a_failing_terminal_write_counts_as_failed_and_still_propagates() {
        let registry = RequestRegistry::in_memory().expect("registry");
        let metrics = Arc::clone(registry.metrics());
        let gauges = crate::metrics::MetricsGauges::default();

        // Arm 1: the write landed.
        assert!(
            registry
                .record_attempt_write(Ok(true))
                .expect("landed write"),
            "a landed write must report itself as updated"
        );
        assert_eq!(metrics.snapshot(gauges).attempts_persisted, 1);

        // Arm 2: a fenced write wrote nothing. It is neither a persist nor a
        // failure -- counting it as persisted would claim a durable outcome a
        // newer generation owns, and counting it as failed would cry wolf on
        // every legitimate handover.
        assert!(
            !registry
                .record_attempt_write(Ok(false))
                .expect("fenced write is not an error"),
            "a fenced write must report that it updated nothing"
        );
        let fenced = metrics.snapshot(gauges);
        assert_eq!(
            fenced.attempts_persisted, 1,
            "a fenced write persists nothing"
        );
        assert_eq!(
            fenced.attempt_persist_failed, 0,
            "a fenced write did not fail"
        );

        // Arm 3: the store itself failed. Counted AND propagated -- swallowing
        // it to keep the counter tidy would lose the durable write, which is
        // the exact failure the row forbids.
        let error = registry
            .record_attempt_write(Err(StoreError::InvalidState("store is closed".to_string())))
            .expect_err("a failed write must not be reported as success");
        assert!(matches!(error, StoreError::InvalidState(_)), "{error}");
        assert_eq!(
            metrics.snapshot(gauges).attempt_persist_failed,
            1,
            "a store that starts failing must be visible, not silent"
        );
    }
    #[test]
    fn a_fenced_terminal_write_keeps_the_cancel_token() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("router.db");

        let stale = RequestRegistry::open(&db).expect("open stale registry");
        stale.recover().expect("stale recovery");
        stale
            .submit(&create_request("mreq_fenced"))
            .expect("submit");
        let fenced = stale
            .begin_run("mreq_fenced")
            .expect("begin run")
            .expect("attempt opened");

        // A second owner recovers the database and bumps the generation, so
        // every write `stale` still issues is fenced.
        let fresh = RequestRegistry::open(&db).expect("open fresh registry");
        fresh.recover().expect("fresh recovery");
        assert_eq!(stale.generation(), 1);
        assert_eq!(fresh.generation(), 2);

        stale
            .finish_failure(
                "mreq_fenced",
                fenced.generation,
                ProviderError::new(ProviderErrorKind::StreamInterrupted, "stale attempt"),
                Vec::new(),
                false,
                None,
            )
            .expect("a fenced write is not an error");
        assert_ne!(
            fresh
                .status("mreq_fenced")
                .expect("status")
                .expect("row")
                .state,
            RequestState::Failed,
            "the fenced write must not commit an outcome"
        );

        stale.request_cancel("mreq_fenced").expect("cancel");
        assert!(
            fenced.cancel.is_cancelled(),
            "a fenced write must not drop the abort handle"
        );

        // Control: a write that does land still drops it.
        stale
            .submit(&create_request("mreq_landed"))
            .expect("submit");
        let landed = stale
            .begin_run("mreq_landed")
            .expect("begin run")
            .expect("attempt opened");
        stale
            .finish_failure(
                "mreq_landed",
                landed.generation,
                ProviderError::new(ProviderErrorKind::StreamInterrupted, "landed attempt"),
                Vec::new(),
                false,
                None,
            )
            .expect("write lands");
        stale.request_cancel("mreq_landed").expect("cancel");
        assert!(
            !landed.cancel.is_cancelled(),
            "a landed terminal write releases the abort handle"
        );
    }
}
