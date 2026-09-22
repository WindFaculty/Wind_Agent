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

mod schema;

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use wind_model::domain::{CommitmentReason, ModelStreamEvent, Timestamp};

use crate::protocol::{RequestState, TERMINAL_STATES_SQL};

use schema::{
    commitment_db, commitment_reason_of, error_kind, event_type, map_request, parse_timestamp,
    REQUEST_COLUMNS, SCHEMA,
};
pub use schema::{
    NewRequest, PersistedAttempt, ResumeEntry, StoreError, StoredRequest, ATTEMPT_COMPLETED,
    ATTEMPT_FAILED, ATTEMPT_INTERRUPTED, ATTEMPT_RUNNING, ATTEMPT_UNKNOWN,
};

/// Durable request/attempt/event store. All access is serialized through one
/// connection guarded by a mutex.
pub struct RequestStore {
    conn: Mutex<Connection>,
}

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
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn insert_request(&self, new: &NewRequest<'_>) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute(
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
        Ok(())
    }

    /// Pin the effective policy revision at admission (P02 item 8). Re-pinning
    /// an existing request is a no-op: a request keeps the revision it was
    /// admitted under even across recovery.
    pub fn set_policy_revision(
        &self,
        request_id: &str,
        revision: u64,
    ) -> Result<(), StoreError> {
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

    pub fn list_by_state(&self, state: RequestState) -> Result<Vec<StoredRequest>, StoreError> {
        let conn = self.lock();
        let sql = format!("SELECT {REQUEST_COLUMNS} FROM router_requests WHERE state = ?1");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![state.as_db_str()], map_request)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Recent logical requests, newest first (diagnostics / `wind router
    /// requests`). Bounded by `limit`.
    pub fn list_recent(&self, limit: usize) -> Result<Vec<StoredRequest>, StoreError> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {REQUEST_COLUMNS} FROM router_requests \
             ORDER BY created_at_utc DESC, request_id DESC LIMIT ?1"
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
    pub fn prune_terminal(
        &self,
        before: Option<Timestamp>,
        max_keep: Option<usize>,
    ) -> Result<u64, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let mut ids: Vec<String> = Vec::new();
        if let Some(before) = before {
            let sql = format!(
                "SELECT request_id FROM router_requests WHERE state IN {TERMINAL_STATES_SQL} \
                 AND updated_at_utc < ?1"
            );
            let mut stmt = tx.prepare(&sql)?;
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
                 ORDER BY created_at_utc DESC, request_id DESC LIMIT -1 OFFSET ?1"
            );
            let mut stmt = tx.prepare(&sql)?;
            let rows = stmt.query_map(params![max_keep as i64], |row| row.get::<_, String>(0))?;
            for row in rows {
                ids.push(row?);
            }
        }
        ids.sort();
        ids.dedup();
        for request_id in &ids {
            tx.execute(
                "DELETE FROM router_events WHERE request_id = ?1",
                params![request_id],
            )?;
            tx.execute(
                "DELETE FROM router_attempts WHERE request_id = ?1",
                params![request_id],
            )?;
            tx.execute(
                "DELETE FROM router_requests WHERE request_id = ?1",
                params![request_id],
            )?;
        }
        tx.commit()?;
        Ok(ids.len() as u64)
    }
}
