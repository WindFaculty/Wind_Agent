//! Startup recovery sweep (ADR-017 Phase 2 §4).

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use wind_model::domain::{ProviderError, ProviderErrorKind, Timestamp};

use crate::persistence::{RecoverRow, ResumeEntry, StoreError};
use crate::protocol::RequestState;

use super::registry::RequestRegistry;
use super::scope::far_future;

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

impl RequestRegistry {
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
