//! M0c + M2 delegation persistence: the insert-order contract, the CAS fences,
//! the lost-wakeup guard, restart recovery and budget persistence.
//!
//! Style follows `agent_cas.rs`: a real `Storage` on a temp dir, no mocks, every
//! assertion read back out of the database. Run with `-- --test-threads=1`.

use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::persistence::{
    AttemptHistoryRow, DelegatedTaskRow, DelegationRecovery, DelegationWriter, DispatchRequest,
    Fence, FenceLoss, PrincipalRepository, SessionRepository, SqliteBudgetLedger,
    SqliteTaskGraphStore, TaskAttemptHistoryRepository, TaskAttemptRepository, TaskAttemptRow,
    TaskEventInboxRepository, TaskRepository, WorkerResultRepository, WorkerResultRequest,
    WorkspaceRepository,
};
use wind_agent::budget::BudgetAmount;
use wind_agent::tasks::{AttemptState, LeaseState};
use wind_agent::{
    Assignment, AssignmentId, BudgetLedger, OutputContract, TaskEdge, TaskGraphStore, TaskSpec,
    TaskState, WorkerResult, WorkerRole, WorkerStatus,
};
use wind_kernel::{PrincipalId, SessionId, TaskAttemptId, TaskId, Timestamp, WorkspaceId};
use wind_platform::database::{
    migration, OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths,
};
use wind_session::domain::rows::SessionRow;
use wind_session::{SessionMode, SessionState};
use wind_workspace::{PrincipalRow, WorkspaceRow};

const NOW: i64 = 1_800_000_000;
const DISPATCH_AT_MS: u64 = 1_800_000_000_000;

fn now() -> Timestamp {
    Timestamp::from_unix_seconds(NOW).unwrap()
}

fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

fn storage() -> (TempDir, Arc<Storage>) {
    let root = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(root.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("m0c-delegation"),
        )
        .unwrap(),
    );
    (root, storage)
}

fn seed_session(storage: &Storage) -> SessionId {
    let principal = PrincipalId::new("prn_deleg").unwrap();
    let workspace = WorkspaceId::new("wsp_deleg").unwrap();
    let session = SessionId::new("ses_deleg").unwrap();
    let in_tx = session.clone();
    let at = now();
    storage
        .commit(move |tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: principal.clone(),
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: at,
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: workspace.clone(),
                    principal_id: principal.clone(),
                    canonical_root: "C:/fixture".to_string(),
                    created_at: at,
                    archived_at: None,
                },
            )?;
            SessionRepository.insert(
                tx,
                &SessionRow {
                    session_id: in_tx.clone(),
                    principal_id: principal.clone(),
                    workspace_id: workspace.clone(),
                    state: SessionState::Active,
                    revision: 0,
                    mode: SessionMode::New,
                    forked_from_session_id: None,
                    archived_at: None,
                    created_at: at,
                    updated_at: at,
                },
            )
        })
        .unwrap();
    session
}

fn spec(id: &str, parent: Option<&str>) -> TaskSpec {
    let spec = TaskSpec::new(
        task(id),
        SessionId::new("ses_deleg").unwrap(),
        format!("goal {id}"),
    );
    match parent {
        Some(parent) => spec.with_parent(task(parent)),
        None => spec,
    }
}

/// Steps 2 and 3: `tasks` then `task_specs`, in one transaction.
fn create_task(storage: &Storage, spec: &TaskSpec, state: TaskState) {
    create_task_with_budget(storage, spec, state, BudgetAmount::ZERO)
}

fn create_task_with_budget(
    storage: &Storage,
    spec: &TaskSpec,
    state: TaskState,
    budget: BudgetAmount,
) {
    let mut spec = spec.clone();
    spec.budget = budget;
    let row = DelegatedTaskRow {
        spec,
        turn_id: None,
        state,
        dispatch_at_ms: Some(DISPATCH_AT_MS),
        now: now(),
    };
    storage
        .commit(move |tx| DelegationWriter.create_task(tx, &row))
        .unwrap();
}

fn assignment(task_id: &str, attempt: &str, generation: u64) -> Assignment {
    Assignment {
        assignment_id: AssignmentId::new(format!("asn_{task_id}_{generation}")),
        task_id: task(task_id),
        attempt_id: TaskAttemptId::new(attempt).unwrap(),
        role: WorkerRole::Implementer,
        scope: vec!["src/".to_string()],
        artifacts: vec![OutputContract {
            name: "patch".to_string(),
            kind: "patch".to_string(),
            required: true,
        }],
        grants: vec!["fs.write".to_string()],
        deadline_ms: None,
        reservation: BudgetAmount::new(2, 4, 200),
        pins: Vec::new(),
        generation,
    }
}

fn insert_attempt(storage: &Storage, assignment: &Assignment, state: AttemptState, number: u64) {
    let row = TaskAttemptRow {
        attempt_id: assignment.attempt_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_number: number,
        state: state.as_str().to_string(),
        created_at: now(),
        updated_at: now(),
    };
    storage
        .commit(move |tx| TaskAttemptRepository.insert(tx, &row))
        .unwrap();
}

fn dispatch_request(
    assignment: Assignment,
    from: TaskState,
    attempt_number: u64,
) -> DispatchRequest {
    DispatchRequest {
        assignment,
        attempt_number,
        lease_expires_at: Timestamp::from_unix_seconds(NOW + 60).unwrap(),
        from,
        now: now(),
    }
}

fn dispatch(storage: &Storage, assignment: Assignment) -> Fence {
    dispatch_from(storage, assignment, TaskState::Queued, 1)
}

fn dispatch_from(
    storage: &Storage,
    assignment: Assignment,
    from: TaskState,
    attempt_number: u64,
) -> Fence {
    storage
        .commit(move |tx| {
            DelegationWriter.dispatch(tx, &dispatch_request(assignment, from, attempt_number))
        })
        .unwrap()
}

fn record(storage: &Storage, assignment: &Assignment, status: WorkerStatus) -> Fence {
    let result = WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status,
        artifacts: Vec::new(),
        evidence: Vec::new(),
    };
    storage
        .commit(move |tx| {
            DelegationWriter.record_result(
                tx,
                &WorkerResultRequest {
                    result,
                    advance_to: Some(TaskState::Completed),
                    from: TaskState::Claimed,
                    now: now(),
                },
            )
        })
        .unwrap()
}

