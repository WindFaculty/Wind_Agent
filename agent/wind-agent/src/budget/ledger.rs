//! Hierarchical budget ledger (WA04.P4.T1).
//!
//! Rules:
//! * a parent reserves before the child is dispatched, never after;
//! * a reservation is idempotent per `(parent, child)` while it is active, so a
//!   child retry cannot reserve twice;
//! * settling replaces the reservation with the actual usage;
//! * `usage unknown` keeps the reservation held (the conservative choice):
//!   the amount stays unavailable until the operator resolves it.
//!
//! One axis is not a [`BudgetAmount`] and is deliberately kept beside it:
//! [`DeadTime`], the wall clock a turn burns on model requests that returned
//! nothing. A provider that accepts a request and holds it until the deadline
//! spends the turn's own clock while advancing the task by zero bytes, so
//! without this axis a turn can lose a third of its budget to a counter that
//! never looks at it.
//!
//! # What here is live, and what is not
//!
//! Two different mechanisms share this file, and only one of them runs.
//!
//! **Not wired.** The parent-child reservation machinery — [`BudgetLedger::register`],
//! [`BudgetLedger::reserve`], [`BudgetLedger::retry`], [`BudgetLedger::settle`],
//! [`BudgetLedger::release`], [`BudgetLedger::mark_usage_unknown`] — has **no
//! production caller**. `grep -rn "BudgetLedger" agent/ apps/ services/ features/`
//! finds exactly one construction site outside this module's tests, and it is
//! the dead-time one below. The only other uses of this module's types in
//! production are the constant `BudgetAmount::ZERO` written into dispatch
//! receipts (`scheduler/dispatch.rs`, `tasks/store.rs`), which never reaches
//! this ledger. The scheduler, task store and delegation path build, compile and
//! ship, and none of them consult these rules. Treat every number this type
//! could produce as unreachable until that changes; wiring it is Phase F of
//! `docs/agent-optimization-plan.md` and needs measurement first, not a
//! connection.
//!
//! **Wired.** [`BudgetLedger::charge_dead_time`] and [`BudgetLedger::dead_time`]
//! are called from the coding loop
//! (`execution/execution_loop/step.rs`), where a request that returned nothing
//! is charged before the request-recovery decision runs.
//!
//! One caveat on that live half, because it is a property of the caller and not
//! of this file: the loop builds a fresh ledger per `execute()` call, so
//! `burned_ms` starts at zero for each turn and does not survive a resume. The
//! "per task, never reset by resume" promise in `config/tools.toml` describes
//! the count-only budget; the dead-time axis is per-`execute()` today. Closing
//! that gap means changing the loop's ownership of the ledger, which lives
//! outside this capability.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use wind_kernel::TaskId;

/// A budget measured over independent dimensions. A child fits only when every
/// dimension fits, so a cheap model call cannot spend the tool allowance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetAmount {
    pub model_calls: u32,
    pub tool_calls: u32,
    pub wall_ms: u64,
}

impl BudgetAmount {
    pub const ZERO: BudgetAmount = BudgetAmount {
        model_calls: 0,
        tool_calls: 0,
        wall_ms: 0,
    };

    pub const fn new(model_calls: u32, tool_calls: u32, wall_ms: u64) -> Self {
        Self {
            model_calls,
            tool_calls,
            wall_ms,
        }
    }

    pub const fn add(self, other: BudgetAmount) -> BudgetAmount {
        BudgetAmount {
            model_calls: self.model_calls.saturating_add(other.model_calls),
            tool_calls: self.tool_calls.saturating_add(other.tool_calls),
            wall_ms: self.wall_ms.saturating_add(other.wall_ms),
        }
    }

    pub const fn saturating_sub(self, other: BudgetAmount) -> BudgetAmount {
        BudgetAmount {
            model_calls: self.model_calls.saturating_sub(other.model_calls),
            tool_calls: self.tool_calls.saturating_sub(other.tool_calls),
            wall_ms: self.wall_ms.saturating_sub(other.wall_ms),
        }
    }

