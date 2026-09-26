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
//! idempotent `UPDATE`s. Every `Held` row records the ownership generation of
//! the journal that took it, so [`BudgetJournal::load`] never reclassifies the
//! in-flight reservations of its own process.
//!
//! A generation is *live* because it stamped a heartbeat, and it stamps one
//! inside the write transaction `reserve()` already opens — no background task,
//! no extra commit, no new thread:
//!
//! ```text
//! router_budget_generations
//!   generation       the ownership generation of one process boot
//!   heartbeat_at_utc last successful admission of that generation
//! ```
//!
//! So a booting peer reclaims another generation's `Held` rows only once that
//! generation has gone quiet for [`GENERATION_HEARTBEAT_GRACE_MS`], and a live
//! peer keeps its holds. Two consequences of this table exist and are load
//! bearing: the reservations table keeps its exact column list, because
//! `production.rs::carry_over_legacy_reservations` moves rows with `SELECT *`, and
//! the whole `SCHEMA` batch is `IF NOT EXISTS` and re-runs on every open, so a
//! journal file written by an earlier build gains the table on its next open —
//! reopening is the entire migration, no operator step.

use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use wind_model::domain::Timestamp;

use crate::budget::{
    BudgetError, BudgetJournal, BudgetJournalError, BudgetJournalState, BudgetPolicy,
    BudgetReservationEntry, BudgetSnapshot, UNRESOLVED_RECLAIM_AFTER_SECONDS, USD_EPSILON,
};
use crate::persistence::ts_order_key;

/// Reservation states persisted in the journal.
pub const BUDGET_STATE_HELD: &str = "Held";
pub const BUDGET_STATE_SETTLED: &str = "Settled";
pub const BUDGET_STATE_UNKNOWN: &str = "Unknown";

/// How long a generation's last admission keeps its `Held` rows out of reach of
/// another process's [`BudgetJournal::load`].
///
/// The heartbeat is stamped by `reserve()`, so this bounds the gap between two
/// *admitted* requests, not the length of one. The longest bounded unit of work
/// in config is a physical attempt (`service.timeouts.attempt_timeout_ms`,
/// 360_000 ms by default) and `service.dispatch.max_total_attempts` (5 by
/// default) of them are the dispatch span of one logical request, so 15 minutes
/// is more than twice a single attempt and half a whole retry chain.
///
/// It is not a proof, and it is not meant to be: `time_budget_ms` is
/// client-supplied and unbounded (`state.rs::deadline_for` falls back to
/// `far_future`), so a live process *can* go this long without admitting. A peer
/// booting in that window reclassifies its rows — deliberately *not* a row-age
/// cutoff on the reservations themselves, which would reclaim a long request
/// that is very much alive. The cost of a wrong choice is not money: a
/// reclassified row keeps its whole upper bound in the committed sum (both
/// `Held` and `Unknown` are summed at `upper_bound_usd`), so the cap stays
/// exact and only `max_inflight` is under-counted until the row settles.
const GENERATION_HEARTBEAT_GRACE_MS: i64 = 900_000;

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
-- Liveness per ownership generation (H8). One row per process boot, rewritten by
-- `reserve()` inside the transaction the reservation already opened. `load()`
-- reclaims another generation's `Held` rows only when that generation has no
-- row here, or its row is older than `GENERATION_HEARTBEAT_GRACE_MS`.
CREATE TABLE IF NOT EXISTS router_budget_generations (
    generation      INTEGER PRIMARY KEY,
    heartbeat_at_utc TEXT NOT NULL
);
"#;

/// SQLite-backed [`BudgetJournal`].
pub struct SqliteBudgetJournal {
    conn: Mutex<Connection>,
    /// Ownership generation stamped on every `Held` row this journal writes.
    generation: u64,
}

