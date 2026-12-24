//! Background runs: the ledger of queued, running and finished runs, the
//! registry of their worktrees, and the slots they share with orchestration
//! workers.
//!
//! Schedules, orchestration and the company tier keep their own tables in the
//! same database file, because one transaction may have to change several of
//! them. This crate knows none of the three: where a run depends on its
//! schedule, the caller passes the question in, and [`insert_run`] and
//! [`active_run`] work inside a transaction the caller opened.

mod ledger;
mod slots;
mod store;
mod worktrees;

pub use ledger::{DecideOutcome, InsertRunOutcome, RunRow, SettleFields, active_run, insert_run};
pub use slots::{
    ParallelKey, ParallelSlots, SlotGuard, SlotKey, effective_parallel_cap, fifo_worker_wins,
    run_fifo_key, worker_fifo_key,
};
pub use store::RunLedger;
pub use worktrees::WorktreeRow;
