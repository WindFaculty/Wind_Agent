use super::{decode, encode};
use crate::persistence::rows::{corrupt, Result};
use std::cell::RefCell;
use std::sync::Arc;
use wind_agent::budget::{
    BudgetAccount, BudgetAmount, BudgetError, BudgetLedger, ReservationId, ReservationRecord,
    ReservationState,
};
use wind_kernel::{ErrorCode, RuntimeError, TaskId, Timestamp};
use wind_platform::database::{ReadConn, Storage, StorageError, WriteTx};

// ---------------------------------------------------------------------------
// Budget
// ---------------------------------------------------------------------------

/// `BudgetLedger`'s decision rules over durable `budget_reservations` rows.
///
/// The capability owns the DECISION (`reserve` returning `Exhausted`, the
/// `usage_unknown` hold); this type owns the DURABILITY. Every mutating call
/// rebuilds the ledger from the rows *inside the same transaction that writes
/// the new one*, so there is no window in which the in-memory view is ahead of
/// the database and nothing to reconcile after a crash.
pub struct SqliteBudgetLedger {
    storage: Arc<Storage>,
    inner: RefCell<BudgetLedger>,
}

impl SqliteBudgetLedger {
    pub fn open(storage: Arc<Storage>) -> Result<Self> {
        let inner = storage.read(rebuild_ledger)?;
        Ok(Self {
            storage,
            inner: RefCell::new(inner),
        })
    }

    pub fn account(&self, task: &TaskId) -> Option<BudgetAccount> {
        self.inner.borrow().account(task).cloned()
    }

    pub fn current_reservation(
        &self,
        parent: &TaskId,
        child: &TaskId,
    ) -> Option<ReservationRecord> {
        self.inner
            .borrow()
            .current_reservation(parent, child)
            .cloned()
    }

    /// Give a task an account. The limit's durable home is `task_specs.budget`
    /// (0006:8), written by [`DelegationWriter::create_task`](super::writer::DelegationWriter::create_task) — the spec IS the
    /// task's budget, so there is no second place to keep it and a limit for a
    /// task with no spec row does not survive a restart.
    pub fn register(&mut self, task: TaskId, limit: BudgetAmount) {
        self.inner.borrow_mut().register(task, limit);
    }

    /// Reserve child budget from the parent. Idempotent per `(parent, child)`
    /// while the reservation is active, so a child retry cannot reserve twice.
    pub fn reserve(
        &mut self,
        parent: &TaskId,
        child: &TaskId,
        amount: BudgetAmount,
    ) -> Result<ReservationId> {
        let (parent, child) = (parent.clone(), child.clone());
        self.mutate(move |ledger| {
            let id = ledger.reserve(&parent, &child, amount).map_err(budget_error)?;
            Ok((id, parent, child))
        })
    }

    /// Settle against actual usage. `usage_unknown = true` KEEPS the
    /// reservation held: without a trustworthy measurement the amount must not
    /// go back to the pool, and the durable row is written with
    /// `settled = reserved` so a reload reproduces the hold.
    pub fn settle(
        &mut self,
        reservation: &ReservationId,
        actual: BudgetAmount,
        usage_unknown: bool,
    ) -> Result<()> {
        let reservation = reservation.clone();
        self.mutate(move |ledger| {
            ledger
                .settle(&reservation, actual, usage_unknown)
                .map_err(budget_error)?;
            pair_of(ledger, &reservation)
        })
    }

    /// Lock a reservation to `USAGE_UNKNOWN`. The hold stays until an operator
    /// resolves the usage; nothing else may return it to the pool.
    pub fn mark_usage_unknown(&mut self, reservation: &ReservationId) -> Result<()> {
        self.settle(reservation, BudgetAmount::ZERO, true)
    }

    /// Re-arm for a retry without reserving a second time.
    pub fn retry(
        &mut self,
        reservation: &ReservationId,
    ) -> Result<ReservationRecord> {
        let reservation = reservation.clone();
        self.mutate(move |ledger| {
            let record = ledger.retry(&reservation).map_err(budget_error)?;
            let (parent, child) = (record.parent_id.clone(), record.child_id.clone());
            Ok((record, parent, child))
        })
    }