fn task_state(storage: &Storage, task_id: &str) -> (TaskState, u64) {
    let task_id = task(task_id);
    storage
        .read(move |conn| {
            let (state, revision) = conn
                .raw()
                .query_row(
                    "SELECT state, revision FROM tasks WHERE task_id = ?1",
                    rusqlite::params![task_id.as_str()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                )
                .map_err(StorageError::from)?;
            Ok((TaskState::parse(&state).unwrap(), revision.max(0) as u64))
        })
        .unwrap()
}

fn attempt_state(storage: &Storage, attempt_id: &str) -> String {
    let attempt_id = attempt_id.to_string();
    storage
        .read(move |conn| {
            conn.raw()
                .query_row(
                    "SELECT state FROM task_attempts WHERE attempt_id = ?1",
                    rusqlite::params![attempt_id],
                    |row| row.get::<_, String>(0),
                )
                .map_err(StorageError::from)
        })
        .unwrap()
}

fn assignment_row(storage: &Storage, assignment_id: &str) -> (Option<String>, Option<i64>, String) {
    let assignment_id = assignment_id.to_string();
    storage
        .read(move |conn| {
            conn.raw()
                .query_row(
                    "SELECT lease_expires_at, lease_expires_at_ms, state
                     FROM task_assignments WHERE assignment_id = ?1",
                    rusqlite::params![assignment_id],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .map_err(StorageError::from)
        })
        .unwrap()
}

fn epoch(storage: &Storage) -> u64 {
    storage
        .read(|conn| DelegationWriter.scheduler_epoch(conn))
        .unwrap()
}

// ---------------------------------------------------------------------------
// 1. The insert-order contract.
// ---------------------------------------------------------------------------

/// Every step in the order migration 0011:28-37 prescribes, and each skipped
/// step is refused. The `task_specs -> tasks` FK (0006:6) and the
/// `task_assignments -> task_attempts` FK (0006:44) are what make this
/// enforceable; these assertions are that they are actually ON.
#[test]
fn the_insert_order_holds_and_every_skipped_step_fails_loudly() {
    let (_root, storage) = storage();
    seed_session(&storage);

    // Skipping step 2: a spec with no `tasks` row.
    let error = storage
        .commit({
            let id = task("tsk_orphan").as_str().to_string();
            move |tx| {
                tx.raw()
                    .execute(
                        "INSERT INTO task_specs(task_id, goal, created_at, updated_at)
                         VALUES (?1, 'g', ?2, ?2)",
                        rusqlite::params![id, now().to_rfc3339_utc()],
                    )
                    .map_err(StorageError::from)
            }
        })
        .expect_err("task_specs without a tasks row must be refused");
    assert!(
        matches!(error, StorageError::Constraint(_)),
        "a missing tasks row must surface as a constraint violation, got {error:?}"
    );

    // Skipping step 4's endpoints: an edge whose producer has no tasks row.
    create_task(&storage, &spec("tsk_edge", None), TaskState::Queued);
    let error = storage
        .commit(|tx| {
            tx.raw()
                .execute(
                    "INSERT INTO task_edges(from_task_id, to_task_id, created_at)
                     VALUES ('tsk_ghost', 'tsk_edge', ?1)",
                    rusqlite::params![now().to_rfc3339_utc()],
                )
                .map_err(StorageError::from)
        })
        .expect_err("task_edges without both tasks rows must be refused");
    assert!(matches!(error, StorageError::Constraint(_)), "{error:?}");

    // Skipping step 5: an assignment whose attempt row does not exist.
    let pending = assignment("tsk_edge", "tatt_missing", 1);
    let error = storage
        .commit({
            let id = pending.assignment_id.as_str().to_string();
            let task_id = pending.task_id.as_str().to_string();
            let attempt_id = pending.attempt_id.as_str().to_string();
            move |tx| {
                tx.raw()
                    .execute(
                        "INSERT INTO task_assignments(assignment_id, task_id, attempt_id, role,
                                                      generation, state, created_at, updated_at)
                         VALUES (?1, ?2, ?3, 'IMPLEMENTER', 1, 'ACTIVE', ?4, ?4)",
                        rusqlite::params![id, task_id, attempt_id, now().to_rfc3339_utc()],
                    )
                    .map_err(StorageError::from)
            }
        })
        .expect_err("task_assignments without a task_attempts row must be refused");
    assert!(
        matches!(error, StorageError::Constraint(_)),
        "a missing attempt row must surface as a constraint violation, got {error:?}"
    );

    // Skipping step 6: a result whose assignment does not exist.
    let orphan_result = assignment("tsk_edge", "tatt_missing2", 2);
    let error = storage
        .commit({
            let id = orphan_result.assignment_id.as_str().to_string();
            let task_id = orphan_result.task_id.as_str().to_string();
            move |tx| {
                tx.raw()
                    .execute(
                        "INSERT INTO worker_results(assignment_id, task_id, generation, status,
                                                    created_at)
                         VALUES (?1, ?2, 2, 'SUCCEEDED', ?3)",
                        rusqlite::params![id, task_id, now().to_rfc3339_utc()],
                    )
                    .map_err(StorageError::from)
            }
        })
        .expect_err("worker_results without a task_assignments row must be refused");
    assert!(
        matches!(error, StorageError::Constraint(_)),
        "a missing assignment row must surface as a constraint violation, got {error:?}"
    );

    // The whole chain, in order, lands.
    let first = assignment("tsk_edge", "tatt_edge1", 1);
    assert!(
        dispatch(&storage, first.clone()).is_applied(),
        "the ordered chain must apply"
    );
    assert_eq!(task_state(&storage, "tsk_edge").0, TaskState::Claimed);
    let fence = record(&storage, &first, WorkerStatus::Succeeded);
    assert!(fence.is_applied(), "{fence:?}");
    assert_eq!(task_state(&storage, "tsk_edge").0, TaskState::Completed);
}

// ---------------------------------------------------------------------------
// 2. Every transition is a compare-and-set.
// ---------------------------------------------------------------------------

#[test]
fn a_stale_generation_is_refused_and_the_state_row_does_not_move() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_race", None), TaskState::Queued);

    let first = assignment("tsk_race", "tatt_r1", 1);
    assert!(dispatch(&storage, first.clone()).is_applied());
    let before = task_state(&storage, "tsk_race");
    assert_eq!(before.0, TaskState::Claimed);

    // The scheduler retries the task and a replacement generation wins.
    let moved = storage
        .commit(|tx| {
            TaskRepository.transition_state(
                tx,
                &task("tsk_race"),
                TaskState::Claimed,
                TaskState::Ready,
                now(),
            )
        })
        .unwrap();
    assert!(moved, "the scheduler may take a claimed task back");
    let second = assignment("tsk_race", "tatt_r2", 2);
    assert!(dispatch_from(&storage, second, TaskState::Ready, 2).is_applied());
    let current = task_state(&storage, "tsk_race");
    assert_eq!(current.0, TaskState::Claimed);

    // The loser presents a generation the task has already superseded.
    let fence = record(&storage, &first, WorkerStatus::Succeeded);
    assert_eq!(
        fence,
        Fence::Refused(FenceLoss::StaleGeneration {
            presented: 1,
            current: 2
        }),
        "a superseded attempt must be refused with both numbers"
    );
    assert_eq!(
        task_state(&storage, "tsk_race"),
        current,
        "a refused result must leave the state row exactly as it was"
    );

    // The plain (unfenced) writer is fenced on the expected `from` state, and
    // losing that race is `Ok(false)`, never an error.
    let refused = storage
        .commit(|tx| {
            TaskRepository.transition_state(
                tx,
                &task("tsk_race"),
                TaskState::Pending,
                TaskState::Queued,
                now(),
            )
        })
        .unwrap();
    assert!(!refused, "a stale expected state must lose the CAS");
    assert_eq!(task_state(&storage, "tsk_race"), current);

    // A refused result is recorded, fenced, rather than thrown away: a zombie is
    // evidence and throwing it away is how a fencing bug stays invisible.
    let stored = storage
        .read({
            let id = first.assignment_id.clone();
            move |conn| WorkerResultRepository.get(conn, &id, 1)
        })
        .unwrap()
        .expect("a refused result is still stored");
    assert!(stored.fenced, "the zombie must be marked fenced");
    assert_eq!(stored.status, WorkerStatus::Succeeded.as_str());
}

// ---------------------------------------------------------------------------
// 3. A terminal task is un-resumable in SQL, not only in the transition table.
// ---------------------------------------------------------------------------

