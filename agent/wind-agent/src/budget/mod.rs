//! Parent-child budget reservations (WA04.P4).
//!
//! A parent reserves budget atomically before dispatching a child, settles the
//! reservation against actual usage, and keeps the reservation when usage is
//! unknown. A child retry reuses the same reservation, so it can never reserve
//! twice or reset the accumulated cost.

mod ledger;

pub use ledger::{
    BudgetAccount, BudgetAmount, BudgetError, BudgetLedger, DeadTime, DeadTimeVerdict,
    DeadTimeVeto, ReservationId, ReservationRecord, ReservationState,
};
