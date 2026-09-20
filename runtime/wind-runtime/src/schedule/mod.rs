//! Durable scheduling and long-task recovery (WP08, Milestone M3).
//!
//! ```text
//! job        ScheduledJob / trigger / occurrence / budget vocabulary
//! ledger     durable + in-memory jobs & occurrence dedupe
//! engine     occurrence dedupe, missed-run policy, session gating
//! admission  bounded worker slots + fair queue + quota slot release (AC06)
//! checkpoint durable checkpoints + resume after a crash
//! ```
//!
//! The module owns *policy* only: it never drives a desktop, calls a provider or
//! writes media. It decides what is due, what must park and what resumes, and
//! persists those decisions so a restart cannot duplicate an occurrence or lose
//! a finished stage.

pub mod admission;
pub mod checkpoint;
pub mod engine;
pub mod error;
pub mod job;
pub mod ledger;

pub use admission::{
    AdmissionDecision, AdmissionLimits, AdmissionState, AdmissionTicket, WorkerAdmission,
};
pub use checkpoint::{
    run_checkpointed_workflow, CheckpointLedger, DurableCheckpointLedger, MemoryCheckpointLedger,
    StageOutcome, WorkflowCheckpoint, WorkflowPlan, WorkflowRunReport,
};
pub use engine::{
    DispatchedOccurrence, MissedOccurrence, ParkedOccurrence, ScheduleEngine, ScheduleTick,
    SessionAvailability,
};
pub use error::ScheduleError;
pub use job::{
    occurrence_key, task_id_for, BudgetCeiling, JobKind, MissedRunPolicy, OccurrenceRecord,
    OccurrenceStatus, ScheduleId, ScheduledJob, TriggerSpec, DEFAULT_TIMEZONE,
    MAX_OCCURRENCES_PER_SCAN,
};
pub use ledger::{
    DurableScheduleLedger, MemoryScheduleLedger, OccurrenceInsert, ScheduleLedger,
};