    /// True when `self` fits inside `limit` on every dimension.
    pub const fn within(self, limit: BudgetAmount) -> bool {
        self.model_calls <= limit.model_calls
            && self.tool_calls <= limit.tool_calls
            && self.wall_ms <= limit.wall_ms
    }

    pub const fn is_zero(self) -> bool {
        self.model_calls == 0 && self.tool_calls == 0 && self.wall_ms == 0
    }
}

/// The share of a turn's own wall clock that one turn may spend on model
/// requests which returned nothing usable.
///
/// ponytail: a threshold the plan already carries, not a number chosen here.
/// The G1+G3 acceptance gate is `waste% <= 30` on both routes
/// (`docs/bench-remediation-plan.md:329`), measured today at 35.0 % in process
/// (`analyze_run.py a-mimo-10`: 2 446 s of dead requests inside a 6 989 s turn).
/// Seeding the allowance at the gate is what makes the gate something the agent
/// can reach, rather than something it happens to land under.
const DEAD_TIME_SHARE_NUM: u64 = 3;
const DEAD_TIME_SHARE_DEN: u64 = 10;

/// The dead time one turn has spent on model requests that produced nothing.
///
/// This is not [`BudgetAmount::wall_ms`]. That field is the turn's clock, and
/// it moves for work too; this one moves only for the wall clock a request
/// burned while returning no answer. Keeping them apart is the whole point —
/// merged, a turn cannot tell a slow model from a provider that is not
/// answering, and the measurement in §3.6 of the plan is exactly that
/// difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeadTime {
    /// What one turn may burn on dead requests. `u64::MAX` means unbounded:
    /// saturating subtraction never reaches zero from there.
    pub allowance_ms: u64,
    /// Charged so far, including the request being judged.
    pub burned_ms: u64,
}

impl DeadTime {
    /// An account with no allowance: a turn that may not burn a single second
    /// of dead request time. The fail-closed zero, not "unlimited".
    pub const fn new(allowance_ms: u64) -> Self {
        Self {
            allowance_ms,
            burned_ms: 0,
        }
    }

    /// The allowance an account with `limit` gets: the share of its wall clock
    /// above. Derived rather than configured so an account cannot be registered
    /// with a dead-time budget nobody chose.
    const fn for_limit(limit: BudgetAmount) -> Self {
        Self::new(limit.wall_ms.saturating_mul(DEAD_TIME_SHARE_NUM) / DEAD_TIME_SHARE_DEN)
    }

    /// Charge a request that produced nothing usable. Monotone and saturating:
    /// there is no refund, because those seconds are gone whether or not the
    /// caller went on to read the verdict.
    pub const fn charge(self, elapsed_ms: u64) -> Self {
        Self {
            allowance_ms: self.allowance_ms,
            burned_ms: self.burned_ms.saturating_add(elapsed_ms),
        }
    }

    /// The dead time still available to this turn.
    pub const fn remaining_ms(self) -> u64 {
        self.allowance_ms.saturating_sub(self.burned_ms)
    }

    /// True once no further dead request may be dispatched. A turn that has
    /// spent its whole allowance is out, rather than being allowed one more
    /// request it has no budget for.
    pub const fn exhausted(self) -> bool {
        self.remaining_ms() == 0
    }

    /// The decision, with the numbers that produced it.
    pub const fn verdict(self) -> DeadTimeVerdict {
        if self.exhausted() {
            DeadTimeVerdict::Vetoed(DeadTimeVeto {
                allowance_ms: self.allowance_ms,
                burned_ms: self.burned_ms,
            })
        } else {
            DeadTimeVerdict::Proceed
        }
    }
}

