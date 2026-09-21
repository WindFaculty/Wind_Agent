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

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_MS: i64 = 3_600_000;

    fn sid(value: &str) -> ScheduleId {
        ScheduleId::new(value).unwrap()
    }

    #[test]
    fn test_job_spec_and_deterministic_task_id() {
        let a = sid("sch_a");
        let b = sid("sch_b");
        let t = 1_700_000_000_000_i64;

        // Same inputs always mint the same task id and ledger key, and the
        // formats are stable (a caller can rely on them across restarts).
        assert_eq!(task_id_for(&a, t), task_id_for(&a, t));
        assert_eq!(occurrence_key(&a, t), occurrence_key(&a, t));
        assert_eq!(task_id_for(&a, t), "task-sch_a-1700000000000");
        assert_eq!(occurrence_key(&a, t), format!("sch_a\u{1f}{t}"));

        // Distinct schedules and distinct timestamps never share an identity.
        assert_ne!(task_id_for(&a, t), task_id_for(&b, t));
        assert_ne!(task_id_for(&a, t), task_id_for(&a, t + 1));
        assert_ne!(occurrence_key(&a, t), occurrence_key(&b, t));
        assert_ne!(occurrence_key(&a, t), occurrence_key(&a, t + 1));

        // An interval trigger fires at anchor + k*every, monotonically.
        let trigger = TriggerSpec::interval(HOUR_MS, t).unwrap();
        assert_eq!(trigger.first_occurrence_at_or_after(t - 1), Some(t));
        assert_eq!(trigger.first_occurrence_at_or_after(t), Some(t));
        assert_eq!(
            trigger.first_occurrence_at_or_after(t + 1),
            Some(t + HOUR_MS)
        );
        assert_eq!(trigger.next_after(t), Some(t + HOUR_MS));
        assert_eq!(
            trigger.occurrences_in(t, t + 3 * HOUR_MS),
            vec![t + HOUR_MS, t + 2 * HOUR_MS, t + 3 * HOUR_MS]
        );

        // Contract guards: intervals must be positive and ids non-empty.
        assert!(TriggerSpec::interval(0, t).is_err());
        assert!(TriggerSpec::interval(-1, t).is_err());
        assert!(ScheduleId::new("  ").is_err());
    }

    #[test]
    fn test_occurrence_record_transitions_and_metadata() {
        let t = 1_700_000_000_000_i64;
        let job = ScheduledJob::new(
            sid("sch_meta"),
            "meta",
            "workflow://meta",
            TriggerSpec::interval(HOUR_MS, t).unwrap(),
        )
        .with_kind(JobKind::InteractiveGui)
        .with_permissions_scope(vec!["gui.input".to_string()]);

        // for_job seeds a non-terminal, retryable record with no task id.
        let parked =
            OccurrenceRecord::for_job(&job, t, OccurrenceStatus::WaitingInteractiveSession, t + 5)
                .with_reason("desktop locked")
                .with_retry_at(t + 60_000);

        assert_eq!(parked.schedule_id, sid("sch_meta"));
        assert_eq!(parked.scheduled_occurrence_utc_ms, t);
        assert_eq!(parked.job_kind, JobKind::InteractiveGui);
        assert_eq!(parked.workflow_target, "workflow://meta");
        assert_eq!(parked.task_id, None);
        assert_eq!(parked.reason.as_deref(), Some("desktop locked"));
        assert_eq!(parked.retry_at_ms, Some(t + 60_000));
        assert_eq!(parked.created_at_ms, t + 5);
        assert_eq!(parked.updated_at_ms, t + 5);
        assert!(parked.status.is_retryable());
        assert!(!parked.status.is_terminal());

        // dispatched binds a deterministic task id and clears parking metadata.
        let dispatched = OccurrenceRecord::dispatched(&job, t, task_id_for(&job.id, t), t + 10);
        assert_eq!(dispatched.status, OccurrenceStatus::Dispatched);
        assert_eq!(
            dispatched.task_id.as_deref(),
            Some(task_id_for(&job.id, t).as_str())
        );
        assert_eq!(dispatched.reason, None);
        assert_eq!(dispatched.retry_at_ms, None);
        assert!(dispatched.status.is_terminal());
        assert!(!dispatched.status.is_retryable());
    }

    #[test]
    fn test_ledger_occurrence_deduplication() {
        let t = 1_700_000_000_000_i64;
        let job = ScheduledJob::new(
            sid("sch_dup"),
            "dup",
            "workflow://dup",
            TriggerSpec::once(t),
        );
        let first = OccurrenceRecord::dispatched(&job, t, task_id_for(&job.id, t), t);
        let duplicate = OccurrenceRecord::dispatched(&job, t, "task-should-be-ignored", t);

        // In-memory ledger: the dedupe key is `(schedule_id, occurrence)`.
        let memory = MemoryScheduleLedger::new();
        memory.put_job(&job).unwrap();
        assert_eq!(
            memory.record_occurrence(&first).unwrap(),
            OccurrenceInsert::Inserted
        );
        assert_eq!(
            memory.record_occurrence(&duplicate).unwrap(),
            OccurrenceInsert::Duplicate
        );
        assert_eq!(memory.occurrences(&job.id).unwrap().len(), 1);

        // Durable ledger: the dedupe decision survives a reopen (host restart).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedule-ledger.json");
        {
            let durable = DurableScheduleLedger::open(&path).unwrap();
            durable.put_job(&job).unwrap();
            assert_eq!(
                durable.record_occurrence(&first).unwrap(),
                OccurrenceInsert::Inserted
            );
            assert_eq!(
                durable.record_occurrence(&duplicate).unwrap(),
                OccurrenceInsert::Duplicate
            );
        }

        let reopened = DurableScheduleLedger::open(&path).unwrap();
        assert_eq!(
            reopened.record_occurrence(&duplicate).unwrap(),
            OccurrenceInsert::Duplicate
        );
        let stored = reopened.occurrence(&job.id, t).unwrap().unwrap();
        assert_eq!(stored.task_id, first.task_id);
        assert_eq!(reopened.occurrences(&job.id).unwrap().len(), 1);
    }

    #[test]
    fn test_engine_interval_scan_and_dispatch() {
        let t0 = 1_700_000_000_000_i64;
        let engine = ScheduleEngine::new(MemoryScheduleLedger::new());
        let job = ScheduledJob::new(
            sid("sch_engine"),
            "engine",
            "workflow://engine",
            TriggerSpec::interval(HOUR_MS, t0).unwrap(),
        )
        .with_permissions_scope(vec!["fs.read".to_string()]);

        // Registration computes the first `next_run_at`.
        let registered = engine.register_job(job, t0 - 1_000).unwrap();
        assert_eq!(registered.next_run_at_ms, Some(t0));

        // Before the trigger fires, nothing is due.
        let tick = engine
            .scan(t0 - 1, SessionAvailability::available())
            .unwrap();
        assert_eq!(tick.scanned_jobs, 1);
        assert!(tick.dispatched.is_empty());

        // At the triggered timestamp exactly one occurrence dispatches.
        let tick = engine.scan(t0, SessionAvailability::available()).unwrap();
        assert_eq!(tick.dispatched.len(), 1);
        let dispatched = &tick.dispatched[0];
        assert_eq!(dispatched.schedule_id, sid("sch_engine"));
        assert_eq!(dispatched.scheduled_occurrence_utc_ms, t0);
        assert_eq!(dispatched.task_id, task_id_for(&sid("sch_engine"), t0));
        assert_eq!(dispatched.job_kind, JobKind::Headless);

        let records = engine.ledger().occurrences(&sid("sch_engine")).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].status, OccurrenceStatus::Dispatched);
        assert_eq!(
            records[0].task_id.as_deref(),
            Some(dispatched.task_id.as_str())
        );

        // Rescanning the same timestamp is idempotent (no duplicate task).
        let tick = engine.scan(t0, SessionAvailability::available()).unwrap();
        assert!(tick.dispatched.is_empty());
        assert_eq!(
            engine
                .ledger()
                .occurrences(&sid("sch_engine"))
                .unwrap()
                .len(),
            1
        );

        // The next occurrence is planned one interval out.
        let reloaded = engine.job(&sid("sch_engine")).unwrap().unwrap();
        assert_eq!(reloaded.last_run_at_ms, Some(t0));
        assert_eq!(reloaded.next_run_at_ms, Some(t0 + HOUR_MS));

        // Disabled jobs are skipped entirely.
        engine.set_enabled(&sid("sch_engine"), false).unwrap();
        let tick = engine
            .scan(t0 + HOUR_MS, SessionAvailability::available())
            .unwrap();
        assert_eq!(tick.scanned_jobs, 0);
        assert!(tick.dispatched.is_empty());
    }
}
