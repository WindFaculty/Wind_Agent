//! WP08 — durable schedule & long-task recovery gate matrix (AC06, AC18).
//!
//! 1. `test_ac18_schedule_occurrence_deduplication_on_restart` — one occurrence
//!    becomes exactly one task, and reopening the durable ledger at the same
//!    timestamp never creates a duplicate;
//! 2. `test_ac18_missed_run_policy_handling` — after three offline cycles,
//!    `RunLatestOnce` dispatches only the newest occurrence while
//!    `SkipAllMissed` marks every cycle missed and re-plans `next_run_at`;
//! 3. `test_ac18_interactive_job_parks_on_locked_session` — an interactive GUI
//!    job parks as `WaitingInteractiveSession` on a locked desktop (no fake
//!    success) while a headless job keeps running;
//! 4. `test_ac06_fair_queue_quota_waiting_releases_worker_slot` — a task that
//!    hits a 429 releases its worker slot to the fair queue so queued tasks run;
//! 5. `test_durable_checkpoint_resume_across_simulated_crash` — a crashed
//!    multi-step workflow resumes from its last durable checkpoint and finishes
//!    the deliverable.

use wind_runtime::schedule::{
    run_checkpointed_workflow, AdmissionDecision, AdmissionLimits, AdmissionState,
    CheckpointLedger, DurableCheckpointLedger, DurableScheduleLedger, JobKind,
    MemoryScheduleLedger, MissedRunPolicy, OccurrenceInsert, OccurrenceRecord, OccurrenceStatus,
    ScheduleEngine, ScheduleError, ScheduleId, ScheduleLedger, ScheduledJob, SessionAvailability,
    StageOutcome, TriggerSpec, WorkerAdmission, WorkflowPlan,
};

const HOUR_MS: i64 = 3_600_000;

fn sid(value: &str) -> ScheduleId {
    ScheduleId::new(value).unwrap()
}

#[test]
fn test_ac18_schedule_occurrence_deduplication_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("schedule-ledger.json");

    let t1 = 1_700_000_000_000_i64;
    let t0 = t1 - 60_000;
    let job = ScheduledJob::new(
        sid("sch_nightly"),
        "Nightly build",
        "workflow://build",
        TriggerSpec::interval(HOUR_MS, t1).unwrap(),
    )
    .with_kind(JobKind::Headless);

    {
        let engine = ScheduleEngine::new(DurableScheduleLedger::open(&path).unwrap());
        engine.register_job(job.clone(), t0).unwrap();

        let tick = engine.scan(t1, SessionAvailability::available()).unwrap();
        assert_eq!(tick.dispatched.len(), 1, "one occurrence -> one task");
        assert_eq!(tick.dispatched[0].scheduled_occurrence_utc_ms, t1);
        assert!(tick.dispatched[0].task_id.starts_with("task-sch_nightly-"));

        // Re-recording the same `(schedule_id, occurrence)` is a DB-level dedupe.
        let duplicate = OccurrenceRecord::dispatched(&job, t1, "task-should-be-ignored", t1);
        assert_eq!(
            engine.ledger().record_occurrence(&duplicate).unwrap(),
            OccurrenceInsert::Duplicate
        );
    }

    // Simulated host restart: reopen the same durable ledger and rescan T1.
    let engine = ScheduleEngine::new(DurableScheduleLedger::open(&path).unwrap());
    let tick = engine.scan(t1, SessionAvailability::available()).unwrap();
    assert!(
        tick.dispatched.is_empty(),
        "restart at the same timestamp must not create a second task"
    );

    let occurrences = engine.ledger().occurrences(&sid("sch_nightly")).unwrap();
    assert_eq!(occurrences.len(), 1, "exactly one occurrence is durable");
    assert_eq!(occurrences[0].status, OccurrenceStatus::Dispatched);
    assert!(occurrences[0].task_id.is_some());

    let reloaded = engine.job(&sid("sch_nightly")).unwrap().unwrap();
    assert_eq!(reloaded.last_run_at_ms, Some(t1));
    assert_eq!(reloaded.next_run_at_ms, Some(t1 + HOUR_MS));
}

