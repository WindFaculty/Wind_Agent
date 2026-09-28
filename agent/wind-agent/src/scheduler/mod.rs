//! Durable scheduler, lease fencing and retry decisions (WA04.P2).
//!
//! The delegation capability is four directories, not one. Read the table
//! before assuming a file is where you think it is:
//!
//! | Directory | Holds |
//! |---|---|
//! | `scheduler/` (here) | dispatch state machine, leases, retry decisions, restart reconcile |
//! | [`crate::tasks`] | task/edge/assignment contracts, DAG validation, task store |
//! | [`crate::workers`] | the worker slot registry and its occupancy rules |
//!
//! ```text
//! ready_queue  bounded, fair FIFO of ready tasks
//! lease        generation + epoch + CAS fencing per assignment
//! dispatch     Scheduler state machine (dispatch/complete/verify/cancel)
//!              tests live in dispatch_tests.rs
//! lifecycle    retry/replace/accept_partial/... DECISIONS — not the
//!              worker lifecycle, which is `workers::WorkerRegistry`
//! restart      parent-restart reconciliation before new assignments
//! driver       the loop that drives the state machine: reap, drain the
//!              inbox, self-fence, dispatch, sleep when idle
//! ```
//!
//! Nothing renews a lease on its own. A task that runs longer than
//! `SchedulerConfig::lease_ttl_ms` must call [`Scheduler::heartbeat`] or it
//! will be fenced on the next dispatch. [`Driver`] is the supervisor-side half
//! of the answer: it tells a holder that has gone quiet for
//! `renew_deadline_ms` that it must stop.
//!
//! Three deadlines have to be told apart, because they answer different
//! questions and are validated as a set by [`SchedulerConfig::validate`]:
//!
//! | setting | question |
//! |---|---|
//! | `lease_ttl_ms` | how long a result may still arrive and count |
//! | `renew_deadline_ms` | how late a heartbeat may be before the attempt is at risk |
//! | quarantine (derived, `2 × lease_ttl_ms`) | how long a dead-but-unconfirmed slot is held |

pub mod dispatch;
pub mod driver;
pub mod lease;
pub mod lifecycle;
pub mod ready_queue;
pub mod restart;

pub use dispatch::{
    AttemptReceipt, Completion, ConfigError, FenceError, Scheduler, SchedulerConfig,
    SchedulerError, HEARTBEATS_PER_RENEW_DEADLINE, MAX_LEASE_TTL_MS, MIN_LEASE_TTL_MS,
    QUARANTINE_TTL_MULTIPLIER,
};
pub use driver::{
    AppliedEvent, Driver, DriverConfig, DriverError, FenceNotice, InMemoryInbox, InboxError,
    InboxEvent, InboxOutcome, TaskEventInbox, IDLE_SLEEP_MS, INBOX_BATCH, MAX_DISPATCH_PER_TICK,
};
pub use lease::{AssignmentLease, LeaseError, LeaseTable};
pub use lifecycle::{decide, decide_worker_death, LifecycleDecision};
pub use ready_queue::{QueueError, ReadyQueue};
pub use restart::{reconcile, ChildObservation, RestartAction, RestartDecision, RestartPlan};
