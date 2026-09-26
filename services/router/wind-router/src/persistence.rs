//! SQLite persistence for the router request lifecycle (ADR-017 Phase 2).
//!
//! One durable store owns four tables:
//!
//! ```text
//! router_requests    logical request + payload + state machine + deadline + fencing
//! router_attempts    physical attempt lifecycle (Running -> Completed/Failed/UnknownOutcome)
//! router_events      append-only canonical event log; `seq` is the SSE cursor
//! router_ownership   service lease / owner generation (fencing token)
//! ```
//!
//! The connection runs in WAL mode with `synchronous = NORMAL` and foreign keys
//! enabled. Only the *reference* to a credential is ever stored
//! (`credential_ref`); secrets, API keys and reasoning content never enter the
//! attempt log. The schema/row vocabulary lives in [`schema`].
//!
//! `router_quota_windows` (Phase 5 §6.4) is created by the same batch so a file
//! from an earlier build catches up, but its read/write handle is a separate
//! store — [`QuotaWindowStore`] — because it is written from the dispatch path
//! and gets its own file rather than sharing this one (the Phase 4 H3 rule).

mod quota_window;
mod schema;

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, TransactionBehavior};

use wind_model::domain::{CommitmentReason, ModelStreamEvent, Timestamp};

use crate::protocol::{RequestState, TERMINAL_STATES_SQL};

pub use quota_window::QuotaWindowStore;
use schema::{
    commitment_db, commitment_reason_of, error_kind, event_type, map_recover_row, map_request,
    parse_timestamp, REQUEST_COLUMNS, SCHEMA,
};
// Re-exported so `budget_journal` can order its own timestamp columns the same
// way. Both tables hold `to_rfc3339_utc` output, which is variable-width and
// therefore not lexicographically chronological.
pub(crate) use schema::ts_order_key;
pub use schema::{
    NewRequest, PersistedAttempt, RecoverRow, ResumeEntry, StoreError, StoredRequest,
    ATTEMPT_COMPLETED, ATTEMPT_FAILED, ATTEMPT_INTERRUPTED, ATTEMPT_RUNNING, ATTEMPT_UNKNOWN,
};

/// Durable request/attempt/event store. All access is serialized through one
/// connection guarded by a mutex.
pub struct RequestStore {
    conn: Mutex<Connection>,
}

/// Request ids per prune transaction (ADR-017 Phase 4 H2).
///
/// Pruning costs three deletes per request, so the default
/// `max_terminal_requests: 50_000` is 150.000 statements. Batching collapses
/// that to three statements per batch of ids and, more importantly, hands the
/// SQLite write lock (and this process's connection mutex) back between
/// batches — several router processes share the file, so an unbatched prune
/// blocks a peer's budget reservation for the whole run.
/// ponytail: 500 keeps one batch under SQLite's 999 bind-variable floor
/// (older builds), so a single `IN (...)` deletes a whole batch. Raise it only
/// if a huge prune shows up in profiles; the lock is released between batches
/// either way, so a bigger batch just costs more latency per batch.
pub const PRUNE_BATCH_IDS: usize = 500;

/// Keyset page over one state, for the startup recovery sweep (Phase 4 H6).
///
/// `?2 IS NULL` is the first page; afterwards the caller passes the last
/// `request_id` of the previous page, so the walk is ordered by a value it has
/// already read rather than by a mutable offset. Public so the plan assertion in
/// `tests/p04_store_scaling.rs` explains this exact statement.
pub const LIST_BY_STATE_PAGE_SQL: &str = "SELECT request_id, deadline_utc, next_eligible_at_utc, \
                                         committed FROM router_requests \
                                         WHERE state = ?1 AND (?2 IS NULL OR request_id > ?2) \
                                         ORDER BY request_id LIMIT ?3";

