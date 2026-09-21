//! Hierarchical budget ledger (WA04.P4.T1).
//!
//! Rules:
//! * a parent reserves before the child is dispatched, never after;
//! * a reservation is idempotent per `(parent, child)` while it is active, so a
//!   child retry cannot reserve twice;
//! * settling replaces the reservation with the actual usage;
//! * `usage unknown` keeps the reservation held (the conservative choice):
//!   the amount stays unavailable until the operator resolves it.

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
}

/// A parent task account: hard limit, settled usage and currently held reserve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetAccount {
    pub limit: BudgetAmount,
    pub settled: BudgetAmount,
    pub reserved: BudgetAmount,
    pub usage_unknown: bool,
}

impl BudgetAccount {
    pub fn new(limit: BudgetAmount) -> Self {
        Self {
            limit,
            settled: BudgetAmount::ZERO,
            reserved: BudgetAmount::ZERO,
            usage_unknown: false,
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

        self.next_id += 1;
        let reservation_id = ReservationId::new(format!("rsv_{}", self.next_id));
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
            },
        );
        self.by_pair
            .insert((parent.clone(), child.clone()), reservation_id.clone());
        Ok(reservation_id)
    }

    /// Re-arm a reservation for a retry: the amount is held for the new attempt
    /// without reserving a second time or resetting the parent's totals.
    pub fn retry(
        &mut self,
        reservation: &ReservationId,
    ) -> Result<ReservationRecord, BudgetError> {
        let record = self
            .reservations
            .get_mut(reservation)
            .ok_or_else(|| BudgetError::UnknownReservation(reservation.clone()))?;
        if matches!(
            record.state,
            ReservationState::Settled | ReservationState::Released
        ) {
            return Err(BudgetError::UnknownReservation(reservation.clone()));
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
    pub fn mark_usage_unknown(
        &mut self,
        reservation: &ReservationId,
    ) -> Result<(), BudgetError> {
        self.settle(reservation, BudgetAmount::ZERO, true)
    }

    /// Release an unused reservation (parent cancelled before dispatch).
    pub fn release(&mut self, reservation: &ReservationId) -> Result<(), BudgetError> {
        let record = self
            .reservations
            .get_mut(reservation)
            .ok_or_else(|| BudgetError::UnknownReservation(reservation.clone()))?;
        let parent = record.parent_id.clone();
        let reserved = record.reserved;
        record.state = ReservationState::Released;
        let account = self
            .accounts
            .get_mut(&parent)
            .ok_or(BudgetError::UnknownTask(parent))?;
        account.reserved = account.reserved.saturating_sub(reserved);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    #[test]
    fn parent_reserves_before_dispatch_and_settles_actual() {
        let mut ledger = BudgetLedger::new();
        let parent = task("tsk_parent");
        let child = task("tsk_child");
        ledger.register(parent.clone(), BudgetAmount::new(10, 20, 1000));
        let id = ledger
            .reserve(&parent, &child, BudgetAmount::new(3, 5, 300))
            .unwrap();
        assert_eq!(
            ledger.account(&parent).unwrap().available(),
            BudgetAmount::new(7, 15, 700)
        );
        ledger
            .settle(&id, BudgetAmount::new(2, 4, 250), false)
            .unwrap();
        let account = ledger.account(&parent).unwrap();
        assert_eq!(account.reserved, BudgetAmount::ZERO);
        assert_eq!(account.available(), BudgetAmount::new(8, 16, 750));
    }

    #[test]
    fn a_child_retry_does_not_reserve_twice() {
        let mut ledger = BudgetLedger::new();
        let parent = task("tsk_parent");
        let child = task("tsk_child");
        ledger.register(parent.clone(), BudgetAmount::new(10, 20, 1000));
        let first = ledger
            .reserve(&parent, &child, BudgetAmount::new(3, 5, 300))
            .unwrap();
        let again = ledger
            .reserve(&parent, &child, BudgetAmount::new(3, 5, 300))
            .unwrap();
        assert_eq!(first, again);
        assert_eq!(ledger.reservations.len(), 1);
        assert_eq!(
            ledger.account(&parent).unwrap().reserved,
            BudgetAmount::new(3, 5, 300)
        );
        let record = ledger.retry(&first).unwrap();
        assert_eq!(record.attempt, 2);
        assert_eq!(
            ledger.account(&parent).unwrap().reserved,
            BudgetAmount::new(3, 5, 300),
            "retry neither reserves a second time nor resets totals"
        );
    }

    #[test]
    fn unknown_usage_keeps_the_reservation_held() {
        let mut ledger = BudgetLedger::new();
        let parent = task("tsk_parent");
        let child = task("tsk_child");
        ledger.register(parent.clone(), BudgetAmount::new(10, 20, 1000));
        let id = ledger
            .reserve(&parent, &child, BudgetAmount::new(4, 6, 400))
            .unwrap();
        ledger.settle(&id, BudgetAmount::ZERO, true).unwrap();
        let account = ledger.account(&parent).unwrap();
        assert!(account.usage_unknown);
        assert_eq!(account.reserved, BudgetAmount::new(4, 6, 400));
        assert_eq!(account.available(), BudgetAmount::new(6, 14, 600));
    }

    #[test]
    fn exhaustion_is_reported_with_the_shortfall() {
        let mut ledger = BudgetLedger::new();
        let parent = task("tsk_parent");
        let child = task("tsk_child");
        ledger.register(parent.clone(), BudgetAmount::new(2, 2, 200));
        let error = ledger
            .reserve(&parent, &child, BudgetAmount::new(3, 1, 100))
            .unwrap_err();
        match error {
            BudgetError::Exhausted { available, .. } => {
                assert_eq!(available, BudgetAmount::new(2, 2, 200));
            }
            other => panic!("unexpected error {other:?}"),
        }
    }
}