#[test]
fn a_terminal_task_cannot_transition_in_either_writer() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_done", None), TaskState::Queued);

    let first = assignment("tsk_done", "tatt_d1", 1);
    assert!(dispatch(&storage, first.clone()).is_applied());
    let fence = record(&storage, &first, WorkerStatus::Succeeded);
    assert!(fence.is_applied(), "{fence:?}");
    let terminal = task_state(&storage, "tsk_done");
    assert_eq!(terminal.0, TaskState::Completed);

    // The plain writer, asking for transitions out of COMPLETED, is refused by
    // the SQL and leaves no trace. None of these is legal in the Rust table
    // either, so this is the SQL layer refusing a writer that skipped it.
    for target in [
        TaskState::Running,
        TaskState::Ready,
        TaskState::Queued,
        TaskState::RetryPending,
        TaskState::WaitingChildren,
    ] {
        let applied = storage
            .commit(move |tx| {
                TaskRepository.transition_state(
                    tx,
                    &task("tsk_done"),
                    TaskState::Completed,
                    target,
                    now(),
                )
            })
            .unwrap();
        assert!(
            !applied,
            "COMPLETED -> {target} must be impossible for the SQL writer"
        );
    }
    // Even naming COMPLETED as the expected state cannot restart it.
    let self_cycle = storage
        .commit(|tx| {
            TaskRepository.transition_state(
                tx,
                &task("tsk_done"),
                TaskState::Completed,
                TaskState::Completed,
                now(),
            )
        })
        .unwrap();
    assert!(!self_cycle, "a terminal row must be frozen, not re-written");
    assert_eq!(task_state(&storage, "tsk_done"), terminal);

    // Stamping the due clock is refused too, so a finished task can never be
    // handed to the sweep again.
    let stamped = storage
        .commit(|tx| {
            TaskRepository.set_dispatch_at(tx, &task("tsk_done"), Some(DISPATCH_AT_MS), now())
        })
        .unwrap();
    assert!(!stamped, "a terminal task must not be re-scheduled");

    // The fenced writer agrees.
    let next = assignment("tsk_done", "tatt_d9", 9);
    insert_attempt(&storage, &next, AttemptState::Created, 9);
    let fence = storage
        .commit(move |tx| {
            DelegationWriter.dispatch(
                tx,
                &DispatchRequest {
                    assignment: next,
                    attempt_number: 9,
                    lease_expires_at: Timestamp::from_unix_seconds(NOW + 60).unwrap(),
                    from: TaskState::Queued,
                    now: now(),
                },
            )
        })
        .unwrap();
    assert_eq!(fence, Fence::Refused(FenceLoss::Terminal));
    assert_eq!(task_state(&storage, "tsk_done"), terminal);
}

// ---------------------------------------------------------------------------
// 4. The lost-wakeup guard.
// ---------------------------------------------------------------------------

/// A worker can finish before the scheduler advances the parent out of
/// WAITING_CHILDREN. Without the inbox the report is dropped, the parent is
/// never woken, and every table still looks perfectly healthy.
#[test]
fn an_early_result_survives_in_the_inbox_and_consuming_it_applies_the_advance() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(
        &storage,
        &spec("tsk_parent2", None),
        TaskState::WaitingChildren,
    );

    // The child reports while the parent is still WAITING_CHILDREN.
    let appended = append_event(
        &storage,
        "tsk_parent2",
        1,
        epoch(&storage),
        &early_result("tsk_parent2", 1),
    );
    assert!(appended, "the first write of (task, generation, kind) wins");
    assert!(
        !append_event(
            &storage,
            "tsk_parent2",
            1,
            epoch(&storage),
            &early_result("tsk_parent2", 1)
        ),
        "a re-delivery of the same event must be ignored, not duplicated"
    );

    // It is still there, unconsumed, and the parent has NOT moved.
    let events = backlog(&storage, "tsk_parent2");
    assert_eq!(events.len(), 1, "the report must not have been dropped");
    assert_eq!(events[0].kind, "worker_result");
    assert_eq!(events[0].generation, 1);
    assert_eq!(
        events[0].epoch,
        Some(epoch(&storage)),
        "the row carries the incarnation that wrote it (0012)"
    );
    assert_eq!(
        task_state(&storage, "tsk_parent2").0,
        TaskState::WaitingChildren,
        "storing an event must not advance the parent by itself"
    );

    // Consuming it applies the advance, in the same transaction.
    let seq = events[0].seq;
    let fence = consume(
        &storage,
        seq,
        TaskState::WaitingChildren,
        TaskState::Verifying,
    );
    assert!(fence.is_applied(), "{fence:?}");
    assert_eq!(task_state(&storage, "tsk_parent2").0, TaskState::Verifying);

    // The backlog is empty and the consume is not repeatable.
    assert!(backlog(&storage, "tsk_parent2").is_empty());
    let again = consume(
        &storage,
        seq,
        TaskState::WaitingChildren,
        TaskState::Verifying,
    );
    assert!(
        !again.is_applied(),
        "replaying a consumed batch must not advance a second time"
    );
    let after_replay = task_state(&storage, "tsk_parent2");
    assert_eq!(after_replay.0, TaskState::Verifying);

    // A refused advance must NOT consume: the event stays for the retry, so a
    // crash between the two cannot lose it.
    assert!(append_event(
        &storage,
        "tsk_parent2",
        2,
        epoch(&storage),
        &early_result("tsk_parent2", 2)
    ));
    let pending = backlog(&storage, "tsk_parent2");
    assert_eq!(pending.len(), 1);
    let refused = consume(
        &storage,
        pending[0].seq,
        // The parent is VERIFYING, not WAITING_CHILDREN: the CAS loses.
        TaskState::WaitingChildren,
        TaskState::Completed,
    );
    assert!(!refused.is_applied());
    assert_eq!(
        task_state(&storage, "tsk_parent2"),
        after_replay,
        "a refused advance must not move the task"
    );
    assert_eq!(
        backlog(&storage, "tsk_parent2").len(),
        1,
        "an event whose advance lost must stay unconsumed for the retry"
    );

    // And the retry, from the state the task is actually in, applies and
    // consumes together.
    let retry = backlog(&storage, "tsk_parent2");
    let fence = consume(
        &storage,
        retry[0].seq,
        TaskState::Verifying,
        TaskState::Completed,
    );
    assert!(fence.is_applied(), "{fence:?}");
    assert_eq!(task_state(&storage, "tsk_parent2").0, TaskState::Completed);
    assert!(backlog(&storage, "tsk_parent2").is_empty());
}

/// A well-formed result for `task_id`, so the payload the driver decodes is a
/// real `WorkerResult` and not a summary that only this file could read.
fn early_result(task_id: &str, generation: u64) -> WorkerResult {
    WorkerResult {
        assignment_id: wind_agent::AssignmentId::new(format!("asn_{task_id}_{generation}")),
        task_id: task(task_id),
        attempt_id: TaskAttemptId::new(format!("tatt_{task_id}_{generation}")).unwrap(),
        generation,
        status: WorkerStatus::Succeeded,
        artifacts: Vec::new(),
        evidence: Vec::new(),
    }
}

/// Append one early result. `epoch` is the incarnation the writer ran under
/// (migration 0012); the payload is the `WorkerResult` itself, because the
/// driver's `InboxEvent::WorkerResult` hands it straight to
/// `LeaseTable::complete_from` — a summary is not a result.
fn append_event(
    storage: &Storage,
    task_id: &str,
    generation: u64,
    epoch: u64,
    result: &WorkerResult,
) -> bool {
    let id = task(task_id);
    let payload = serde_json::to_string(result).unwrap();
    storage
        .commit(move |tx| {
            TaskEventInboxRepository.append(
                tx,
                &id,
                generation,
                epoch,
                "worker_result",
                &payload,
                DISPATCH_AT_MS,
            )
        })
        .unwrap()
}