    /// Return an unused reservation to the parent's pool. Idempotent, including
    /// across a restart: a `RELEASED` row is rehydrated by `release`, so a
    /// second call finds the record it already emptied.
    pub fn release(&mut self, reservation: &ReservationId) -> Result<()> {
        let reservation = reservation.clone();
        self.mutate(move |ledger| {
            ledger.release(&reservation).map_err(budget_error)?;
            pair_of(ledger, &reservation)
        })
    }

    /// Rebuild, decide, persist, adopt — one transaction, one in-memory view.
    ///
    /// The closure returns the `(parent, child)` pair it touched so exactly
    /// that pair's row is rewritten. A full-table rewrite would need an
    /// enumeration of the ledger's records, and `BudgetLedger` exposes none:
    /// the pair index is the only way in, which is also the only thing the
    /// durable model stores (0006:85).
    fn mutate<T: Send + 'static>(
        &mut self,
        decide: impl FnOnce(&mut BudgetLedger) -> Result<(T, TaskId, TaskId)>
            + Send
            + 'static,
    ) -> Result<T> {
        let storage = Arc::clone(&self.storage);
        let outcome = storage.commit(move |tx| {
            let mut ledger = rebuild_ledger(&tx.as_read())?;
            let (value, parent, child) = decide(&mut ledger)?;
            let now = Timestamp::now_utc();
            if let Some(record) = ledger.current_reservation(&parent, &child) {
                write_reservation(tx, record, now)?;
            }
            Ok((value, ledger))
        });
        match outcome {
            Ok((value, ledger)) => {
                *self.inner.borrow_mut() = ledger;
                Ok(value)
            }
            Err(error) => {
                // The decision was rolled back, so the cached view may be ahead
                // of the rows. Re-read rather than serve it.
                match storage.read(rebuild_ledger) {
                    Ok(ledger) => *self.inner.borrow_mut() = ledger,
                    Err(refresh) => tracing::error!(
                        component = "wind-adapters",
                        event = "delegation.budget_reload_failed",
                        error = %refresh,
                        "budget ledger could not be reloaded after a failed mutation"
                    ),
                }
                Err(error)
            }
        }
    }
}

/// The pair a reservation belongs to, taken from the ledger that just applied
/// the decision. The decision succeeded, so the record is there.
fn pair_of(
    ledger: &BudgetLedger,
    reservation: &ReservationId,
) -> Result<((), TaskId, TaskId)> {
    let record = ledger
        .reservation(reservation)
        .ok_or_else(|| StorageError::Invariant(format!("reservation {reservation} vanished")))?;
    Ok(((), record.parent_id.clone(), record.child_id.clone()))
}

