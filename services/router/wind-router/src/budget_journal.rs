//! Durable SQLite budget journal (P02 item 5).
//!
//! One table holds every reservation across its lifecycle:
//!
//! ```text
//! router_budget_reservations
//!   Held     an admitted logical request that may still be spending
//!   Settled  a priced outcome; `settled_usd` is the observed cost
//!   Unknown  an outcome the provider never priced; `upper_bound_usd` keeps counting
//! ```
//!
//! Admission recomputes the committed total from this table inside one
//! `BEGIN IMMEDIATE` transaction, so a second process (stable/beta) sharing the
//! journal cannot race past the shared cap. Settlement and abandonment are
//! idempotent `UPDATE`s; a process that dies while holding reservations leaves
//! `Held` rows that the next [`BudgetJournal::load`] converts to `Unknown`.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use wind_model::domain::Timestamp;

use crate::budget::{
    BudgetError, BudgetJournal, BudgetJournalError, BudgetJournalState, BudgetPolicy,
    BudgetReservationEntry, BudgetSnapshot, USD_EPSILON,
};

/// Reservation states persisted in the journal.
pub const BUDGET_STATE_HELD: &str = "Held";
pub const BUDGET_STATE_SETTLED: &str = "Settled";
pub const BUDGET_STATE_UNKNOWN: &str = "Unknown";

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS router_budget_reservations (
    reservation_id  TEXT PRIMARY KEY,
    request_id      TEXT NOT NULL,
    reserved_usd    REAL NOT NULL,
    retry_usd       REAL NOT NULL,
    upper_bound_usd REAL NOT NULL,
    settled_usd     REAL,
    state           TEXT NOT NULL,
    generation      INTEGER NOT NULL,
    created_at_utc  TEXT NOT NULL,
    updated_at_utc  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_router_budget_state
    ON router_budget_reservations(state);
"#;

/// SQLite-backed [`BudgetJournal`].
pub struct SqliteBudgetJournal {
    conn: Mutex<Connection>,
}

impl SqliteBudgetJournal {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, BudgetJournalError> {
        let conn = Connection::open(path).map_err(backend)?;
        Self::from_connection(conn)
    }

    pub fn open_in_memory() -> Result<Self, BudgetJournalError> {
        let conn = Connection::open_in_memory().map_err(backend)?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self, BudgetJournalError> {
        conn.busy_timeout(Duration::from_secs(5)).map_err(backend)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;\n\
             PRAGMA synchronous = NORMAL;",
        )
        .map_err(backend)?;
        conn.execute_batch(SCHEMA).map_err(backend)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn backend(error: rusqlite::Error) -> BudgetJournalError {
    BudgetJournalError::Backend(error.to_string())
}

fn budget_backend(error: BudgetJournalError) -> BudgetError {
    BudgetError::Journal(error.to_string())
}

impl BudgetJournal for SqliteBudgetJournal {
    fn reserve(
        &self,
        entry: &BudgetReservationEntry<'_>,
        policy: BudgetPolicy,
    ) -> Result<(), BudgetError> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| budget_backend(backend(error)))?;

        let existing: Option<String> = tx
            .query_row(
                "SELECT state FROM router_budget_reservations WHERE reservation_id = ?1",
                params![entry.reservation_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| budget_backend(backend(error)))?;
        match existing.as_deref() {
            Some(BUDGET_STATE_HELD) | Some(BUDGET_STATE_SETTLED) => {
                return Err(BudgetError::DuplicateReservation(
                    entry.reservation_id.to_string(),
                ));
            }
            Some(BUDGET_STATE_UNKNOWN) => {
                // A recovered logical request that was already accounted as an
                // unresolved upper bound is replaced by the new reservation,
                // exactly like the in-memory ledger: it never double-counts.
                tx.execute(
                    "DELETE FROM router_budget_reservations WHERE reservation_id = ?1",
                    params![entry.reservation_id],
                )
                .map_err(|error| budget_backend(backend(error)))?;
            }
            _ => {}
        }

        let inflight: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM router_budget_reservations WHERE state = ?1",
                params![BUDGET_STATE_HELD],
                |row| row.get(0),
            )
            .map_err(|error| budget_backend(backend(error)))?;
        let max_inflight = policy.effective_inflight();
        if inflight.max(0) as usize >= max_inflight {
            return Err(BudgetError::ConcurrencyLimit { max_inflight });
        }

        let committed: f64 = tx
            .query_row(
                "SELECT COALESCE(SUM(CASE WHEN state = ?1 THEN settled_usd \
                 ELSE upper_bound_usd END), 0.0) FROM router_budget_reservations",
                params![BUDGET_STATE_SETTLED],
                |row| row.get(0),
            )
            .map_err(|error| budget_backend(backend(error)))?;
        let requested = entry.reserved_usd + entry.retry_usd;
        let cap = policy.effective_cap();
        if committed + requested > cap + USD_EPSILON {
            return Err(BudgetError::CapExceeded {
                requested_usd: requested,
                committed_usd: committed,
                cap_usd: cap,
            });
        }

        let now = Timestamp::now_utc().to_rfc3339_utc();
        tx.execute(
            "INSERT INTO router_budget_reservations (reservation_id, request_id, \
             reserved_usd, retry_usd, upper_bound_usd, settled_usd, state, generation, \
             created_at_utc, updated_at_utc) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8, ?8)",
            params![
                entry.reservation_id,
                entry.request_id,
                entry.reserved_usd,
                entry.retry_usd,
                requested,
                BUDGET_STATE_HELD,
                entry.generation,
                now,
            ],
        )
        .map_err(|error| budget_backend(backend(error)))?;
        tx.commit()
            .map_err(|error| budget_backend(backend(error)))?;
        Ok(())
    }

    fn settle(
        &self,
        reservation_id: &str,
        actual_usd: f64,
        now: Timestamp,
    ) -> Result<(), BudgetJournalError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE router_budget_reservations SET state = ?2, settled_usd = ?3, \
             upper_bound_usd = ?3, updated_at_utc = ?4 \
             WHERE reservation_id = ?1 AND state IN (?5, ?6)",
            params![
                reservation_id,
                BUDGET_STATE_SETTLED,
                actual_usd,
                now.to_rfc3339_utc(),
                BUDGET_STATE_HELD,
                BUDGET_STATE_UNKNOWN,
            ],
        )
        .map_err(backend)?;
        // Idempotent: an already settled reservation matches no row and is left
        // exactly as it was, so a repeated settlement never charges twice.
        Ok(())
    }

    fn mark_unknown(
        &self,
        reservation_id: &str,
        upper_bound_usd: f64,
        now: Timestamp,
    ) -> Result<(), BudgetJournalError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE router_budget_reservations SET state = ?2, settled_usd = NULL, \
             upper_bound_usd = ?3, updated_at_utc = ?4 \
             WHERE reservation_id = ?1 AND state = ?5",
            params![
                reservation_id,
                BUDGET_STATE_UNKNOWN,
                upper_bound_usd,
                now.to_rfc3339_utc(),
                BUDGET_STATE_HELD,
            ],
        )
        .map_err(backend)?;
        Ok(())
    }

    fn snapshot(&self, policy: BudgetPolicy) -> Result<BudgetSnapshot, BudgetJournalError> {
        let conn = self.lock();
        let committed: (f64, f64, f64, f64, i64) = conn
            .query_row(
                "SELECT \
                   COALESCE(SUM(CASE WHEN state = ?1 THEN settled_usd ELSE 0.0 END), 0.0), \
                   COALESCE(SUM(CASE WHEN state = ?2 THEN reserved_usd ELSE 0.0 END), 0.0), \
                   COALESCE(SUM(CASE WHEN state = ?2 THEN retry_usd ELSE 0.0 END), 0.0), \
                   COALESCE(SUM(CASE WHEN state = ?3 THEN upper_bound_usd ELSE 0.0 END), 0.0), \
                   COALESCE(SUM(CASE WHEN state = ?2 THEN 1 ELSE 0 END), 0) \
                 FROM router_budget_reservations",
                params![
                    BUDGET_STATE_SETTLED,
                    BUDGET_STATE_HELD,
                    BUDGET_STATE_UNKNOWN
                ],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .map_err(backend)?;
        Ok(BudgetSnapshot {
            cap_usd: policy.effective_cap(),
            settled_usd: committed.0,
            reserved_inflight_usd: committed.1,
            reserved_retry_usd: committed.2,
            unresolved_upper_bound_usd: committed.3,
            inflight: committed.4.max(0) as usize,
            max_inflight: policy.effective_inflight(),
        })
    }

    fn load(&self) -> Result<BudgetJournalState, BudgetJournalError> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend)?;
        // A reservation still `Held` belongs to a process that is gone: after a
        // crash the provider may already have been paid, so the conservative
        // upper bound keeps counting as `Unknown`.
        tx.execute(
            "UPDATE router_budget_reservations SET state = ?2, settled_usd = NULL \
             WHERE state = ?1",
            params![BUDGET_STATE_HELD, BUDGET_STATE_UNKNOWN],
        )
        .map_err(backend)?;
        let settled: f64 = tx
            .query_row(
                "SELECT COALESCE(SUM(settled_usd), 0.0) FROM router_budget_reservations \
                 WHERE state = ?1",
                params![BUDGET_STATE_SETTLED],
                |row| row.get(0),
            )
            .map_err(backend)?;
        let mut unresolved = Vec::new();
        {
            let mut statement = tx
                .prepare(
                    "SELECT reservation_id, upper_bound_usd FROM router_budget_reservations \
                     WHERE state = ?1 ORDER BY created_at_utc, reservation_id",
                )
                .map_err(backend)?;
            let rows = statement
                .query_map(params![BUDGET_STATE_UNKNOWN], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
                })
                .map_err(backend)?;
            for row in rows {
                unresolved.push(row.map_err(backend)?);
            }
        }
        tx.commit().map_err(backend)?;
        Ok(BudgetJournalState {
            settled_usd: settled,
            unresolved,
        })
    }
}