/// The unconsumed rows of one task, as a caller that knows its task id sees
/// them.
///
/// Production has no per-task read — the driver drains the WHOLE backlog
/// (`TaskEventInboxRepository::backlog`) and there is no way for it to name one
/// task — so this filters the production query rather than keeping a second
/// public accessor alive for tests. Same rows, same order.
fn backlog(storage: &Storage, task_id: &str) -> Vec<wind_adapters::persistence::InboxEventRow> {
    let wanted = task(task_id);
    storage
        .read(move |conn| TaskEventInboxRepository.backlog(conn, 100))
        .unwrap()
        .into_iter()
        .filter(|row| row.task_id == wanted)
        .collect()
}

fn consume(storage: &Storage, seq: i64, from: TaskState, to: TaskState) -> Fence {
    storage
        .commit(move |tx| {
            TaskEventInboxRepository.consume_with_advance(
                tx,
                seq,
                from,
                to,
                DISPATCH_AT_MS + 1,
                now(),
            )
        })
        .unwrap()
}

// ---------------------------------------------------------------------------
// 5. Attempt history is append-only, and a replay is a no-op.
// ---------------------------------------------------------------------------

#[test]
fn a_replayed_attempt_record_is_a_no_op_and_not_a_duplicate() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_hist", None), TaskState::Queued);
    let first = assignment("tsk_hist", "tatt_h1", 1);
    assert!(dispatch(&storage, first.clone()).is_applied());

    let record = AttemptHistoryRow {
        task_id: task("tsk_hist"),
        generation: 1,
        attempt_id: first.attempt_id.clone(),
        from_state: AttemptState::Running.as_str().to_string(),
        to_state: AttemptState::Completed.as_str().to_string(),
        reason: None,
        recorded_at_ms: DISPATCH_AT_MS,
    };
    let written = storage
        .commit(move |tx| TaskAttemptHistoryRepository.append(tx, &record))
        .unwrap();
    assert!(written, "the first write for a generation lands");

    // A second, different write for the SAME (task, generation) is dropped.
    let replay = AttemptHistoryRow {
        task_id: task("tsk_hist"),
        generation: 1,
        attempt_id: first.attempt_id.clone(),
        from_state: AttemptState::Running.as_str().to_string(),
        to_state: AttemptState::Failed.as_str().to_string(),
        reason: None,
        recorded_at_ms: DISPATCH_AT_MS + 1,
    };
    let replayed = storage
        .commit(move |tx| TaskAttemptHistoryRepository.append(tx, &replay))
        .unwrap();
    assert!(!replayed, "a replayed generation must be a no-op");

    // A different generation is a different row: `UNIQUE(task_id, generation)` is
    // not `UNIQUE(task_id)`, so a retry is not turned into data loss.
    let second = AttemptHistoryRow {
        task_id: task("tsk_hist"),
        generation: 2,
        attempt_id: first.attempt_id.clone(),
        from_state: AttemptState::Running.as_str().to_string(),
        to_state: AttemptState::Completed.as_str().to_string(),
        reason: None,
        recorded_at_ms: DISPATCH_AT_MS + 2,
    };
    let written = storage
        .commit(move |tx| TaskAttemptHistoryRepository.append(tx, &second))
        .unwrap();
    assert!(written, "a second generation is a second record");

    let history = history_for(&storage, "tsk_hist");
    assert_eq!(history.len(), 2, "exactly one row per generation");
    assert_eq!(history[0].to_state, AttemptState::Completed.as_str());
    assert_eq!(history[1].generation, 2);
}

fn history_for(
    storage: &Storage,
    task_id: &str,
) -> Vec<wind_adapters::persistence::AttemptHistoryRow> {
    let id = task(task_id);
    storage
        .read(move |conn| TaskAttemptHistoryRepository.history_for(conn, &id))
        .unwrap()
}

// ---------------------------------------------------------------------------
// 6. Startup recovery.
// ---------------------------------------------------------------------------

/// KIP-932: the `Acquired` state is not persisted, so a restart returns every
/// leased task to READY and re-dispatches under a NEW generation. Safe because
/// of the CAS, and it is why a pre-restart zombie cannot land.
#[test]
fn recovery_closes_interrupted_attempts_requeues_the_task_and_fences_the_zombie() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_boot", None), TaskState::Queued);

    // Incarnation 1 dispatches, and then the process stops.
    let first = assignment("tsk_boot", "tatt_boot1", 1);
    assert!(dispatch(&storage, first.clone()).is_applied());
    assert_eq!(
        epoch(&storage),
        2,
        "one assignment exists, so the incarnation token has moved past 1"
    );

    let report = storage
        .commit(move |tx| DelegationRecovery.recover(tx, DISPATCH_AT_MS, now()))
        .unwrap();

    // Every in-flight attempt is closed as FAILED, with the interruption reason.
    assert_eq!(report.interrupted.len(), 1);
    assert_eq!(report.interrupted[0].attempt_id, first.attempt_id);
    assert_eq!(
        report.interrupted[0].from_state,
        AttemptState::Dispatched.as_str()
    );
    assert_eq!(attempt_state(&storage, "tatt_boot1"), "FAILED");

    let history = history_for(&storage, "tsk_boot");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].from_state, "INTERRUPTED");
    assert_eq!(history[0].to_state, "FAILED");
    assert_eq!(history[0].generation, 1);

    // The task is back on the due queue under a NEW generation.
    assert_eq!(task_state(&storage, "tsk_boot").0, TaskState::Ready);
    assert_eq!(report.requeued.len(), 1);
    assert_eq!(report.requeued[0].task_id, task("tsk_boot"));
    assert_eq!(
        report.requeued[0].next_generation, 2,
        "the next dispatch must be above the generation the zombie holds"
    );
    assert_eq!(report.scheduler_epoch, epoch(&storage));

    // Nothing is persisted as RUNNING and no lease is left for the reaper: both
    // clocks are NULL, so the row leaves the index at 0011:154 entirely.
    let (lease_at, lease_ms, lease_state) = assignment_row(&storage, "asn_tsk_boot_1");
    assert!(
        lease_at.is_none() && lease_ms.is_none(),
        "a lease has no time left"
    );
    assert_eq!(lease_state, LeaseState::Expired.as_str());

    // The zombie: a result from the attempt the restart abandoned. The epoch is
    // not re-checked here (see the module header); what refuses it is that its
    // lease is no longer ACTIVE, which is durable and survives the crash.
    let fence = record_from(&storage, &first, WorkerStatus::Succeeded, TaskState::Ready);
    assert_eq!(
        fence,
        Fence::Refused(FenceLoss::FencedAssignment { generation: 1 }),
        "a pre-restart zombie must not be able to complete"
    );
    assert_eq!(
        task_state(&storage, "tsk_boot").0,
        TaskState::Ready,
        "the zombie must not have advanced anything"
    );

    // The generation floor refuses a re-issue of the old generation outright, so
    // `UNIQUE(task_id, generation)` is never even reached.
    let reissued = assignment("tsk_boot", "tatt_boot1", 1);
    let refused = dispatch_from(&storage, reissued, TaskState::Ready, 1);
    assert_eq!(
        refused,
        Fence::Refused(FenceLoss::StaleGeneration {
            presented: 1,
            current: 1
        })
    );

    // The fresh attempt at the reported generation applies, and the incarnation
    // token the restarted scheduler must hand to its LeaseTable has advanced.
    let fresh = assignment("tsk_boot", "tatt_boot2", report.requeued[0].next_generation);
    assert!(dispatch_from(&storage, fresh.clone(), TaskState::Ready, 2).is_applied());
    assert_eq!(epoch(&storage), 3);
    let fence = record(&storage, &fresh, WorkerStatus::Succeeded);
    assert!(
        fence.is_applied(),
        "the live attempt must be accepted: {fence:?}"
    );
    assert_eq!(task_state(&storage, "tsk_boot").0, TaskState::Completed);

    // A second recovery is a no-op: the task is terminal and holds no lease.
    let again = storage
        .commit(move |tx| DelegationRecovery.recover(tx, DISPATCH_AT_MS, now()))
        .unwrap();
    assert!(again.interrupted.is_empty(), "{:?}", again.interrupted);
    assert!(again.requeued.is_empty(), "{:?}", again.requeued);
    assert_eq!(task_state(&storage, "tsk_boot").0, TaskState::Completed);
}

