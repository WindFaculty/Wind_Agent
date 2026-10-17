//! Request lifecycle: admission, dispatch, completion, cancellation and expiry.

use wind_model::application::AttemptRecord;
use wind_model::domain::{
    CancelToken, CommitmentReason, ModelResponse, ModelStreamEvent, ProviderError,
    ProviderErrorKind, Timestamp,
};

use crate::persistence::{
    NewRequest, StoreError, StoredRequest, ATTEMPT_FAILED, ATTEMPT_INTERRUPTED,
};
use crate::protocol::{CreateRequest, RequestState, RequestStatusResponse, SubmitOutcome};
use crate::retention::RetentionPolicy;

use super::registry::RequestRegistry;
use super::scope::{deadline_for, RequestScope, RunInput};

impl RequestRegistry {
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
            let mut tokens = self.lock_tokens();
            if let Some(token) = tokens.get(request_id) {
                token.cancel();
            }
            // A landed expiry is terminal, so the abort handle has done its job:
            // keeping it would leak one entry per request that ends by queue,
            // quota or logical-deadline expiry instead of finishing. A fenced
            // expiry returns without reaching this line and keeps it, so
            // `POST /cancel` can still abort the newer owner's attempt.
            tokens.remove(request_id);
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
        // A cancelled row is terminal, so the entry must not stay in the map:
        // cancellation is the other terminal path that never goes through
        // `finish_success`/`finish_failure`. The token was already cancelled
        // above, and an in-flight attempt observes the abort through its own
        // clone, so dropping the map entry cannot strand it.
        if stored.as_ref().is_some_and(|row| row.state.is_terminal()) {
            self.lock_tokens().remove(request_id);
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

    /// `WaitingRetry -> Queued` once the cooldown elapsed (or `Expired` when the
    /// deadline passed). Returns whether the request is ready to run.
    pub fn activate_ready(&self, request_id: &str) -> Result<bool, StoreError> {
        self.store.activate_ready(request_id, Timestamp::now_utc())
    }
}
