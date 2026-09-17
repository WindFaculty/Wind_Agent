//! Durable scheduler, worker lifecycle and lease fencing (WA04.P2).
//!
//! ```text
//! ready_queue  bounded, fair FIFO of ready tasks
//! lease        generation + CAS fencing per assignment
//! dispatch     Scheduler state machine (dispatch/complete/verify/cancel)
//! lifecycle    retry/replace/accept_partial/... decisions
//! restart      parent-restart reconciliation before new assignments
//! ```

pub mod dispatch;
pub mod lease;
pub mod lifecycle;
pub mod ready_queue;
pub mod restart;

pub use dispatch::{
    AttemptReceipt, Completion, FenceError, Scheduler, SchedulerConfig, SchedulerError,
};
pub use lease::{AssignmentLease, LeaseError, LeaseTable};
pub use lifecycle::{decide, LifecycleDecision};
pub use ready_queue::{QueueError, ReadyQueue};
pub use restart::{
    reconcile, ChildObservation, RestartAction, RestartDecision, RestartPlan,
};