fn record_from(
    storage: &Storage,
    assignment: &Assignment,
    status: WorkerStatus,
    from: TaskState,
) -> Fence {
    record_advancing(storage, assignment, status, from, TaskState::Completed)
}

/// `record_result` with the advance the caller names. `record` above is this
/// with the one advance the other tests want; a parent's terminal commit moves
/// to `VERIFYING` and not to `COMPLETED` (`delegation/core.rs:207-255`), and
/// that is the state `verify_parent` exists for.
fn record_advancing(
    storage: &Storage,
    assignment: &Assignment,
    status: WorkerStatus,
    from: TaskState,
    to: TaskState,
) -> Fence {
    let result = WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status,
        artifacts: Vec::new(),
        evidence: Vec::new(),
    };
    storage
        .commit(move |tx| {
            DelegationWriter.record_result(
                tx,
                &WorkerResultRequest {
                    result,
                    advance_to: Some(to),
                    from,
                    now: now(),
                },
            )
        })
        .unwrap()
}

/// Release a lease the way `commit_terminal_record` does: after the terminal
/// record, in the same unit of work.
fn release(storage: &Storage, assignment: &Assignment) -> bool {
    let assignment_id = assignment.assignment_id.clone();
    storage
        .commit(move |tx| {
            DelegationWriter.release(
                tx,
                &assignment_id,
                LeaseState::Active,
                LeaseState::Released,
                now(),
            )
        })
        .unwrap()
}

/// One `verify_parent` call. Returns the error rather than unwrapping it, because
/// a `to` outside the vocabulary is an `Err` and the test has to see it.
fn verify_parent(
    storage: &Storage,
    task_id: &str,
    generation: u64,
    to: TaskState,
) -> Result<Fence, StorageError> {
    let id = task(task_id);
    storage.commit(move |tx| DelegationWriter.verify_parent(tx, &id, generation, to, now()))
}

/// Every generation this task has ever been dispatched under, read back. This is
/// what makes "a competing assignment exists" a checked fact rather than a
/// comment.
fn assignment_generations(storage: &Storage, task_id: &str) -> Vec<i64> {
    let id = task_id.to_string();
    storage
        .read(move |conn| {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT generation FROM task_assignments
                     WHERE task_id = ?1 ORDER BY generation",
                )
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map(rusqlite::params![id], |row| row.get::<_, i64>(0))
                .map_err(StorageError::from)?;
            rows.collect::<std::result::Result<Vec<i64>, _>>()
                .map_err(StorageError::from)
        })
        .unwrap()
}

// ---------------------------------------------------------------------------
// 9. A parent's own verification is the one advance `advance_state` cannot make.
// ---------------------------------------------------------------------------

/// The positive path, in the shape the runtime produces it: the parent's worker
/// reported a claim, the durable row reached `VERIFYING`, and the lease was
/// RELEASED in the same unit of work. That release is exactly why this needs its
/// own writer — `advance_state` demands an `ACTIVE` assignment and this one has
/// none.
#[test]
fn a_current_generation_verification_moves_the_task_durably() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_vfy", None), TaskState::Queued);

    let parent = assignment("tsk_vfy", "tatt_v1", 1);
    assert!(dispatch(&storage, parent.clone()).is_applied());
    assert!(record_advancing(
        &storage,
        &parent,
        WorkerStatus::Partial,
        TaskState::Claimed,
        TaskState::Verifying
    )
    .is_applied());
    assert!(release(&storage, &parent));
    assert_eq!(
        assignment_row(&storage, parent.assignment_id.as_str()).2,
        LeaseState::Released.as_str(),
        "the parent's assignment is RELEASED before any verification exists"
    );
    let before = task_state(&storage, "tsk_vfy");
    assert_eq!(before.0, TaskState::Verifying);

    let fence = verify_parent(&storage, "tsk_vfy", 1, TaskState::Completed).unwrap();
    assert!(fence.is_applied(), "{fence:?}");

    let after = task_state(&storage, "tsk_vfy");
    assert_eq!(after.0, TaskState::Completed, "read back out of SQLite");
    assert_eq!(
        after.1,
        before.1 + 1,
        "the revision moves with the state, as every fenced writer does"
    );

    // `FAILED` is the other verdict this writer settles, and it settles the same
    // way.
    create_task(&storage, &spec("tsk_vfy2", None), TaskState::Queued);
    let doomed = assignment("tsk_vfy2", "tatt_v2", 1);
    assert!(dispatch(&storage, doomed.clone()).is_applied());
    assert!(record_advancing(
        &storage,
        &doomed,
        WorkerStatus::Partial,
        TaskState::Claimed,
        TaskState::Verifying
    )
    .is_applied());
    assert!(release(&storage, &doomed));
    assert!(verify_parent(&storage, "tsk_vfy2", 1, TaskState::Failed)
        .unwrap()
        .is_applied());
    assert_eq!(task_state(&storage, "tsk_vfy2").0, TaskState::Failed);
}