#[test]
fn test_ac18_missed_run_policy_handling() {
    let t0 = 1_700_000_000_000_i64;
    let now = t0 + 2 * HOUR_MS;

    // RunLatestOnce: only the newest of three missed cycles is dispatched.
    let run_latest = ScheduledJob::new(
        sid("sch_latest"),
        "latest only",
        "workflow://latest",
        TriggerSpec::interval(HOUR_MS, t0).unwrap(),
    )
    .with_missed_run_policy(MissedRunPolicy::RunLatestOnce);
    let engine = ScheduleEngine::new(MemoryScheduleLedger::new());
    engine.register_job(run_latest, t0 - HOUR_MS).unwrap();
    let tick = engine.scan(now, SessionAvailability::available()).unwrap();

    assert_eq!(tick.dispatched.len(), 1, "only the newest occurrence runs");
    assert_eq!(tick.dispatched[0].scheduled_occurrence_utc_ms, now);
    assert_eq!(tick.missed.len(), 2, "the two older cycles are missed");
    assert_eq!(tick.missed[0].scheduled_occurrence_utc_ms, t0);
    assert_eq!(tick.missed[1].scheduled_occurrence_utc_ms, t0 + HOUR_MS);
    let latest_job = engine.job(&sid("sch_latest")).unwrap().unwrap();
    assert_eq!(latest_job.last_run_at_ms, Some(now));
    assert_eq!(latest_job.next_run_at_ms, Some(now + HOUR_MS));

    // SkipAllMissed: every cycle is marked missed and next_run_at is planned.
    let skip = ScheduledJob::new(
        sid("sch_skip"),
        "skip all",
        "workflow://skip",
        TriggerSpec::interval(HOUR_MS, t0).unwrap(),
    )
    .with_missed_run_policy(MissedRunPolicy::SkipAllMissed);
    let engine = ScheduleEngine::new(MemoryScheduleLedger::new());
    engine.register_job(skip, t0 - HOUR_MS).unwrap();
    let tick = engine.scan(now, SessionAvailability::available()).unwrap();

    assert!(
        tick.dispatched.is_empty(),
        "SkipAllMissed dispatches nothing"
    );
    assert_eq!(tick.missed.len(), 3, "all three cycles are marked missed");
    let skip_job = engine.job(&sid("sch_skip")).unwrap().unwrap();
    assert!(skip_job.last_run_at_ms.is_none());
    assert_eq!(skip_job.next_run_at_ms, Some(now + HOUR_MS));
    let statuses: Vec<_> = engine
        .ledger()
        .occurrences(&sid("sch_skip"))
        .unwrap()
        .into_iter()
        .map(|record| record.status)
        .collect();
    assert_eq!(statuses, vec![OccurrenceStatus::Missed; 3]);
}

#[test]
fn test_ac18_interactive_job_parks_on_locked_session() {
    let t = 1_700_000_000_000_i64;
    let gui = ScheduledJob::new(
        sid("sch_gui"),
        "gui lesson",
        "workflow://gui",
        TriggerSpec::once(t),
    )
    .with_kind(JobKind::InteractiveGui);
    let headless = ScheduledJob::new(
        sid("sch_headless"),
        "headless render",
        "workflow://headless",
        TriggerSpec::once(t),
    )
    .with_kind(JobKind::Headless);

    let engine = ScheduleEngine::new(MemoryScheduleLedger::new());
    engine.register_job(gui, t - 1_000).unwrap();
    engine.register_job(headless, t - 1_000).unwrap();

    let tick = engine.scan(t, SessionAvailability::locked()).unwrap();
    assert_eq!(tick.dispatched.len(), 1, "the headless job still runs");
    assert_eq!(tick.dispatched[0].schedule_id, sid("sch_headless"));
    assert_eq!(tick.dispatched[0].job_kind, JobKind::Headless);

    assert_eq!(tick.parked.len(), 1);
    assert_eq!(tick.parked[0].schedule_id, sid("sch_gui"));
    assert_eq!(
        tick.parked[0].status,
        OccurrenceStatus::WaitingInteractiveSession
    );

    let gui_occurrences = engine.ledger().occurrences(&sid("sch_gui")).unwrap();
    assert_eq!(gui_occurrences.len(), 1);
    assert_eq!(
        gui_occurrences[0].status,
        OccurrenceStatus::WaitingInteractiveSession
    );
    assert!(
        gui_occurrences[0].task_id.is_none(),
        "a parked GUI job must never report a fake success"
    );

    // When the desktop unlocks, the parked occurrence is retried and runs.
    let tick = engine.scan(t, SessionAvailability::available()).unwrap();
    assert_eq!(tick.dispatched.len(), 1);
    assert_eq!(tick.dispatched[0].schedule_id, sid("sch_gui"));
    let gui_occurrences = engine.ledger().occurrences(&sid("sch_gui")).unwrap();
    assert_eq!(gui_occurrences[0].status, OccurrenceStatus::Dispatched);
    assert!(gui_occurrences[0].task_id.is_some());
}

