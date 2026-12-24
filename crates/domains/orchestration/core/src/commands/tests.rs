use tempfile::TempDir;
use tempfile::tempdir;
use windagent_orchestration_api::{OrchRun, OrchTask};
use windagent_types::{OrchTaskId, SessionId};

use super::*;
use crate::mailbox::receive_batch;

fn open_store() -> (OrchStore, TempDir) {
    let dir = tempdir().unwrap();
    let store = OrchStore::open_file(&dir.path().join("scheduler.sqlite")).unwrap();
    (store, dir)
}

fn insert_run(store: &OrchStore, id: &str) -> OrchRunId {
    let run_id = OrchRunId::from(id);
    store
        .insert_orch_run(&OrchRun {
            id: run_id.clone(),
            objective: "commands test".to_string(),
            coordinator_session_id: SessionId::from("sess_coord"),
            created_ms: SafeU64::new(1_000),
            updated_ms: SafeU64::new(1_000),
        })
        .unwrap();
    run_id
}

fn insert_task(store: &OrchStore, run_id: &OrchRunId, id: &str, state: OrchTaskState) -> OrchTask {
    let task = OrchTask {
        id: OrchTaskId::from(id),
        run_id: run_id.clone(),
        kind: Default::default(),
        parent_id: None,
        title: format!("Task {id}"),
        spec: "spec".to_string(),
        deps: Vec::new(),
        state,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(100),
        updated_ms: SafeU64::new(100),
    };
    store.insert_orch_task(&task).unwrap();
    task
}

fn open(
    store: &OrchStore,
    task_id: &OrchTaskId,
    question: &str,
    options: &[String],
    now: SafeU64,
) -> Result<OrchGate, LifecycleError> {
    run_in_tx(store, |tx| {
        open_gate_tx(tx, task_id, question, options, now)
    })
}

fn resolve(
    store: &OrchStore,
    gate_id: &OrchGateId,
    resolution: &str,
    now: SafeU64,
) -> Result<OrchGate, LifecycleError> {
    run_in_tx(store, |tx| resolve_gate_tx(tx, gate_id, resolution, now))
}

fn stop(
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    breaker_threshold: u32,
    now: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    run_in_tx(store, |tx| {
        stop_dispatch_tx(tx, dispatch_id, breaker_threshold, now, StopCause::Other)
    })
}

fn worker_spec(isolation: OrchIsolation) -> WorkerSpec {
    WorkerSpec {
        agent: "internal".to_string(),
        model_ref: None,
        effort: None,
        kind: None,
        isolation,
        worktree_id: None,
        vm_name: None,
    }
}

#[test]
fn start_dispatch_moves_ready_task_to_dispatched_with_pending_dispatch() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
    let dispatch = start_dispatch(
        &store,
        &task.id,
        worker_spec(OrchIsolation::Worktree),
        0,
        None,
        SafeU64::new(2_000),
    )
    .unwrap();
    assert_eq!(dispatch.state, OrchDispatchState::Pending);
    assert_eq!(dispatch.worker.state, OrchWorkerState::Starting);
    assert_eq!(dispatch.worker.isolation, OrchIsolation::Worktree);
    assert_eq!(dispatch.depth, SafeU64::new(0));
    let stored_task = store.get_orch_task(&task.id).unwrap().unwrap();
    assert_eq!(stored_task.state, OrchTaskState::Dispatched);
    assert_eq!(stored_task.updated_ms, SafeU64::new(2_000));

    // Starting an already dispatched task is rejected.
    let error = start_dispatch(
        &store,
        &task.id,
        worker_spec(OrchIsolation::Shared),
        0,
        None,
        SafeU64::new(2_100),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::LifecycleConflict);
    // Unknown task.
    let error = start_dispatch(
        &store,
        &OrchTaskId::from("task_missing"),
        worker_spec(OrchIsolation::Shared),
        0,
        None,
        SafeU64::new(2_100),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::NotFound);
}