/// Rebuild a decision-ready ledger from the durable rows.
///
/// The account limit lives in `task_specs.budget`; reservations are replayed in
/// `attempt` order because that is the order the amounts were taken, which is
/// what makes the sequence of `Exhausted` decisions reproduce. All four
/// reservation states rehydrate exactly — including `RELEASED`, which is
/// replayed through `release` so it holds nothing AND stays visible, which is
/// what makes a repeated `release` idempotent after a restart.
fn rebuild_ledger(conn: &ReadConn<'_>) -> Result<BudgetLedger> {
    let mut ledger = BudgetLedger::new();
    {
        let mut statement = conn
            .raw()
            .prepare("SELECT task_id, budget FROM task_specs ORDER BY task_id")
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(StorageError::from)?;
        for row in rows {
            let (task_id, budget) = row.map_err(StorageError::from)?;
            ledger.register(
                TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                decode::<BudgetAmount>(&budget, "task_specs.budget")?,
            );
        }
    }
    let mut statement = conn
        .raw()
        .prepare(
            "SELECT reservation_id, parent_task_id, child_task_id, reserved, settled, state, attempt
             FROM budget_reservations ORDER BY attempt, reservation_id",
        )
        .map_err(StorageError::from)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })
        .map_err(StorageError::from)?;
    for row in rows {
        let (id, parent, child, reserved, settled, state, attempt) =
            row.map_err(StorageError::from)?;
        let parent = TaskId::new(parent).map_err(|e| corrupt("parent_task_id", e.to_string()))?;
        let child = TaskId::new(child).map_err(|e| corrupt("child_task_id", e.to_string()))?;
        let reserved: BudgetAmount = decode(&reserved, "budget_reservations.reserved")?;
        let settled: BudgetAmount = decode(&settled, "budget_reservations.settled")?;
        let persisted = ReservationId::new(id);

        // Re-reserving a pair the durable model already holds replaces the row
        // (0006:85), so the replay always starts from the single current record.
        // The ledger mints its own id from a counter that restarts at zero, so it
        // is `live`, not the persisted id, that every later call must name.
        let live = ledger
            .reserve(&parent, &child, reserved)
            .map_err(budget_error)?;
        if live != persisted {
            tracing::debug!(
                component = "wind-adapters",
                event = "delegation.budget_replay_renumbered",
                persisted = %persisted,
                replayed = %live,
                "reservation id differs from the replayed counter; totals are unaffected"
            );
        }
        for _ in 1..attempt.max(1) {
            ledger.retry(&live).map_err(budget_error)?;
        }
        match ReservationState::parse(&state) {
            Some(ReservationState::Settled) => {
                ledger.settle(&live, settled, false).map_err(budget_error)?;
            }
            // The hold: settling with `usage_unknown = true` leaves the reserved
            // amount in `reserved` instead of returning it to the pool, which is
            // exactly what `available()` must keep reporting.
            Some(ReservationState::UsageUnknown) => {
                ledger.settle(&live, reserved, true).map_err(budget_error)?;
            }
            // Replayed through `release`, not skipped: the amount goes back to
            // the pool AND the record stays reachable, so a repeated `release`
            // is idempotent instead of reporting an unknown reservation.
            Some(ReservationState::Released) => {
                ledger.release(&live).map_err(budget_error)?;
            }
            // ACTIVE needs nothing: `reserve` already holds the amount.
            Some(ReservationState::Active) | None => {}
        }
    }
    Ok(ledger)
}

fn write_reservation(
    tx: &WriteTx<'_>,
    record: &ReservationRecord,
    now: Timestamp,
) -> Result<()> {
    // ON CONFLICT on the pair, because a re-reservation replaces the row: 0006:85
    // gives a pair ONE row, so the in-memory `superseded_by` link has nowhere
    // to live. Recorded as a real gap between the decision rules and the
    // durable model, not as an oversight.
    tx.raw()
        .execute(
            "INSERT INTO budget_reservations(reservation_id, parent_task_id, child_task_id,
                                             reserved, settled, state, attempt,
                                             created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
             ON CONFLICT(parent_task_id, child_task_id) DO UPDATE SET
                 reservation_id = excluded.reservation_id,
                 reserved       = excluded.reserved,
                 settled        = excluded.settled,
                 state          = excluded.state,
                 attempt        = excluded.attempt,
                 updated_at     = excluded.updated_at",
            rusqlite::params![
                record.reservation_id.as_str(),
                record.parent_id.as_str(),
                record.child_id.as_str(),
                encode(&record.reserved)?,
                encode(&record.settled)?,
                record.state.as_str(),
                record.attempt as i64,
                now.to_rfc3339_utc(),
            ],
        )
        .map_err(StorageError::from)?;
    Ok(())
}

/// A budget refusal is a rejected command, not a storage fault: the unit of
/// work rolls back and the caller sees the reason.
fn budget_error(error: BudgetError) -> StorageError {
    StorageError::CommandRejected(RuntimeError::new(
        ErrorCode::PreconditionMismatch,
        error.to_string(),
        "corr_delegation_budget",
    ))
}