/// Why a turn may not dispatch another model request, carrying the numbers the
/// operator needs to see that this was a budget and not a provider defect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadTimeVeto {
    pub allowance_ms: u64,
    pub burned_ms: u64,
}

impl fmt::Display for DeadTimeVeto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "model requests burned {} ms of dead time in this turn, at or over the {} ms \
             allowance, so no further request is dispatched",
            self.burned_ms, self.allowance_ms
        )
    }
}

/// The ledger's answer about the next model request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadTimeVerdict {
    Proceed,
    Vetoed(DeadTimeVeto),
}

impl DeadTimeVerdict {
    pub const fn is_vetoed(self) -> bool {
        matches!(self, Self::Vetoed(_))
    }

    pub const fn veto(self) -> Option<DeadTimeVeto> {
        match self {
            Self::Vetoed(veto) => Some(veto),
            Self::Proceed => None,
        }
    }
}

/// Opaque reservation identifier. Capability-owned; never a provider value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReservationId(String);

impl ReservationId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ReservationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

wind_kernel::string_enum!(
    /// Lifecycle of one parent -> child reservation.
    ReservationState {
        Active => "ACTIVE",
        Settled => "SETTLED",
        UsageUnknown => "USAGE_UNKNOWN",
        Released => "RELEASED",
    }
);

/// One parent -> child reservation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservationRecord {
    pub reservation_id: ReservationId,
    pub parent_id: TaskId,
    pub child_id: TaskId,
    pub reserved: BudgetAmount,
    pub settled: BudgetAmount,
    pub state: ReservationState,
    pub attempt: u32,
    /// The reservation that took this `(parent, child)` pair over, when a later
    /// dispatch re-reserved it. `None` while the record is still the pair's own.
    ///
    /// The record is never dropped when the pair index moves on — the usage it
    /// charged is real and belongs in the ledger's history. This field is what
    /// keeps that history navigable instead of a pile: from any record you can
    /// name its successor, and from the pair you can name the current record via
    /// [`BudgetLedger::current_reservation`].
    pub superseded_by: Option<ReservationId>,
}

/// A parent task account: hard limit, settled usage and currently held reserve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetAccount {
    pub limit: BudgetAmount,
    pub settled: BudgetAmount,
    pub reserved: BudgetAmount,
    pub usage_unknown: bool,
    /// Wall clock this turn has spent on model requests that returned nothing.
    /// Not part of [`BudgetAmount`] because a dead request burns the clock
    /// without settling against any reservation: the child that died never
    /// settled, so `settled` would never see it.
    pub dead_time: DeadTime,
}

impl BudgetAccount {
    pub fn new(limit: BudgetAmount) -> Self {
        Self {
            limit,
            settled: BudgetAmount::ZERO,
            reserved: BudgetAmount::ZERO,
            usage_unknown: false,
            dead_time: DeadTime::for_limit(limit),
        }
    }

    /// Remaining budget a new child may reserve.
    pub fn available(&self) -> BudgetAmount {
        self.limit.saturating_sub(self.settled.add(self.reserved))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetError {
    UnknownTask(TaskId),
    /// The requested reservation does not fit the parent's remaining budget.
    Exhausted {
        task: TaskId,
        requested: BudgetAmount,
        available: BudgetAmount,
    },
    UnknownReservation(ReservationId),
    /// The reservation is known but holds no budget to act on: it is already
    /// `RELEASED`, already charged (`SETTLED`), or displaced by a newer
    /// reservation for the same `(parent, child)` pair.
    ///
    /// Distinct from [`BudgetError::UnknownReservation`] on purpose. Reporting
    /// "unknown" for a record the ledger is holding would send the caller
    /// looking for a bug that is not there, when the real answer is that this
    /// record stopped owning the amount a moment earlier.
    NotHeld {
        reservation: ReservationId,
        task: TaskId,
        state: ReservationState,
    },
    /// Settling more than reserved would push the parent past its limit.
    Overrun {
        task: TaskId,
        over_by: BudgetAmount,
    },
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BudgetError::UnknownTask(task) => write!(f, "unknown budget task {task}"),
            BudgetError::Exhausted { task, .. } => write!(f, "budget exhausted for {task}"),
            BudgetError::UnknownReservation(id) => write!(f, "unknown reservation {id}"),
            BudgetError::NotHeld {
                reservation,
                task,
                state,
            } => write!(
                f,
                "reservation {reservation} of {task} is {state} and holds no budget to release \
                 or retry"
            ),
            BudgetError::Overrun { task, .. } => write!(f, "budget overrun for {task}"),
        }
    }
}