/// The one that matters: a verdict issued under generation N cannot complete a
/// task that has since been re-dispatched at N+1.
///
/// Every step is a production writer. The window the crash lands in is the only
/// window that exists: recovery requeues a task that still HOLDS a lease
/// (`recovery.rs:148-168`), so a task sitting in `VERIFYING` with a live lease is
/// exactly the pre-restart state recovery takes over. The state CAS in `dispatch`
/// then carries the row `READY -> CLAIMED -> VERIFYING` again, which is what a
/// re-dispatched parent looks like.
#[test]
fn a_stale_verification_after_a_re_dispatch_is_refused_and_the_row_does_not_move() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_retry", None), TaskState::Queued);

    // Generation 1. The lease is deliberately NOT released: the verdict that
    // goes stale below is one the verifier was still holding when the process
    // stopped.
    let first = assignment("tsk_retry", "tatt_r1", 1);
    assert!(dispatch(&storage, first.clone()).is_applied());
    assert!(record_advancing(
        &storage,
        &first,
        WorkerStatus::Partial,
        TaskState::Claimed,
        TaskState::Verifying
    )
    .is_applied());
    assert_eq!(
        assignment_row(&storage, first.assignment_id.as_str()).2,
        LeaseState::Active.as_str()
    );
    assert_eq!(task_state(&storage, "tsk_retry").0, TaskState::Verifying);

    // The process stops. Recovery requeues the leased task and names the
    // generation the next dispatch must use.
    let report = storage
        .commit(move |tx| DelegationRecovery.recover(tx, DISPATCH_AT_MS, now()))
        .unwrap();
    assert_eq!(report.requeued.len(), 1);
    assert_eq!(
        report.requeued[0].next_generation, 2,
        "the replacement is issued strictly above the abandoned one"
    );
    assert_eq!(task_state(&storage, "tsk_retry").0, TaskState::Ready);

    // The new incarnation dispatches it, and it reaches VERIFYING again.
    let second = assignment("tsk_retry", "tatt_r2", 2);
    assert!(dispatch_from(&storage, second.clone(), TaskState::Ready, 2).is_applied());
    assert!(record_advancing(
        &storage,
        &second,
        WorkerStatus::Partial,
        TaskState::Claimed,
        TaskState::Verifying
    )
    .is_applied());
    assert!(release(&storage, &second));

    // The competing assignment is a fact in the database, not a claim in a
    // comment: two rows, two generations.
    assert_eq!(
        assignment_generations(&storage, "tsk_retry"),
        vec![1, 2],
        "the re-dispatch really created a competing assignment"
    );
    let current = task_state(&storage, "tsk_retry");
    assert_eq!(
        current.0,
        TaskState::Verifying,
        "and the row is back where a bare `WHERE state = 'VERIFYING'` would let the \
         stale verdict through"
    );

    // The pre-restart verdict arrives late.
    let fence = verify_parent(&storage, "tsk_retry", 1, TaskState::Completed).unwrap();
    assert_eq!(
        fence,
        Fence::Refused(FenceLoss::StaleGeneration {
            presented: 1,
            current: 2
        }),
        "a verdict from a superseded generation must be refused with both numbers"
    );
    assert_eq!(
        task_state(&storage, "tsk_retry"),
        current,
        "the refused verification must leave the row byte-for-byte as it was"
    );

    // The generation that IS current settles it, so the refusal above was the
    // generation fence and not a task that could never be verified.
    let fence = verify_parent(&storage, "tsk_retry", 2, TaskState::Completed).unwrap();
    assert!(fence.is_applied(), "{fence:?}");
    assert_eq!(task_state(&storage, "tsk_retry").0, TaskState::Completed);
}

/// The state CAS half, on a task that was never verified. A verdict presented
/// against a task in any other state loses, and losing is not an error.
#[test]
fn a_verification_against_a_task_that_is_not_verifying_is_refused() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_live", None), TaskState::Queued);

    let parent = assignment("tsk_live", "tatt_l1", 1);
    assert!(dispatch(&storage, parent.clone()).is_applied());
    let before = task_state(&storage, "tsk_live");
    assert_eq!(before.0, TaskState::Claimed);

    let fence = verify_parent(&storage, "tsk_live", 1, TaskState::Completed).unwrap();
    assert_eq!(
        fence,
        Fence::Refused(FenceLoss::LostRace),
        "the generation is current and the task is not terminal, so the state CAS \
         is what refused"
    );
    assert_eq!(task_state(&storage, "tsk_live"), before);

    // And once it IS in VERIFYING the same call applies — same assignment, same
    // generation, one state apart.
    assert!(record_advancing(
        &storage,
        &parent,
        WorkerStatus::Partial,
        TaskState::Claimed,
        TaskState::Verifying
    )
    .is_applied());
    assert!(release(&storage, &parent));
    assert!(verify_parent(&storage, "tsk_live", 1, TaskState::Completed)
        .unwrap()
        .is_applied());
    assert_eq!(task_state(&storage, "tsk_live").0, TaskState::Completed);
}

/// The `TASK_TERMINAL_STATES` guard, with a real terminal row rather than a
/// comment about one. `state = 'VERIFYING'` already refuses a `COMPLETED` task,
/// so the guard is belt-and-braces — and the read-back is what names the
/// refusal as `Terminal` instead of `LostRace`.
#[test]
fn a_verification_against_a_terminal_task_is_refused() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_settled", None), TaskState::Queued);

    let parent = assignment("tsk_settled", "tatt_s1", 1);
    assert!(dispatch(&storage, parent.clone()).is_applied());
    assert!(record(&storage, &parent, WorkerStatus::Succeeded).is_applied());
    assert!(release(&storage, &parent));
    let terminal = task_state(&storage, "tsk_settled");
    assert_eq!(terminal.0, TaskState::Completed);

    let fence = verify_parent(&storage, "tsk_settled", 1, TaskState::Failed).unwrap();
    assert_eq!(
        fence,
        Fence::Refused(FenceLoss::Terminal),
        "a terminal row is frozen, and the refusal says so"
    );
    assert_eq!(task_state(&storage, "tsk_settled"), terminal);
}

/// The vocabulary is enforced in Rust, before the statement runs, and loudly.
/// `CANCELLED` is in this list on purpose: it is terminal, so it would also be
/// refused by the SQL — the point is that it is refused as a CALLER mistake,
/// not as a race somebody should retry.
#[test]
fn verify_parent_refuses_a_state_outside_its_vocabulary() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_vocab", None), TaskState::Queued);

    let parent = assignment("tsk_vocab", "tatt_o1", 1);
    assert!(dispatch(&storage, parent.clone()).is_applied());
    assert!(record_advancing(
        &storage,
        &parent,
        WorkerStatus::Partial,
        TaskState::Claimed,
        TaskState::Verifying
    )
    .is_applied());
    assert!(release(&storage, &parent));

    // Everything `Verifying ->` allows except the two this writer settles
    // (`tasks/contract.rs:320`), plus the state itself.
    for to in [
        TaskState::Running,
        TaskState::Queued,
        TaskState::RetryPending,
        TaskState::Blocked,
        TaskState::Cancelled,
        TaskState::Verifying,
    ] {
        let refused = verify_parent(&storage, "tsk_vocab", 1, to)
            .expect_err("a state outside the vocabulary must not be written");
        assert!(
            matches!(refused, StorageError::Invariant(_)),
            "{to} must be refused as a caller mistake, got {refused:?}"
        );
    }
    assert_eq!(
        task_state(&storage, "tsk_vocab").0,
        TaskState::Verifying,
        "a refused `to` writes nothing at all"
    );

    // The two it does settle, one after the other on a fresh row each.
    assert!(
        verify_parent(&storage, "tsk_vocab", 1, TaskState::Completed)
            .unwrap()
            .is_applied()
    );
    assert_eq!(task_state(&storage, "tsk_vocab").0, TaskState::Completed);
}

// ---------------------------------------------------------------------------
// 7. The graph store.
// ---------------------------------------------------------------------------