/// Ownership generation of this process boot, computed once and shared by every
/// journal handle in the process.
///
/// The boot time is what makes the value honest: a restart must never inherit
/// its predecessor's identity, because [`BudgetJournal::load`] treats a matching
/// generation as "still running". A recycled value would leave a crashed
/// process's `Held` rows looking live and leak their budget instead of
/// reclaiming it conservatively. The pid rides in the high bits so two
/// processes booting in the same millisecond still differ, and the token is only
/// ever round-tripped through `as i64` — a bit-preserving reinterpretation into
/// the SQLite `INTEGER` column.
fn boot_generation() -> u64 {
    static BOOT_GENERATION: OnceLock<u64> = OnceLock::new();
    *BOOT_GENERATION.get_or_init(|| {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        millis ^ (u64::from(std::process::id()) << 32)
    })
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
            generation: boot_generation(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Release the unpriced (`Unknown`) reservations the reclaim policy no longer
    /// counts (H5). Runs inside a write transaction the caller already opened —
    /// `reserve()` on every admission, `load()` at boot — so the policy needs no
    /// timer of its own and no second commit.
    ///
    /// Two guards, both fail-closed:
    ///
    /// * age: the row must have been unpriced for longer than
    ///   [`UNRESOLVED_RECLAIM_AFTER_SECONDS`]. `load()` restamps `updated_at_utc`
    ///   when it reclassifies a peer's `Held` row, so a crash's bound survives a
    ///   full bound after the restart that discovered it.
    /// * ownership: a row belonging to *another* generation is only released
    ///   while that generation has no fresh heartbeat, because `load()` cannot
    ///   know whether the request behind a reclassified row is still running (a
    ///   row `load()` reclassified can be a live peer's live request). Our own
    ///   rows were abandoned by a request that already returned, so they need
    ///   only the age guard.
    ///
    /// `julianday` parses the RFC3339 text in both directions. An unparseable
    /// value yields NULL, the comparison is not true, and the row keeps
    /// counting.
    ///
    /// ponytail: the age predicate is a function of the timestamp column, so
    /// `idx_router_budget_state` narrows this to the `Unknown` subset but cannot
    /// seek inside it, and every candidate row is date-parsed. That is one pass
    /// over the unpriced holds per admission, which is bounded by an hour of them
    /// — small unless the provider systematically reports no cost, which is the
    /// case this policy exists for. If it shows up in a profile, store the
    /// timestamp as INTEGER epoch millis (an `ALTER TABLE` migration for
    /// existing files, and the reason the schema keeps its exact column list
    /// today) and the same predicate becomes an index range scan.
    fn reclaim_unresolved(
        &self,
        tx: &Transaction<'_>,
        now: Timestamp,
    ) -> Result<usize, rusqlite::Error> {
        tx.execute(
            "DELETE FROM router_budget_reservations \
             WHERE state = ?1 AND julianday(updated_at_utc) <= julianday(?2) \
               AND (generation = ?3 \
                    OR generation NOT IN (SELECT generation FROM router_budget_generations \
                                           WHERE julianday(heartbeat_at_utc) >= julianday(?4)))",
            params![
                BUDGET_STATE_UNKNOWN,
                ago(now, UNRESOLVED_RECLAIM_AFTER_SECONDS * 1_000).to_rfc3339_utc(),
                self.generation as i64,
                ago(now, GENERATION_HEARTBEAT_GRACE_MS).to_rfc3339_utc(),
            ],
        )
    }
}

/// `now` shifted back by `millis`, saturating at `now` so a timestamp the domain
/// cannot represent makes a cutoff fail closed (nothing ages out) rather than
/// panicking or wrapping into the future.
fn ago(now: Timestamp, millis: i64) -> Timestamp {
    now.plus_millis(-millis).unwrap_or(now)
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
        // One clock read for the whole transaction: the row, the heartbeat and
        // the reclaim cutoff all measure from the same instant.
        let now = Timestamp::now_utc();

        // H5: whatever the policy no longer counts leaves the table before the
        // admission below recomputes the committed total.
        self.reclaim_unresolved(&tx, now)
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

        let now = now.to_rfc3339_utc();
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
                self.generation as i64,
                now,
            ],
        )
        .map_err(|error| budget_backend(backend(error)))?;
        // H8: this generation is demonstrably alive, stamped in the transaction
        // the reservation already opened — the write is one extra statement in a
        // transaction that commits either way, so the common path pays no
        // additional commit, lock or fsync. One upsert per generation, so the
        // table never grows with traffic.
        tx.execute(
            "INSERT INTO router_budget_generations (generation, heartbeat_at_utc) \
             VALUES (?1, ?2) \
             ON CONFLICT(generation) DO UPDATE SET heartbeat_at_utc = excluded.heartbeat_at_utc",
            params![self.generation as i64, now],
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
        let now = Timestamp::now_utc();
        // A `Held` row owned by another generation belongs to another process,
        // and only a heartbeat tells a *running* peer from a dead one. A
        // generation that stamped one within `GENERATION_HEARTBEAT_GRACE_MS` is
        // still admitting, so its rows stay `Held` and keep counting against its
        // `max_inflight` instead of vanishing under it. A silent generation is
        // treated as gone: after a crash the provider may already have been
        // paid, so the row keeps counting as `Unknown` at its upper bound rather
        // than being silently freed — conservative in the only direction that
        // costs money.
        //
        // `updated_at_utc` is restamped because the age clock for an unpriced
        // hold starts now, not when the row was reserved: a hold discovered at
        // boot still gets a full `UNRESOLVED_RECLAIM_AFTER_SECONDS` before the
        // reclaim below may release it.
        //
        // Rows carrying our own generation are excluded outright and are never
        // touched here — they are this process's own in-flight work.
        tx.execute(
            "UPDATE router_budget_reservations SET state = ?2, settled_usd = NULL, \
             updated_at_utc = ?3 \
             WHERE state = ?1 AND generation != ?4 \
               AND generation NOT IN (SELECT generation FROM router_budget_generations \
                                      WHERE julianday(heartbeat_at_utc) >= julianday(?5))",
            params![
                BUDGET_STATE_HELD,
                BUDGET_STATE_UNKNOWN,
                now.to_rfc3339_utc(),
                self.generation as i64,
                ago(now, GENERATION_HEARTBEAT_GRACE_MS).to_rfc3339_utc(),
            ],
        )
        .map_err(backend)?;
        // H5: same policy as `reserve()`, so a ledger that boots and then sits
        // idle still drops what it no longer counts.
        self.reclaim_unresolved(&tx, now).map_err(backend)?;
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
            // `created_at_utc` holds a variable-width fractional part
            // (`to_rfc3339_utc` trims trailing zeros and omits `.0`), so a plain
            // text ORDER BY is NOT chronological: `...:00.5Z` sorts before
            // `...:00Z` and `...:00.504Z` before `...:00.5Z`. The order only
            // decides which reclaimed upper bounds are handed to the in-memory
            // ledger first, but it must still be deterministic and oldest-first.
            // `ts_order_key` normalises both the column and the comparison.
            let mut statement = tx
                .prepare(&format!(
                    "SELECT reservation_id, upper_bound_usd FROM router_budget_reservations \
                     WHERE state = ?1 ORDER BY {}, reservation_id",
                    ts_order_key("created_at_utc")
                ))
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