impl std::error::Error for BudgetError {}

/// In-memory hierarchical budget ledger. Persistence is a port; this type owns
/// the decision rules and is reused verbatim by the adapter.
#[derive(Debug, Default, Clone)]
pub struct BudgetLedger {
    accounts: BTreeMap<TaskId, BudgetAccount>,
    reservations: BTreeMap<ReservationId, ReservationRecord>,
    by_pair: BTreeMap<(TaskId, TaskId), ReservationId>,
    next_id: u64,
}

impl BudgetLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, task: TaskId, limit: BudgetAmount) {
        self.accounts
            .entry(task)
            .or_insert_with(|| BudgetAccount::new(limit));
    }

    pub fn account(&self, task: &TaskId) -> Option<&BudgetAccount> {
        self.accounts.get(task)
    }

    pub fn reservation(&self, id: &ReservationId) -> Option<&ReservationRecord> {
        self.reservations.get(id)
    }

    /// Reserve child budget from the parent. Idempotent for the active
    /// `(parent, child)` pair: a retry returns the existing reservation instead
    /// of reserving again.
    ///
    /// Re-reserving a pair whose current record is already terminal is a new
    /// dispatch, and the record it displaces is *not* dropped: it stays in the
    /// ledger as history with [`ReservationRecord::superseded_by`] naming its
    /// successor. Overwriting the pair index without that link is what made the
    /// state untraceable — the old record was still in the map, still reachable
    /// by id, and still able to move the parent's totals, with nothing on either
    /// side to say which of two records for one pair was live.
    pub fn reserve(
        &mut self,
        parent: &TaskId,
        child: &TaskId,
        amount: BudgetAmount,
    ) -> Result<ReservationId, BudgetError> {
        if let Some(existing) = self.by_pair.get(&(parent.clone(), child.clone())) {
            if let Some(record) = self.reservations.get(existing) {
                if matches!(
                    record.state,
                    ReservationState::Active | ReservationState::UsageUnknown
                ) {
                    return Ok(existing.clone());
                }
            }
        }

        let account = self
            .accounts
            .get(parent)
            .ok_or_else(|| BudgetError::UnknownTask(parent.clone()))?;
        let available = account.available();
        if !amount.within(available) {
            return Err(BudgetError::Exhausted {
                task: parent.clone(),
                requested: amount,
                available,
            });
        }

        // Retire the record this pair used to name before the index moves on.
        // The early return above guarantees it is terminal, so it holds no
        // budget: the amount it once held is already settled usage or already
        // back in the pool, and the new reservation is accounted for on its own.
        let next_id = self.next_id + 1;
        if let Some(displaced) = self.by_pair.get(&(parent.clone(), child.clone())).cloned() {
            if let Some(record) = self.reservations.get_mut(&displaced) {
                record.superseded_by = Some(ReservationId::new(format!("rsv_{next_id}")));
            }
        }

        self.next_id = next_id;
        let reservation_id = ReservationId::new(format!("rsv_{next_id}"));
        let account = self
            .accounts
            .get_mut(parent)
            .ok_or_else(|| BudgetError::UnknownTask(parent.clone()))?;
        account.reserved = account.reserved.add(amount);

        self.reservations.insert(
            reservation_id.clone(),
            ReservationRecord {
                reservation_id: reservation_id.clone(),
                parent_id: parent.clone(),
                child_id: child.clone(),
                reserved: amount,
                settled: BudgetAmount::ZERO,
                state: ReservationState::Active,
                attempt: 1,
                superseded_by: None,
            },
        );
        self.by_pair
            .insert((parent.clone(), child.clone()), reservation_id.clone());
        Ok(reservation_id)
    }

    /// The reservation a `(parent, child)` pair holds right now, if the ledger
    /// has one. The forward half of [`ReservationRecord::superseded_by`]: the
    /// pair names its current record, and that record names the one it replaced.
    pub fn current_reservation(
        &self,
        parent: &TaskId,
        child: &TaskId,
    ) -> Option<&ReservationRecord> {
        let id = self.by_pair.get(&(parent.clone(), child.clone()))?;
        self.reservations.get(id)
    }

    /// Re-arm a reservation for a retry: the amount is held for the new attempt
    /// without reserving a second time or resetting the parent's totals.
    ///
    /// A record that no longer holds budget cannot be re-armed — re-arming one
    /// would mark a record active that the pair index has already moved past,
    /// and the hold it claims would be double-counted against the successor.
    pub fn retry(&mut self, reservation: &ReservationId) -> Result<ReservationRecord, BudgetError> {
        let record = self
            .reservations
            .get_mut(reservation)
            .ok_or_else(|| BudgetError::UnknownReservation(reservation.clone()))?;
        if matches!(
            record.state,
            ReservationState::Settled | ReservationState::Released
        ) {
            return Err(BudgetError::NotHeld {
                reservation: reservation.clone(),
                task: record.parent_id.clone(),
                state: record.state,
            });
        }
        record.attempt += 1;
        record.state = ReservationState::Active;
        Ok(record.clone())
    }

    /// Settle a reservation against actual usage.
    ///
    /// * `usage_unknown = true` keeps the reservation held: without a trustworthy
    ///   measurement the amount must not be returned to the pool.
    /// * actual usage above the reservation is charged in full; the caller sees
    ///   [`BudgetError::Overrun`] but the ledger stays consistent.
    pub fn settle(
        &mut self,
        reservation: &ReservationId,
        actual: BudgetAmount,
        usage_unknown: bool,
    ) -> Result<(), BudgetError> {
        let record = self
            .reservations
            .get(reservation)
            .ok_or_else(|| BudgetError::UnknownReservation(reservation.clone()))?
            .clone();
        let parent = record.parent_id.clone();
        let reserved = record.reserved;
        let account = self
            .accounts
            .get_mut(&parent)
            .ok_or_else(|| BudgetError::UnknownTask(parent.clone()))?;

        // Undo this reservation's current contribution before applying the new
        // figure. Streaming progress is usually superseded by the final
        // completion, so re-settling replaces the earlier amount instead of
        // charging the parent twice for a single operation.
        match record.state {
            ReservationState::Active | ReservationState::UsageUnknown => {
                account.reserved = account.reserved.saturating_sub(reserved);
            }
            ReservationState::Settled => {
                account.settled = account.settled.saturating_sub(record.settled);
            }
            ReservationState::Released => {}
        }

        if usage_unknown {
            account.reserved = account.reserved.add(reserved);
            account.usage_unknown = true;
            if let Some(record) = self.reservations.get_mut(reservation) {
                record.state = ReservationState::UsageUnknown;
                record.settled = reserved;
            }
            return Ok(());
        }

        account.settled = account.settled.add(actual);
        if let Some(record) = self.reservations.get_mut(reservation) {
            record.state = ReservationState::Settled;
            record.settled = actual;
        }
        if !actual.within(account.limit) {
            return Err(BudgetError::Overrun {
                task: parent,
                over_by: actual.saturating_sub(account.limit),
            });
        }
        Ok(())
    }

    /// Lock a reservation to `USAGE_UNKNOWN`: the reserved amount stays held so
    /// the parent cannot re-spend budget whose real cost is still unconfirmed.
    /// This is the fail-closed choice; the hold is only returned once the
    /// operator resolves the usage.
    pub fn mark_usage_unknown(&mut self, reservation: &ReservationId) -> Result<(), BudgetError> {
        self.settle(reservation, BudgetAmount::ZERO, true)
    }

    /// Release an unused reservation (parent cancelled before dispatch).
    ///
    /// Idempotent. Releasing an already-`RELEASED` record returns `Ok` and
    /// changes nothing: the amount went back to the pool on the first call, and
    /// subtracting it a second time would free budget that a *different*
    /// reservation is still holding — a parent with two children in flight would
    /// find the second child's hold silently evaporated by a cleanup path that
    /// simply ran twice.
    ///
    /// A record that holds nothing for a different reason is refused rather than
    /// honoured: `SETTLED` means the amount is real charged usage, and a
    /// superseded record means the pair index has moved on. Either way the hold
    /// is not this record's to return, and guessing which half applies would be
    /// worse than saying so.
    pub fn release(&mut self, reservation: &ReservationId) -> Result<(), BudgetError> {
        let (parent, reserved, state) = {
            let record = self
                .reservations
                .get(reservation)
                .ok_or_else(|| BudgetError::UnknownReservation(reservation.clone()))?;
            (record.parent_id.clone(), record.reserved, record.state)
        };

        match state {
            ReservationState::Released => return Ok(()),
            ReservationState::Settled => {
                return Err(BudgetError::NotHeld {
                    reservation: reservation.clone(),
                    task: parent,
                    state,
                });
            }
            ReservationState::Active | ReservationState::UsageUnknown => {}
        }

        if let Some(record) = self.reservations.get_mut(reservation) {
            record.state = ReservationState::Released;
        }
        let account = self
            .accounts
            .get_mut(&parent)
            .ok_or(BudgetError::UnknownTask(parent))?;
        account.reserved = account.reserved.saturating_sub(reserved);
        Ok(())
    }

    /// The dead request time this turn has already burned, and what it may
    /// still burn. `None` for a task that was never registered: an unregistered
    /// turn has no allowance to report, which is the fail-closed answer rather
    /// than an implicit unlimited one.
    pub fn dead_time(&self, task: &TaskId) -> Option<DeadTime> {
        self.accounts.get(task).map(|account| account.dead_time)
    }

    /// Pin the dead-time allowance to a measured number instead of the share of
    /// the wall clock derived at registration. `u64::MAX` disables the bound.
    pub fn set_dead_time_allowance(
        &mut self,
        task: &TaskId,
        allowance_ms: u64,
    ) -> Result<(), BudgetError> {
        let account = self
            .accounts
            .get_mut(task)
            .ok_or_else(|| BudgetError::UnknownTask(task.clone()))?;
        account.dead_time.allowance_ms = allowance_ms;
        Ok(())
    }

    /// Charge a model request that produced nothing usable, and ask whether the
    /// turn may dispatch another one.
    ///
    /// The charge lands *before* the verdict is returned and is never refunded,
    /// so a caller that ignores the verdict still cannot make the turn's dead
    /// time look smaller than it was. A task with no account is an error, not a
    /// free pass — an unregistered turn has no allowance, and the honest
    /// response to that is to say so.
    pub fn charge_dead_time(
        &mut self,
        task: &TaskId,
        elapsed_ms: u64,
    ) -> Result<DeadTimeVerdict, BudgetError> {
        let account = self
            .accounts
            .get_mut(task)
            .ok_or_else(|| BudgetError::UnknownTask(task.clone()))?;
        account.dead_time = account.dead_time.charge(elapsed_ms);
        Ok(account.dead_time.verdict())
    }
}

#[cfg(test)]
mod tests;