#[test]
fn the_graph_store_persists_specs_edges_and_assignments_and_recomputes_the_order() {
    let (_root, storage) = storage();
    seed_session(&storage);
    let mut store = SqliteTaskGraphStore::new(Arc::clone(&storage));

    store.put_spec(&spec("tsk_a", None)).unwrap();
    store.put_spec(&spec("tsk_b", Some("tsk_a"))).unwrap();
    store.put_spec(&spec("tsk_c", Some("tsk_b"))).unwrap();

    let edge = TaskEdge {
        from: task("tsk_a"),
        to: task("tsk_b"),
        optional: false,
        output: OutputContract {
            name: "out".to_string(),
            kind: "patch".to_string(),
            required: true,
        },
        input: OutputContract {
            name: "in".to_string(),
            kind: "patch".to_string(),
            required: true,
        },
    };
    store.put_edge(&edge).unwrap();
    store.put_edge(&edge).unwrap();
    assert_eq!(store.edges().len(), 1, "a replayed edge is a no-op");

    // The second edge, so the order is actually constrained. A parent link is
    // not an edge: `dag.rs` walks `task_edges` for order and checks the parent
    // chain separately, so a chain of parents alone orders nothing.
    let second_edge = TaskEdge {
        from: task("tsk_b"),
        to: task("tsk_c"),
        optional: true,
        ..edge.clone()
    };
    store.put_edge(&second_edge).unwrap();

    let assignment = assignment("tsk_a", "tatt_a", 1);
    store.put_assignment(&assignment).unwrap();

    // The reference-returning accessors read the durable rows.
    let loaded = store.spec(&task("tsk_a")).expect("the spec is stored");
    assert_eq!(loaded.goal, "goal tsk_a");
    assert_eq!(loaded.session_id, SessionId::new("ses_deleg").unwrap());
    assert_eq!(
        store.spec(&task("tsk_c")).unwrap().parent_id,
        Some(task("tsk_b"))
    );
    assert_eq!(
        store
            .assignment(&assignment.assignment_id)
            .map(|a| a.generation),
        Some(1)
    );
    assert_eq!(store.tasks().len(), 3);
    // A spec written by the store lands in the state migration 0011:31
    // prescribes: PENDING with no dispatch clock, so the due sweep never sees it.
    let states = store.all_task_states().unwrap();
    assert_eq!(states[&task("tsk_a")].0, TaskState::Pending);

    // The order is recomputed from the edges, never stored.
    assert_eq!(
        store.topological_order().unwrap(),
        vec![task("tsk_a"), task("tsk_b"), task("tsk_c")]
    );

    // A fresh store over the same rows sees the same graph: the cache is not the
    // source of truth.
    let reopened = SqliteTaskGraphStore::new(Arc::clone(&storage));
    assert_eq!(reopened.tasks().len(), 3);
    assert_eq!(reopened.edges().len(), 2);
    assert_eq!(
        reopened.spec(&task("tsk_b")).unwrap().parent_id,
        Some(task("tsk_a"))
    );
    assert_eq!(
        reopened.assignment(&assignment.assignment_id).unwrap(),
        store.assignment(&assignment.assignment_id).unwrap()
    );

    // An edge whose producer was never stored is refused, not silently dropped.
    let dangling = TaskEdge {
        from: task("tsk_ghost"),
        to: task("tsk_a"),
        ..edge
    };
    assert!(
        store.put_edge(&dangling).is_err(),
        "an unknown endpoint must be reported, not persisted"
    );
    assert_eq!(
        store.edges().len(),
        2,
        "the dangling edge must not be stored"
    );
}

// ---------------------------------------------------------------------------
// 8. Budget.
// ---------------------------------------------------------------------------

/// Mirrors `tests/system/delegation/budget.rs` against the durable rows. The
/// numbers are the same on purpose: the persistence must not change the answer
/// the rules give.
#[test]
fn a_reservation_persists_and_underspend_returns_to_the_pool() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task_with_budget(
        &storage,
        &spec("tsk_p1", None),
        TaskState::Queued,
        BudgetAmount::new(5, 5, 500),
    );
    create_task(&storage, &spec("tsk_c1", Some("tsk_p1")), TaskState::Queued);

    let parent = task("tsk_p1");
    let child = task("tsk_c1");
    let mut ledger = SqliteBudgetLedger::open(Arc::clone(&storage)).unwrap();
    // `task_specs.budget` is the account limit, read back on open.
    assert_eq!(
        ledger.account(&parent).unwrap().available(),
        BudgetAmount::new(5, 5, 500)
    );

    // A child cannot exceed the parent policy.
    let refused = ledger.reserve(&parent, &child, BudgetAmount::new(6, 6, 600));
    assert!(refused.is_err(), "a child may not reserve past the parent");
    assert_eq!(
        ledger.account(&parent).unwrap().available(),
        BudgetAmount::new(5, 5, 500),
        "a refused reservation must not move any number"
    );

    let reservation = ledger
        .reserve(&parent, &child, BudgetAmount::new(4, 4, 400))
        .unwrap();
    // A retry must not reserve twice for the same pair.
    let again = ledger
        .reserve(&parent, &child, BudgetAmount::new(4, 4, 400))
        .unwrap();
    assert_eq!(reservation, again);
    assert_eq!(
        ledger.account(&parent).unwrap().reserved,
        BudgetAmount::new(4, 4, 400),
        "retry neither doubles the reserve nor resets accumulated cost"
    );

    // Settling an underspend returns the difference to the pool, and the answer
    // survives a restart.
    ledger
        .settle(&reservation, BudgetAmount::new(1, 1, 100), false)
        .unwrap();
    assert_eq!(
        ledger.account(&parent).unwrap().available(),
        BudgetAmount::new(4, 4, 400)
    );
    drop(ledger);
    let reopened = SqliteBudgetLedger::open(Arc::clone(&storage)).unwrap();
    assert_eq!(
        reopened.account(&parent).unwrap().available(),
        BudgetAmount::new(4, 4, 400),
        "the durable row must reproduce the settled total"
    );

    // The same sequence through the capability's own rules must give the same
    // numbers: the adapter owns durability, not the decision.
    let mut reference = BudgetLedger::new();
    reference.register(parent.clone(), BudgetAmount::new(5, 5, 500));
    let held = reference
        .reserve(&parent, &child, BudgetAmount::new(4, 4, 400))
        .unwrap();
    reference
        .settle(&held, BudgetAmount::new(1, 1, 100), false)
        .unwrap();
    assert_eq!(
        reference.account(&parent).unwrap().available(),
        reopened.account(&parent).unwrap().available()
    );
}

/// The hard requirement from the brief, and the one `usage_unknown` exists for:
/// the reservation is HELD, never released, and it is still held after a
/// restart. Same numbers as `tests/system/delegation/budget.rs:41-56`.
#[test]
fn unknown_usage_holds_the_reservation_across_a_restart() {
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task_with_budget(
        &storage,
        &spec("tsk_p2", None),
        TaskState::Queued,
        BudgetAmount::new(10, 10, 1000),
    );
    create_task(&storage, &spec("tsk_c2", Some("tsk_p2")), TaskState::Queued);

    let parent = task("tsk_p2");
    let child = task("tsk_c2");
    let reservation = {
        let mut ledger = SqliteBudgetLedger::open(Arc::clone(&storage)).unwrap();
        let id = ledger
            .reserve(&parent, &child, BudgetAmount::new(3, 3, 300))
            .unwrap();
        ledger.mark_usage_unknown(&id).unwrap();
        let account = ledger.account(&parent).unwrap();
        assert!(account.usage_unknown);
        assert_eq!(
            account.available(),
            BudgetAmount::new(7, 7, 700),
            "unknown usage must not return the amount to the pool"
        );
        id
    };

    // The hold is written down, so it is still there after the process restarts.
    {
        let ledger = SqliteBudgetLedger::open(Arc::clone(&storage)).unwrap();
        let account = ledger.account(&parent).unwrap();
        assert!(account.usage_unknown, "the flag must survive the restart");
        assert_eq!(account.available(), BudgetAmount::new(7, 7, 700));
        assert_eq!(
            ledger
                .current_reservation(&parent, &child)
                .map(|record| record.state),
            Some(wind_agent::ReservationState::UsageUnknown),
            "the row is still USAGE_UNKNOWN, not released"
        );
    }

    // Nothing else may return it to the pool: a second child still sees only
    // what is left.
    {
        let mut ledger = SqliteBudgetLedger::open(Arc::clone(&storage)).unwrap();
        let still_held = ledger
            .reserve(&parent, &child, BudgetAmount::new(3, 3, 300))
            .unwrap();
        assert_eq!(
            still_held, reservation,
            "re-reserving an active pair returns the same record"
        );
        assert_eq!(
            ledger.account(&parent).unwrap().available(),
            BudgetAmount::new(7, 7, 700)
        );
    }

    // A release is what finally frees it, and it is idempotent across a restart.
    {
        let mut ledger = SqliteBudgetLedger::open(Arc::clone(&storage)).unwrap();
        ledger.release(&reservation).unwrap();
        assert_eq!(
            ledger.account(&parent).unwrap().available(),
            BudgetAmount::new(10, 10, 1000)
        );
    }
    {
        let mut ledger = SqliteBudgetLedger::open(Arc::clone(&storage)).unwrap();
        ledger.release(&reservation).unwrap();
        assert_eq!(
            ledger.account(&parent).unwrap().available(),
            BudgetAmount::new(10, 10, 1000),
            "releasing twice must not evaporate a different hold"
        );
    }
}