#[test]
fn open_and_resolve_gate_block_and_unblock_the_task() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
    let gate = open(
        &store,
        &task.id,
        "Ship it?",
        &["yes".to_string(), "no".to_string()],
        SafeU64::new(2_000),
    )
    .unwrap();
    assert_eq!(gate.state, OrchGateState::Pending);
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().state,
        OrchTaskState::Blocked
    );

    // Resolution must be one of the options.
    let error = resolve(&store, &gate.id, "maybe", SafeU64::new(2_100)).unwrap_err();
    assert_eq!(error.code(), &ErrorCode::InvalidParams);

    let resolved = resolve(&store, &gate.id, "yes", SafeU64::new(2_200)).unwrap();
    assert_eq!(resolved.state, OrchGateState::Resolved);
    assert_eq!(resolved.resolution.as_deref(), Some("yes"));
    assert_eq!(resolved.resolved_ms, Some(SafeU64::new(2_200)));
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().state,
        OrchTaskState::Ready
    );

    // Same answer again is idempotent; a different answer conflicts.
    let again = resolve(&store, &gate.id, "yes", SafeU64::new(2_300)).unwrap();
    assert_eq!(again, resolved);
    let error = resolve(&store, &gate.id, "no", SafeU64::new(2_400)).unwrap_err();
    assert_eq!(error.code(), &ErrorCode::AnswerConflict);

    // A fresh gate on the ready task blocks it again until resolved.
    let gate_two = open(&store, &task.id, "Second?", &[], SafeU64::new(2_500)).unwrap();
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().state,
        OrchTaskState::Blocked
    );
    resolve(&store, &gate_two.id, "ok", SafeU64::new(2_700)).unwrap();
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().state,
        OrchTaskState::Ready
    );
}

#[test]
fn stop_pending_dispatch_settles_and_retry_uses_ph05_helper() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
    let dispatch = start_dispatch(
        &store,
        &task.id,
        worker_spec(OrchIsolation::Shared),
        0,
        None,
        SafeU64::new(2_000),
    )
    .unwrap();
    let stopped = stop(&store, &dispatch.id, 3, SafeU64::new(2_100)).unwrap();
    assert_eq!(stopped.state, OrchDispatchState::Failed);
    assert_eq!(stopped.worker.state, OrchWorkerState::Stopped);
    assert_eq!(stopped.outcome, Some(OrchOutcome::Failed));
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().state,
        OrchTaskState::Ready
    );
    // Stopping a terminal dispatch is a no-op.
    let again = stop(&store, &dispatch.id, 3, SafeU64::new(2_200)).unwrap();
    assert_eq!(again, stopped);

    // Retry the failed dispatch, overriding isolation.
    let outcome = super::super::lifecycle::retry_dispatch(
        &store,
        &super::super::lifecycle::RetryDispatchRequest {
            method: "orch_retry".to_string(),
            request_id: "call-retry-1".to_string(),
            dispatch_id: dispatch.id.clone(),
            worktree_id: None,
            isolation: Some(OrchIsolation::Worktree),
        },
        SafeU64::new(2_300),
    )
    .unwrap();
    let retried = outcome.result.dispatch;
    assert_eq!(retried.retry_of.as_ref(), Some(&dispatch.id));
    assert_eq!(retried.state, OrchDispatchState::Pending);
    assert_eq!(retried.worker.isolation, OrchIsolation::Worktree);
    let stored_task = store.get_orch_task(&task.id).unwrap().unwrap();
    assert_eq!(stored_task.state, OrchTaskState::Dispatched);
    assert_eq!(stored_task.attempt, SafeU64::new(1));
}

#[test]
fn stop_pending_dispatch_trips_breaker_at_threshold_and_escalates() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
    let dispatch = start_dispatch(
        &store,
        &task.id,
        worker_spec(OrchIsolation::Shared),
        0,
        None,
        SafeU64::new(2_000),
    )
    .unwrap();
    let stopped = stop(&store, &dispatch.id, 1, SafeU64::new(2_100)).unwrap();
    assert_eq!(stopped.state, OrchDispatchState::CircuitBroken);
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().state,
        OrchTaskState::Failed
    );
    let mailbox = run_mailbox(&run_id);
    let batch = receive_batch(&store, &mailbox, None, SafeU64::new(2_200))
        .unwrap()
        .expect("escalation batch");
    assert_eq!(batch.messages.len(), 1);
    let message = &batch.messages[0];
    assert_eq!(message.kind, OrchMessageKind::Escalation);
    assert_eq!(message.r#from, "system");
    assert_eq!(message.dispatch_id.as_ref(), Some(&dispatch.id));
}

#[test]
fn stop_dispatched_worker_moves_to_stopping_only() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
    let dispatch = start_dispatch(
        &store,
        &task.id,
        worker_spec(OrchIsolation::Shared),
        0,
        None,
        SafeU64::new(2_000),
    )
    .unwrap();
    super::super::lifecycle::transition_dispatch(
        &store,
        &dispatch.id,
        OrchDispatchState::Dispatched,
        SafeU64::new(2_050),
    )
    .unwrap();
    super::super::lifecycle::transition_worker(&store, &dispatch.id, OrchWorkerState::Ready)
        .unwrap();
    let stopping = stop(&store, &dispatch.id, 3, SafeU64::new(2_100)).unwrap();
    assert_eq!(stopping.state, OrchDispatchState::Dispatched);
    assert_eq!(stopping.worker.state, OrchWorkerState::Stopping);
    let stored = store.get_orch_dispatch(&dispatch.id).unwrap().unwrap();
    assert_eq!(stored.worker.state, OrchWorkerState::Stopping);
}