impl RequestStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self, StoreError> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;\n\
             PRAGMA synchronous = NORMAL;\n\
             PRAGMA foreign_keys = ON;",
        )?;
        for batch in SCHEMA {
            conn.execute_batch(batch)?;
        }
        ensure_state_index(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Insert a new logical request, enforcing the bounded-queue ceiling in the
    /// *same* transaction. `Ok(false)` means `max_active` non-terminal requests
    /// already exist and nothing was inserted.
    ///
    /// `BEGIN IMMEDIATE` takes the SQLite write lock before the count, so a peer
    /// process (or a second connection) cannot slip an insert between the two
    /// statements and every concurrent submit observes the occupancy the winner
    /// committed.
    pub fn insert_request_bounded(
        &self,
        new: &NewRequest<'_>,
        max_active: Option<usize>,
    ) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(max_active) = max_active {
            let count: i64 = tx.query_row(
                &format!(
                    "SELECT COUNT(*) FROM router_requests WHERE state NOT IN {TERMINAL_STATES_SQL}"
                ),
                [],
                |row| row.get(0),
            )?;
            if count.max(0) as usize >= max_active {
                // Dropping the transaction rolls back; nothing was written.
                return Ok(false);
            }
        }
        tx.execute(
            "INSERT INTO router_requests (request_id, idempotency_key, payload_hash, \
             payload_json, state, created_at_utc, updated_at_utc, deadline_utc, \
             owner_generation) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                new.request_id,
                new.idempotency_key,
                new.payload_hash,
                new.payload_json,
                RequestState::Queued.as_db_str(),
                new.created_at.to_rfc3339_utc(),
                new.created_at.to_rfc3339_utc(),
                new.deadline.to_rfc3339_utc(),
                new.generation,
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Pin the effective policy revision at admission (P02 item 8). Re-pinning
    /// an existing request is a no-op: a request keeps the revision it was
    /// admitted under even across recovery.
    pub fn set_policy_revision(&self, request_id: &str, revision: u64) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR IGNORE INTO router_request_policy (request_id, policy_revision, \
             pinned_at_utc) VALUES (?1, ?2, ?3)",
            params![
                request_id,
                revision as i64,
                Timestamp::now_utc().to_rfc3339_utc()
            ],
        )?;
        Ok(())
    }

    pub fn policy_revision(&self, request_id: &str) -> Result<Option<u64>, StoreError> {
        let conn = self.lock();
        let revision: Option<i64> = conn
            .query_row(
                "SELECT policy_revision FROM router_request_policy WHERE request_id = ?1",
                params![request_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(revision.map(|value| value.max(0) as u64))
    }

    pub fn get_request(&self, request_id: &str) -> Result<Option<StoredRequest>, StoreError> {
        let conn = self.lock();
        let sql = format!("SELECT {REQUEST_COLUMNS} FROM router_requests WHERE request_id = ?1");
        conn.query_row(&sql, params![request_id], map_request)
            .optional()
            .map_err(StoreError::from)
    }

    /// Number of non-terminal logical requests, i.e. the current bounded-queue
    /// occupancy (Phase 4 load shedding).
    pub fn count_non_terminal(&self) -> Result<usize, StoreError> {
        let conn = self.lock();
        let count: i64 = conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM router_requests WHERE state NOT IN {TERMINAL_STATES_SQL}"
            ),
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn get_by_idempotency(&self, key: &str) -> Result<Option<StoredRequest>, StoreError> {
        let conn = self.lock();
        let sql =
            format!("SELECT {REQUEST_COLUMNS} FROM router_requests WHERE idempotency_key = ?1");
        conn.query_row(&sql, params![key], map_request)
            .optional()
            .map_err(StoreError::from)
    }

    /// One page of rows in `state`, ordered by `request_id`, starting after
    /// `after_request_id` (the first page passes `None`). Projects only what the
    /// recovery sweep reads, so a page costs a few hundred bytes per row instead
    /// of the whole `payload_json` / `final_response_json` of every request in
    /// the state.
    pub fn list_by_state_page(
        &self,
        state: RequestState,
        after_request_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RecoverRow>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(LIST_BY_STATE_PAGE_SQL)?;
        let rows = stmt.query_map(
            params![state.as_db_str(), after_request_id, limit.max(1) as i64],
            map_recover_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Recent logical requests, newest first (diagnostics / `wind router
    /// requests`). Bounded by `limit`.
    ///
    /// `created_at_utc` is variable-width text, so the sort runs on
    /// [`schema::ts_order_key`] — see that function for why the raw column
    /// orders the wrong way.
    pub fn list_recent(&self, limit: usize) -> Result<Vec<StoredRequest>, StoreError> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {REQUEST_COLUMNS} FROM router_requests \
             ORDER BY {} DESC, request_id DESC LIMIT ?1",
            ts_order_key("created_at_utc")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![limit.max(1) as i64], map_request)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Atomic `Queued -> Running` transition that also opens the attempt row.
    /// Fenced by `generation`; returns the assigned attempt number.
    /// `credential_ref` is the selected pool `credential_id` (a reference, never
    /// a secret), or `router-managed` when no pool is configured.
    pub fn begin_run(
        &self,
        request_id: &str,
        generation: u64,
        provider_id: &str,
        model_id: &str,
        credential_ref: &str,
        now: Timestamp,
    ) -> Result<Option<u32>, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let current: Option<(i64, String, i64)> = tx
            .query_row(
                "SELECT owner_generation, state, attempts_count FROM router_requests \
                 WHERE request_id = ?1",
                params![request_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((owner_generation, state, attempts_count)) = current else {
            return Ok(None);
        };
        if owner_generation as u64 != generation || state != RequestState::Queued.as_db_str() {
            return Ok(None);
        }
        let attempt_number = (attempts_count.max(0) as u32).saturating_add(1);
        tx.execute(
            "UPDATE router_requests SET state = ?1, attempts_count = ?2, updated_at_utc = ?3 \
             WHERE request_id = ?4",
            params![
                RequestState::Running.as_db_str(),
                attempt_number,
                now.to_rfc3339_utc(),
                request_id
            ],
        )?;
        let attempt_id = format!("{request_id}:{attempt_number}");
        tx.execute(
            "INSERT INTO router_attempts (attempt_id, request_id, attempt_number, generation, \
             provider_id, model_id, credential_ref, started_at_utc, outcome) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                attempt_id,
                request_id,
                attempt_number,
                generation,
                provider_id,
                model_id,
                credential_ref,
                now.to_rfc3339_utc(),
                ATTEMPT_RUNNING,
            ],
        )?;
        tx.commit()?;
        Ok(Some(attempt_number))
    }

    pub fn append_event(
        &self,
        request_id: &str,
        generation: u64,
        event: &ModelStreamEvent,
        now: Timestamp,
    ) -> Result<Option<u64>, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let current: Option<i64> = tx
            .query_row(
                "SELECT owner_generation FROM router_requests WHERE request_id = ?1",
                params![request_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(owner_generation) = current else {
            return Ok(None);
        };
        if owner_generation as u64 != generation {
            return Ok(None);
        }
        let terminal: bool = tx.query_row(
            &format!(
                "SELECT state IN {TERMINAL_STATES_SQL} FROM router_requests WHERE request_id = ?1"
            ),
            params![request_id],
            |row| row.get(0),
        )?;
        if terminal {
            return Ok(None);
        }
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM router_events WHERE request_id = ?1",
            params![request_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO router_events (request_id, seq, event_type, event_json, created_at_utc) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                request_id,
                seq,
                event_type(event),
                serde_json::to_string(event)?,
                now.to_rfc3339_utc(),
            ],
        )?;
        if let Some(reason) = commitment_reason_of(event) {
            tx.execute(
                "UPDATE router_requests SET committed = 1, commitment_reason = ?1, \
                 updated_at_utc = ?2 WHERE request_id = ?3",
                params![commitment_db(reason), now.to_rfc3339_utc(), request_id],
            )?;
        }
        tx.commit()?;
        Ok(Some(seq as u64))
    }

    pub fn last_seq(&self, request_id: &str) -> Result<u64, StoreError> {
        let conn = self.lock();
        let seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM router_events WHERE request_id = ?1",
            params![request_id],
            |row| row.get(0),
        )?;
        Ok(seq.max(0) as u64)
    }

    pub fn events_after(
        &self,
        request_id: &str,
        after_seq: u64,
    ) -> Result<Vec<(u64, ModelStreamEvent)>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT seq, event_json FROM router_events WHERE request_id = ?1 AND seq > ?2 \
             ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![request_id, after_seq as i64], |row| {
            let seq: i64 = row.get(0)?;
            let raw: String = row.get(1)?;
            Ok((seq as u64, raw))
        })?;
        let mut events = Vec::new();
        for row in rows {
            let (seq, raw) = row?;
            let event: ModelStreamEvent = serde_json::from_str(&raw)?;
            events.push((seq, event));
        }
        Ok(events)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finalize_success(
        &self,
        request_id: &str,
        generation: u64,
        final_response_json: &str,
        attempts_json: &str,
        instance_id: &str,
        committed: bool,
        commitment_reason: Option<CommitmentReason>,
        usage_json: Option<&str>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let updated = tx.execute(
            &format!(
                "UPDATE router_requests SET state = ?1, final_response_json = ?2, error_json = NULL, \
                 attempts_json = ?3, instance_id = ?4, committed = ?5, commitment_reason = ?6, \
                 updated_at_utc = ?7 WHERE request_id = ?8 AND owner_generation = ?9 \
                 AND state NOT IN {TERMINAL_STATES_SQL}"
            ),
            params![
                RequestState::Succeeded.as_db_str(),
                final_response_json,
                attempts_json,
                instance_id,
                committed as i64,
                commitment_reason.map(commitment_db),
                now.to_rfc3339_utc(),
                request_id,
                generation,
            ],
        )?;
        if updated > 0 {
            tx.execute(
                "UPDATE router_attempts SET outcome = ?1, finished_at_utc = ?2, usage_json = ?3 \
                 WHERE request_id = ?4 AND outcome = ?5",
                params![
                    ATTEMPT_COMPLETED,
                    now.to_rfc3339_utc(),
                    usage_json,
                    request_id,
                    ATTEMPT_RUNNING,
                ],
            )?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finalize_failure(
        &self,
        request_id: &str,
        generation: u64,
        state: RequestState,
        error_json: Option<&str>,
        attempts_json: &str,
        outcome: &str,
        committed: bool,
        commitment_reason: Option<CommitmentReason>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let updated = tx.execute(
            &format!(
                "UPDATE router_requests SET state = ?1, error_json = ?2, attempts_json = ?3, \
                 committed = ?4, commitment_reason = ?5, updated_at_utc = ?6 \
                 WHERE request_id = ?7 AND owner_generation = ?8 AND state NOT IN {TERMINAL_STATES_SQL}"
            ),
            params![
                state.as_db_str(),
                error_json,
                attempts_json,
                committed as i64,
                commitment_reason.map(commitment_db),
                now.to_rfc3339_utc(),
                request_id,
                generation,
            ],
        )?;
        if updated > 0 {
            tx.execute(
                "UPDATE router_attempts SET outcome = ?1, finished_at_utc = ?2, error_kind = ?3 \
                 WHERE request_id = ?4 AND outcome = ?5",
                params![
                    outcome,
                    now.to_rfc3339_utc(),
                    error_kind(error_json),
                    request_id,
                    ATTEMPT_RUNNING,
                ],
            )?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    /// Durable cancel: any non-terminal request becomes `Cancelled`.
    pub fn cancel(
        &self,
        request_id: &str,
        now: Timestamp,
    ) -> Result<Option<StoredRequest>, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            &format!(
                "UPDATE router_requests SET state = ?1, updated_at_utc = ?2 \
                 WHERE request_id = ?3 AND state NOT IN {TERMINAL_STATES_SQL}"
            ),
            params![
                RequestState::Cancelled.as_db_str(),
                now.to_rfc3339_utc(),
                request_id
            ],
        )?;
        tx.execute(
            "UPDATE router_attempts SET outcome = ?1, finished_at_utc = ?2 \
             WHERE request_id = ?3 AND outcome = ?4",
            params![
                ATTEMPT_INTERRUPTED,
                now.to_rfc3339_utc(),
                request_id,
                ATTEMPT_RUNNING
            ],
        )?;
        let sql = format!("SELECT {REQUEST_COLUMNS} FROM router_requests WHERE request_id = ?1");
        let stored = tx
            .query_row(&sql, params![request_id], map_request)
            .optional()?;
        tx.commit()?;
        Ok(stored)
    }

    /// Durable expiry: any non-terminal request becomes `Expired`.
    pub fn expire(
        &self,
        request_id: &str,
        generation: u64,
        error_json: &str,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let updated = tx.execute(
            &format!(
                "UPDATE router_requests SET state = ?1, error_json = ?2, updated_at_utc = ?3 \
                 WHERE request_id = ?4 AND owner_generation = ?5 \
                 AND state NOT IN {TERMINAL_STATES_SQL}"
            ),
            params![
                RequestState::Expired.as_db_str(),
                error_json,
                now.to_rfc3339_utc(),
                request_id,
                generation
            ],
        )?;
        if updated > 0 {
            tx.execute(
                "UPDATE router_attempts SET outcome = ?1, finished_at_utc = ?2 \
                 WHERE request_id = ?3 AND outcome = ?4",
                params![
                    ATTEMPT_INTERRUPTED,
                    now.to_rfc3339_utc(),
                    request_id,
                    ATTEMPT_RUNNING
                ],
            )?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    /// Quota wait: `Queued | Running -> WaitingRetry` with the earliest retry
    /// moment. No attempt row is opened, so waiting for a credential never
    /// consumes the physical-attempt budget (ROUTER-09).
    pub fn wait_for_quota(
        &self,
        request_id: &str,
        generation: u64,
        next_eligible_at: Timestamp,
        error_json: &str,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let conn = self.lock();
        let updated = conn.execute(
            &format!(
                "UPDATE router_requests SET state = ?1, next_eligible_at_utc = ?2, error_json = ?3, \
                 updated_at_utc = ?4 WHERE request_id = ?5 AND owner_generation = ?6 \
                 AND state IN (?7, ?8) AND state NOT IN {TERMINAL_STATES_SQL}"
            ),
            params![
                RequestState::WaitingRetry.as_db_str(),
                next_eligible_at.to_rfc3339_utc(),
                error_json,
                now.to_rfc3339_utc(),
                request_id,
                generation,
                RequestState::Queued.as_db_str(),
                RequestState::Running.as_db_str(),
            ],
        )?;
        Ok(updated > 0)
    }

    /// `Running -> WaitingRetry`; keeps `next_eligible_at_utc` for recovery.
    pub fn schedule_retry(
        &self,
        request_id: &str,
        generation: u64,
        next_eligible_at: Timestamp,
        error_json: &str,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let updated = tx.execute(
            "UPDATE router_requests SET state = ?1, next_eligible_at_utc = ?2, error_json = ?3, \
             updated_at_utc = ?4 WHERE request_id = ?5 AND owner_generation = ?6 AND state = ?7",
            params![
                RequestState::WaitingRetry.as_db_str(),
                next_eligible_at.to_rfc3339_utc(),
                error_json,
                now.to_rfc3339_utc(),
                request_id,
                generation,
                RequestState::Running.as_db_str(),
            ],
        )?;
        if updated > 0 {
            tx.execute(
                "UPDATE router_attempts SET outcome = ?1, finished_at_utc = ?2, error_kind = ?3 \
                 WHERE request_id = ?4 AND outcome = ?5",
                params![
                    ATTEMPT_FAILED,
                    now.to_rfc3339_utc(),
                    error_kind(Some(error_json)),
                    request_id,
                    ATTEMPT_RUNNING
                ],
            )?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    /// Recovery: `Running -> RecoveryRequired`, then the caller finalizes.
    pub fn mark_recovery_required(
        &self,
        request_id: &str,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let conn = self.lock();
        let updated = conn.execute(
            "UPDATE router_requests SET state = ?1, updated_at_utc = ?2 \
             WHERE request_id = ?3 AND state = ?4",
            params![
                RequestState::RecoveryRequired.as_db_str(),
                now.to_rfc3339_utc(),
                request_id,
                RequestState::Running.as_db_str()
            ],
        )?;
        Ok(updated > 0)
    }

    /// Recovery: mark in-flight attempts as having an unknown outcome.
    pub fn mark_running_attempts_unknown(
        &self,
        request_id: &str,
        now: Timestamp,
    ) -> Result<usize, StoreError> {
        let conn = self.lock();
        let updated = conn.execute(
            "UPDATE router_attempts SET outcome = ?1, finished_at_utc = ?2 \
             WHERE request_id = ?3 AND outcome = ?4",
            params![
                ATTEMPT_UNKNOWN,
                now.to_rfc3339_utc(),
                request_id,
                ATTEMPT_RUNNING
            ],
        )?;
        Ok(updated)
    }

    /// Unconditional state write used only by the startup sweep (fencing is
    /// applied by bumping the generation before the sweep).
    pub fn force_state(
        &self,
        request_id: &str,
        state: RequestState,
        error_json: Option<&str>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let conn = self.lock();
        let updated = conn.execute(
            &format!(
                "UPDATE router_requests SET state = ?1, error_json = ?2, updated_at_utc = ?3 \
                 WHERE request_id = ?4 AND state NOT IN {TERMINAL_STATES_SQL}"
            ),
            params![
                state.as_db_str(),
                error_json,
                now.to_rfc3339_utc(),
                request_id
            ],
        )?;
        Ok(updated > 0)
    }

    pub fn set_owner_generation(
        &self,
        request_id: &str,
        generation: u64,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE router_requests SET owner_generation = ?1, updated_at_utc = ?2 \
             WHERE request_id = ?3",
            params![generation, now.to_rfc3339_utc(), request_id],
        )?;
        Ok(())
    }

    /// `WaitingRetry -> Queued` once the cooldown elapsed, unless the deadline
    /// already passed (then `Expired`). Returns whether the request is ready.
    ///
    /// `Ok(false)` is **not** a licence to abandon the request (Phase 4 H9).
    /// Besides "now terminal" (just expired, already terminal, or unknown) it
    /// also means *still parked*: `WaitingRetry` with `next_eligible_at_utc` in
    /// the future, i.e. the request is still eligible and must be re-driven. A
    /// caller woken before the park deadline has to re-arm the loop, which
    /// re-checks terminality and the deadline at its head — returning here
    /// instead strands the request in `WaitingRetry` with no dispatch, no event
    /// and no terminal state, and nothing else in the service ever expires a
    /// parked row. That is why the park deadline is deliberately left in place.
    pub fn activate_ready(&self, request_id: &str, now: Timestamp) -> Result<bool, StoreError> {
        let conn = self.lock();
        let current: Option<(String, String, Option<String>)> = conn
            .query_row(
                "SELECT state, deadline_utc, next_eligible_at_utc FROM router_requests \
                 WHERE request_id = ?1",
                params![request_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((state, deadline_raw, next_raw)) = current else {
            return Ok(false);
        };
        let deadline = parse_timestamp(&deadline_raw)?;
        if deadline <= now {
            conn.execute(
                &format!(
                    "UPDATE router_requests SET state = ?1, updated_at_utc = ?2 \
                     WHERE request_id = ?3 AND state NOT IN {TERMINAL_STATES_SQL}"
                ),
                params![
                    RequestState::Expired.as_db_str(),
                    now.to_rfc3339_utc(),
                    request_id
                ],
            )?;
            return Ok(false);
        }
        match state.as_str() {
            "Queued" => Ok(true),
            "WaitingRetry" => {
                if let Some(raw) = next_raw {
                    if parse_timestamp(&raw)? > now {
                        return Ok(false);
                    }
                }
                let updated = conn.execute(
                    "UPDATE router_requests SET state = ?1, next_eligible_at_utc = NULL, \
                     updated_at_utc = ?2 WHERE request_id = ?3 AND state = ?4",
                    params![
                        RequestState::Queued.as_db_str(),
                        now.to_rfc3339_utc(),
                        request_id,
                        RequestState::WaitingRetry.as_db_str()
                    ],
                )?;
                Ok(updated > 0)
            }
            _ => Ok(false),
        }
    }

    /// Bump the service owner generation (fencing token) and return it.
    pub fn bump_ownership(
        &self,
        service_id: &str,
        lease_expires_at: Timestamp,
    ) -> Result<u64, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO router_ownership (service_id, owner_generation, lease_expires_at_utc) \
             VALUES (?1, 1, ?2) ON CONFLICT(service_id) DO UPDATE SET \
             owner_generation = router_ownership.owner_generation + 1, \
             lease_expires_at_utc = excluded.lease_expires_at_utc",
            params![service_id, lease_expires_at.to_rfc3339_utc()],
        )?;
        let generation: i64 = tx.query_row(
            "SELECT owner_generation FROM router_ownership WHERE service_id = ?1",
            params![service_id],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(generation.max(0) as u64)
    }

    pub fn attempts_for(&self, request_id: &str) -> Result<Vec<PersistedAttempt>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT attempt_id, attempt_number, generation, provider_id, model_id, \
             started_at_utc, finished_at_utc, outcome, error_kind, usage_json \
             FROM router_attempts WHERE request_id = ?1 ORDER BY attempt_number ASC",
        )?;
        let rows = stmt.query_map(params![request_id], |row| {
            Ok(PersistedAttempt {
                attempt_id: row.get(0)?,
                attempt_number: row.get::<_, i64>(1)?.max(0) as u32,
                generation: row.get::<_, i64>(2)?.max(0) as u64,
                provider_id: row.get(3)?,
                model_id: row.get(4)?,
                started_at_utc: row.get(5)?,
                finished_at_utc: row.get(6)?,
                outcome: row.get(7)?,
                error_kind: row.get(8)?,
                usage_json: row.get(9)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Retention prune (ADR-017 Phase 2 §4): delete **terminal** requests older
    /// than `before` and/or beyond the newest `max_keep` terminal requests,
    /// together with their attempt and event rows. Non-terminal requests are
    /// never touched. Returns the number of requests deleted.
    ///
    /// The ids are selected first (ids only, never rows) and then deleted in
    /// [`PRUNE_BATCH_IDS`]-sized chunks, each chunk in its own transaction, so
    /// the write lock is released between batches instead of being held for the
    /// whole prune. Inside a chunk the child deletes run before the parent
    /// delete, so no commit point can leave an orphaned event or attempt row.
    ///
    /// A crash mid-prune keeps every already-committed chunk deleted and leaves
    /// the rest untouched: prune only ever *deletes* terminal rows, and the next
    /// run re-derives the same work from whatever is still there.
    pub fn prune_terminal(
        &self,
        before: Option<Timestamp>,
        max_keep: Option<usize>,
    ) -> Result<u64, StoreError> {
        let ids = self.prunable_ids(before, max_keep)?;
        let deleted = ids.len() as u64;
        for batch in ids.chunks(PRUNE_BATCH_IDS) {
            self.delete_prune_batch(batch)?;
        }
        Ok(deleted)
    }

    /// Terminal request ids selected by the retention bounds, sorted and deduped.
    /// Read-only: no write transaction is held while the set is derived, which
    /// is also why the `max_keep` offset is safe to evaluate exactly once.
    ///
    /// Both bounds sort and compare on [`schema::ts_order_key`] rather than on
    /// the raw column: the stored text is variable width, so ordering it as
    /// TEXT keeps the wrong requests.
    fn prunable_ids(
        &self,
        before: Option<Timestamp>,
        max_keep: Option<usize>,
    ) -> Result<Vec<String>, StoreError> {
        let conn = self.lock();
        let mut ids: Vec<String> = Vec::new();
        if let Some(before) = before {
            let sql = format!(
                "SELECT request_id FROM router_requests WHERE state IN {TERMINAL_STATES_SQL} \
                 AND {} < {}",
                ts_order_key("updated_at_utc"),
                ts_order_key("?1")
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![before.to_rfc3339_utc()], |row| {
                row.get::<_, String>(0)
            })?;
            for row in rows {
                ids.push(row?);
            }
        }
        if let Some(max_keep) = max_keep {
            let sql = format!(
                "SELECT request_id FROM router_requests WHERE state IN {TERMINAL_STATES_SQL} \
                 ORDER BY {} DESC, request_id DESC LIMIT -1 OFFSET ?1",
                ts_order_key("created_at_utc")
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![max_keep as i64], |row| row.get::<_, String>(0))?;
            for row in rows {
                ids.push(row?);
            }
        }
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    /// One bounded prune transaction: children first, then their parents.
    fn delete_prune_batch(&self, request_ids: &[String]) -> Result<(), StoreError> {
        let placeholders = vec!["?"; request_ids.len()].join(",");
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for table in ["router_events", "router_attempts", "router_requests"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE request_id IN ({placeholders})"),
                params_from_iter(request_ids.iter()),
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// Make `idx_router_requests_state` the composite `(state, request_id)` the
/// recovery page walk needs (Phase 4 H6), whatever shape it already has.
///
/// `CREATE INDEX IF NOT EXISTS` matches on the *name*, so a database created by
/// an earlier build keeps its single-column index forever and every recovery
/// page is then sorted through a temp b-tree — a silent no-op migration. There
/// is no `user_version` gate in this store (the whole `SCHEMA` batch re-runs on
/// every open and every statement in it is `IF NOT EXISTS`), so the honest
/// migration is: read the columns the index actually has, and drop/recreate it
/// only when they differ. Steady-state opens compare two strings and do nothing.
fn ensure_state_index(conn: &Connection) -> Result<(), StoreError> {
    const NAME: &str = "idx_router_requests_state";
    let columns: Vec<String> = {
        let mut stmt = conn
            .prepare(&format!("PRAGMA index_info({NAME})"))
            .map_err(StoreError::from)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(2))
            .map_err(StoreError::from)?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    // A missing index reports no columns, so this covers "absent" too.
    if columns == ["state", "request_id"] {
        return Ok(());
    }
    conn.execute(&format!("DROP INDEX IF EXISTS {NAME}"), [])?;
    conn.execute(
        &format!("CREATE INDEX {NAME} ON router_requests(state, request_id)"),
        [],
    )?;
    Ok(())
}