#[test]
fn test_ac06_fair_queue_quota_waiting_releases_worker_slot() {
    let mut pool = WorkerAdmission::new(AdmissionLimits::new(2, 3));

    assert!(matches!(
        pool.submit("task-1"),
        AdmissionDecision::Granted(_)
    ));
    assert!(matches!(
        pool.submit("task-2"),
        AdmissionDecision::Granted(_)
    ));
    assert!(matches!(
        pool.submit("task-3"),
        AdmissionDecision::Queued { position: 0, .. }
    ));
    assert!(matches!(
        pool.submit("task-4"),
        AdmissionDecision::Queued { position: 1, .. }
    ));
    assert_eq!(pool.active_count(), 2);
    assert_eq!(pool.queued_len(), 2);
    assert_eq!(pool.state("task-1"), Some(AdmissionState::Active));

    // task-1 hits a 429: it releases its worker slot into the fair queue.
    let retry_at = 1_700_000_000_000_i64 + 60_000;
    let promoted = pool.quota_wait("task-1", retry_at);
    assert_eq!(pool.state("task-1"), Some(AdmissionState::WaitingQuota));
    assert_eq!(pool.slot_of("task-1"), None, "quota wait frees the slot");
    assert_eq!(pool.quota_retry_at("task-1"), Some(retry_at));
    assert_eq!(promoted.len(), 1, "the head of the queue is admitted");
    assert_eq!(pool.state("task-3"), Some(AdmissionState::Active));

    // Completing task-2 admits the next queued task, so the queue keeps moving.
    let promoted = pool.complete("task-2");
    assert_eq!(promoted.len(), 1);
    assert_eq!(pool.state("task-4"), Some(AdmissionState::Active));
    assert_eq!(pool.state("task-2"), Some(AdmissionState::Completed));
    assert_eq!(pool.queued_len(), 0);

    assert!(pool.complete("task-3").is_empty());
    assert!(pool.complete("task-4").is_empty());
    assert_eq!(pool.active_count(), 0);
    assert!(pool.assert_within_limits().is_ok());
}

#[test]
fn test_durable_checkpoint_resume_across_simulated_crash() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("checkpoints.json");
    let plan = WorkflowPlan::new("run-film-01", vec!["collect-assets", "transform", "render"]);

    // First attempt: the process crashes during "render" (after checkpoint 2).
    {
        let ledger = DurableCheckpointLedger::open(&path).unwrap();
        let result = run_checkpointed_workflow(&plan, &ledger, 1_000, |stage, _sequence| {
            if stage == "render" {
                return Err(ScheduleError::Checkpoint("simulated crash".to_string()));
            }
            Ok(StageOutcome::new(
                format!("digest-{stage}"),
                vec![format!("{stage}.artifact")],
            ))
        });
        assert!(result.is_err(), "the simulated crash aborts the run");
        assert_eq!(
            ledger.checkpoints("run-film-01").unwrap().len(),
            2,
            "checkpoints 1 and 2 are durable"
        );
    }

    // Recovery: reopen the durable ledger and resume from checkpoint 2.
    let ledger = DurableCheckpointLedger::open(&path).unwrap();
    let report = run_checkpointed_workflow(&plan, &ledger, 2_000, |stage, _sequence| {
        Ok(
            StageOutcome::new(format!("digest-{stage}"), vec![format!("{stage}.artifact")])
                .with_deliverable(format!("final-{stage}")),
        )
    })
    .unwrap();

    assert_eq!(
        report.resumed_from_sequence, 2,
        "resume from the last durable step"
    );
    assert_eq!(report.completed_sequence, 3);
    assert_eq!(
        report.checkpoints_created, 1,
        "only the unfinished step reruns"
    );
    assert_eq!(report.deliverable.as_deref(), Some("final-render"));

    let checkpoints = ledger.checkpoints("run-film-01").unwrap();
    assert_eq!(checkpoints.len(), 3);
    assert_eq!(checkpoints[2].stage, "render");
    assert!(checkpoints[2].deliverable.is_some());
    assert_eq!(ledger.latest("run-film-01").unwrap().unwrap().sequence, 3);
}
