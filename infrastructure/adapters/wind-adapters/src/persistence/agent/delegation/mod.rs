//! Delegation persistence: the writer that makes migrations 0006/0011 reachable
//! from production (WA04 M0c + M2).
//!
//! # The insert-order contract
//!
//! Every delegation table references `tasks(task_id)`, and
//! `task_assignments` additionally references `task_attempts(attempt_id)`
//! (0006:44). No production path wrote `tasks` until
//! [`super::task::TaskRepository::insert_delegated`], so the whole branch was
//! unsatisfiable from production. Migration 0011:28-37 states the order and
//! this module implements it, in ONE transaction, parent-first:
//!
//! ```text
//! 1. sessions            already written by the turn path
//! 2. tasks               DelegatedTaskRow          -> insert_delegated
//! 3. task_specs          TaskSpec                 -> create_task
//! 4. task_edges          TaskEdge                 -> put_edge
//! 5. task_attempts       attempt_number 1         -> dispatch
//! 6. task_assignments    needs 2 AND 5            -> dispatch
//! 7. worker_results      needs 6                  -> record_result
//! ```
//!
//! The foreign keys enforce the ORDER (step 6 before step 5 fails immediately,
//! loudly, as a `StorageError::Constraint`) and cannot enforce the ATOMICITY,
//! which is why every `dispatch`/`create_task` below takes the caller's
//! `WriteTx` and commits nothing itself.
//!
//! # Startup recovery does not persist RUNNING
//!
//! Kafka KIP-932, verbatim: *"the `Acquired` state is not persisted ... the
//! delivery count cannot be relied upon to be precise."* So this writer never
//! records that a task is RUNNING. On startup every task that holds an open
//! lease returns to `READY` under [`DelegationRecovery`] and is re-dispatched
//! with a NEW generation. That is safe **because** of the CAS: a zombie from
//! the previous incarnation presents a generation the current assignment no
//! longer has, and [`DelegationWriter::advance_state`] refuses it in the same
//! statement that would otherwise have moved the task. Persisting RUNNING would
//! buy a cheaper recovery and cost a reconciliation algorithm that has to
//! guess whether a vanished worker ever produced an effect — the exact problem
//! `control_executions` solves with `NEEDS_RECONCILIATION`, and one branch
//! further along the same trade-off does not need it.
//!
//! # The durable `scheduler_epoch`
//!
//! `AssignmentLease::scheduler_epoch` (scheduler/lease.rs:36) is the only token
//! that can refuse a pre-restart zombie, because `LeaseTable` restarts
//! `next_generation` at 0 in every fresh table. It needs a durable home.
//!
//! It has no dedicated column, and it does not need one: the epoch is a
//! per-incarnation CONSTANT handed to `LeaseTable::with_scheduler_epoch`, not a
//! per-lease fact. Only the value a new incarnation starts from has to survive
//! the restart, and `task_assignments` is a durable, monotonically growing
//! witness for it — [`DelegationWriter::scheduler_epoch`] is
//! `1 + MAX(generation)` over that table, and
//! [`DelegationRecovery::recover`] hands it back in
//! [`DelegationRecoveryReport::scheduler_epoch`]. Two consequences worth
//! stating:
//!
//! * a table that has never dispatched anything legitimately reports 1 again,
//!   because with no assignment row there is no zombie to refuse;
//! * once any assignment exists the value is strictly greater than the previous
//!   incarnation's, which is the only property the epoch is for.
//!
//! **The store deliberately does not re-check the epoch per result.** A naive
//! `presented < current_epoch` gate would refuse legitimate results: the
//! derivation grows *within* one incarnation as dispatches accumulate, so the
//! fifth dispatch of a healthy scheduler would have a "stale" epoch. The epoch
//! is enforced where it is a constant and is therefore correct — in
//! `LeaseTable::complete_from` (lease.rs:233-264), which checks it BEFORE the
//! generation and refuses without consuming the lease. What the store owes is
//! that the right value reaches that table after a restart, and that a pre-restart
//! result cannot reach the row at all; the second half is the `ACTIVE`-lease and
//! newest-generation fence in [`DelegationWriter::advance_state`], and it is
//! durable on its own.
//!
//! A reviewer who wants the value visible in the schema can add
//! `ALTER TABLE task_assignments ADD COLUMN scheduler_epoch INTEGER` in a new
//! migration and drop the derivation; 0011 is released (ADR-012) and is not
//! edited here.
//!
//! Migration 0012 did exactly that for the one place the derivation is NOT
//! sound: `task_event_inbox.scheduler_epoch`. An inbox row is written by a
//! worker that knows the epoch it ran under, and the derived value is not it —
//! the derived epoch grows *within* one incarnation, so it would refuse the
//! fifth dispatch of a healthy scheduler. A NULL there means "written before
//! the column existed" and is refused, never guessed.

mod budget;
mod fence;
mod graph;
mod history;
mod inbox;
mod recovery;
mod results;
mod writer;

pub use budget::SqliteBudgetLedger;
pub use fence::{
    Fence, FenceLoss, INTERRUPTED_BY_RESTART, INTERRUPTED_FROM_STATE, INTERRUPTED_TO_STATE,
};
pub use graph::SqliteTaskGraphStore;
pub use history::{AttemptHistoryRow, TaskAttemptHistoryRepository};
pub use inbox::{
    DelegationSnapshot, DurableAssignmentRow, DurableTaskRow, InboxEventRow, SqliteInbox,
    TaskEventInboxRepository, WORKER_HEARTBEAT_KIND, WORKER_RESULT_KIND,
};
pub use recovery::{DelegationRecovery, DelegationRecoveryReport, RequeuedTask};
pub use results::{WorkerResultRepository, WorkerResultRow};
pub use writer::{DelegationWriter, DispatchRequest, WorkerResultRequest};

use crate::persistence::rows::{corrupt, Result};
use wind_platform::database::StorageError;

fn encode<T: serde::Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|error| {
        StorageError::Invariant(format!("delegation payload could not be encoded: {error}"))
    })
}

fn decode<T: serde::de::DeserializeOwned>(raw: &str, field: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(|error| corrupt(field, format!("{raw:?} ({error})")))
}
