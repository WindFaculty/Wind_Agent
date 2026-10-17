//! Registry type, constructors and shared accessors.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use wind_model::application::AttemptRecord;
use wind_model::domain::CancelToken;

use crate::metrics::RouterMetrics;
use crate::persistence::{RequestStore, ResumeEntry, StoreError, StoredRequest};
use crate::protocol::RequestStatusResponse;

use super::attempts::persisted_to_record;

/// Shared durable registry. All mutations publish one wake-up so SSE readers
/// observe new events and terminal transitions without polling.
pub struct RequestRegistry {
    pub(super) store: Arc<RequestStore>,
    pub(super) generation: AtomicU64,
    pub(super) tokens: Mutex<HashMap<String, CancelToken>>,
    pub(super) resumable: Mutex<Vec<ResumeEntry>>,
    pub(super) notify: Arc<Notify>,
    pub(super) metrics: Arc<RouterMetrics>,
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
    pub(super) fn record_attempt_write(
        &self,
        result: Result<bool, StoreError>,
    ) -> Result<bool, StoreError> {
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

    pub(super) fn lock_tokens(&self) -> std::sync::MutexGuard<'_, HashMap<String, CancelToken>> {
        self.tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn lock_resumable(&self) -> std::sync::MutexGuard<'_, Vec<ResumeEntry>> {
        self.resumable
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn token(&self, request_id: &str) -> CancelToken {
        let mut tokens = self.lock_tokens();
        tokens.entry(request_id.to_string()).or_default().clone()
    }

    /// Live abort handles. Every terminal transition must drop the request's
    /// token — expiry and cancellation included, not only the two `finish_*`
    /// paths — so the leak test pins this at zero after each of them.
    #[cfg(test)]
    pub(super) fn tracked_token_count(&self) -> usize {
        self.lock_tokens().len()
    }

    pub(super) fn status_of(
        &self,
        stored: &StoredRequest,
    ) -> Result<RequestStatusResponse, StoreError> {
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