// ---------------------------------------------------------------------------
// 8. Migration 0013 -- `task_attempt_history.reason`.
// ---------------------------------------------------------------------------

/// A log line is not an audit trail: it rotates and nobody can query it. The one
/// attempt closure that is not a state pair -- the process stopped, so nobody
/// made a transition -- used to reach only a `tracing::warn!` field. Migration
/// 0013 gives it a column, and this pins the three properties that make the
/// column honest.
///
/// Phase 1 drives a real 0012 database up to head, so the upgrade path is
/// exercised on the actual runner and not simulated.
#[test]
fn the_attempt_reason_upgrades_an_existing_database_and_round_trips() {
    let root = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(root.path(), ".wind").unwrap();
    paths.ensure().unwrap();
    let mut connection = rusqlite::Connection::open(paths.database_path()).unwrap();
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .unwrap();
    migration::migrate(&mut connection, Some(12)).unwrap();
    assert_eq!(migration::current_version(&connection).unwrap(), 12);

    // A history row exactly as 0012-era code wrote it: no reason column, because
    // there was none.
    connection
        .execute_batch(
            "INSERT INTO principals(principal_id, kind, created_at)
                 VALUES ('prn_r13', 'local_user', '2026-09-29T00:00:00Z');
             INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
                 VALUES ('wsp_r13', 'prn_r13', 'C:/r13', '2026-09-29T00:00:00Z');
             INSERT INTO sessions(session_id, principal_id, workspace_id, state, created_at, updated_at)
                 VALUES ('ses_r13', 'prn_r13', 'wsp_r13', 'ACTIVE', '2026-09-29T00:00:00Z',
                         '2026-09-29T00:00:00Z');
             INSERT INTO tasks(task_id, session_id, state, created_at, updated_at)
                 VALUES ('tsk_r13', 'ses_r13', 'RUNNING', '2026-09-29T00:00:00Z',
                         '2026-09-29T00:00:00Z');
             INSERT INTO task_attempts(attempt_id, task_id, attempt_number, state, created_at, updated_at)
                 VALUES ('tatt_r13', 'tsk_r13', 1, 'DISPATCHED', '2026-09-29T00:00:00Z',
                         '2026-09-29T00:00:00Z');
             INSERT INTO task_attempt_history(task_id, generation, attempt_id, from_state,
                                              to_state, recorded_at_ms)
                 VALUES ('tsk_r13', 1, 'tatt_r13', 'RUNNING', 'FAILED', 1780000000000);",
        )
        .unwrap();

    let applied = migration::migrate(&mut connection, None).unwrap();
    // 0014 (turn cancel request), 0015 (router attempt facts), 0016 (caller
    // provenance on the attempt row) and 0019 (render queue, desktop/11) are
    // additive and unrelated to this row, but a 0012 database now takes all of
    // them on upgrade. 0018 (Film Studio core) is carried by this branch; 0017
    // (asset library) belongs to desktop/02-assets and is not embedded here, so
    // the allowlist has a deliberate gap at 17.
    assert_eq!(
        applied.iter().map(|m| m.version).collect::<Vec<_>>(),
        vec![13, 14, 15, 16, 18, 19],
        "an existing 0012 database must take exactly the embedded 0013+ migrations, nothing else"
    );
    assert_eq!(migration::current_version(&connection).unwrap(), 19);

    // The row survived, and its reason reads NULL. NULL means "no reason was
    // recorded" -- the state pair is the whole account, exactly as in 0011. It
    // is NOT a reason named "unknown", and nothing may coalesce it into one.
    let (from_state, to_state, reason): (String, String, Option<String>) = connection
        .query_row(
            "SELECT from_state, to_state, reason FROM task_attempt_history
             WHERE task_id = 'tsk_r13' AND generation = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (from_state.as_str(), to_state.as_str()),
        ("RUNNING", "FAILED")
    );
    assert_eq!(reason, None, "a pre-0013 row carries no reason at all");

    // The ADD COLUMN was metadata-only: the table's foreign keys still refuse a
    // dangling attempt_id, so nothing about the constraint surface moved.
    let dangling = connection.execute(
        "INSERT INTO task_attempt_history(task_id, generation, attempt_id, from_state, to_state,
                                           reason, recorded_at_ms)
         VALUES ('tsk_r13', 2, 'tatt_missing', 'RUNNING', 'FAILED', NULL, 1780000000001)",
        [],
    );
    assert!(dangling.is_err(), "0013 must not relax the attempt FK");
    drop(connection);

    // Phase 2: through the real store, a reason round-trips in both directions.
    let (_root, storage) = storage();
    seed_session(&storage);
    create_task(&storage, &spec("tsk_r13b", None), TaskState::Queued);
    let dispatched = assignment("tsk_r13b", "tatt_r13b", 1);
    assert!(dispatch(&storage, dispatched.clone()).is_applied());

    // Recovery is the only writer that sets one, and it sets this one.
    let _ = storage
        .commit(move |tx| DelegationRecovery.recover(tx, DISPATCH_AT_MS, now()))
        .unwrap();
    let history = history_for(&storage, "tsk_r13b");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].from_state, "INTERRUPTED");
    assert_eq!(history[0].to_state, "FAILED");
    assert_eq!(
        history[0].reason.as_deref(),
        Some(wind_adapters::persistence::INTERRUPTED_BY_RESTART),
        "the reason that is not a state pair must be queryable, not just logged"
    );

    // And a write that names no reason stays NULL rather than inventing one.
    let plain = AttemptHistoryRow {
        task_id: task("tsk_r13b"),
        generation: 7,
        attempt_id: dispatched.attempt_id,
        from_state: AttemptState::Running.as_str().to_string(),
        to_state: AttemptState::Completed.as_str().to_string(),
        reason: None,
        recorded_at_ms: DISPATCH_AT_MS + 3,
    };
    assert!(storage
        .commit(move |tx| TaskAttemptHistoryRepository.append(tx, &plain))
        .unwrap());
    let history = history_for(&storage, "tsk_r13b");
    assert_eq!(history[1].generation, 7);
    assert_eq!(
        history[1].reason, None,
        "no reason recorded must read as NULL, never as a reason named 'unknown'"
    );
}
