use tempfile::tempdir;
use windagent_orchestration_api::{OrchIsolation, OrchRun};
use windagent_types::{ErrorCode, SessionId};

use super::*;
use crate::OrchStore;
use crate::commands::{self, WorkerSpec};
use crate::mailbox::{receive_batch, run_mailbox};
use crate::store::{new_orch_run_id, new_orch_task_id};

fn open_store() -> (OrchStore, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let store = OrchStore::open_file(&dir.path().join("scheduler.sqlite")).unwrap();
    (store, dir)
}

fn setup(store: &OrchStore, title: &str) -> (OrchRun, OrchTask, OrchDispatch) {
    let run = OrchRun {
        id: new_orch_run_id(),
        objective: "abandon test".to_string(),
        coordinator_session_id: SessionId::from("sess_coord"),
        created_ms: SafeU64::new(1_000),
        updated_ms: SafeU64::new(1_000),
    };
    store.insert_orch_run(&run).unwrap();
    let task = OrchTask {
        id: new_orch_task_id(),
        run_id: run.id.clone(),
        kind: Default::default(),
        parent_id: None,
        title: title.to_string(),
        spec: "spec".to_string(),
        deps: Vec::new(),
        state: OrchTaskState::Ready,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(100),
        updated_ms: SafeU64::new(100),
    };
    store.insert_orch_task(&task).unwrap();
    let dispatch = commands::start_dispatch(
        store,
        &task.id,
        WorkerSpec {
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
            vm_name: None,
        },
        1,
        None,
        SafeU64::new(2_000),
    )
    .unwrap();
    (run, task, dispatch)
}

fn make_unknown(store: &OrchStore, dispatch_id: &OrchDispatchId, state: OrchWorkerState) {
    transition_dispatch(
        store,
        dispatch_id,
        OrchDispatchState::Dispatched,
        SafeU64::new(2_500),
    )
    .unwrap();
    transition_worker(store, dispatch_id, OrchWorkerState::Ready).unwrap();
    if state == OrchWorkerState::StopUnknown {
        transition_worker(store, dispatch_id, OrchWorkerState::Stopping).unwrap();
        transition_worker(store, dispatch_id, OrchWorkerState::StopUnknown).unwrap();
    } else {
        transition_worker(store, dispatch_id, OrchWorkerState::StartUnknown).unwrap();
    }
}

fn request(dispatch_id: &OrchDispatchId, request_id: &str) -> AbandonDispatchRequest {
    AbandonDispatchRequest {
        method: "orch/worker.abandon".to_string(),
        request_id: request_id.to_string(),
        dispatch_id: dispatch_id.clone(),
    }
}

#[test]
fn abandon_start_unknown_fences_worker_fails_dispatch_and_sends_status() {
    let (store, _dir) = open_store();
    let (run, task, dispatch) = setup(&store, "Task A");
    make_unknown(&store, &dispatch.id, OrchWorkerState::StartUnknown);
    let outcome =
        abandon_dispatch(&store, &request(&dispatch.id, "r1"), 3, SafeU64::new(3_000)).unwrap();
    assert!(!outcome.replayed);
    assert_eq!(outcome.result.dispatch.state, OrchDispatchState::Failed);
    assert_eq!(outcome.result.dispatch.outcome, Some(OrchOutcome::Failed));
    assert_eq!(
        outcome.result.dispatch.worker.state,
        OrchWorkerState::Abandoned
    );
    assert_eq!(outcome.result.task.state, OrchTaskState::Ready);
    assert!(outcome.result.escalation.is_none());
    assert_eq!(outcome.result.status.kind, OrchMessageKind::Status);
    assert_eq!(outcome.result.status.r#from, "system");
    assert_eq!(
        outcome.result.status.dispatch_id.as_ref(),
        Some(&dispatch.id)
    );
    assert_eq!(outcome.result.status.subject, "worker abandoned");
    assert!(outcome.result.status.body.contains("start_unknown"));
    assert!(
        outcome
            .result
            .status
            .body
            .contains("orch_retry is now allowed")
    );
    let batch = receive_batch(&store, &run_mailbox(&run.id), None, SafeU64::new(3_100))
        .unwrap()
        .expect("status batch");
    assert_eq!(batch.messages.len(), 1);
    assert_eq!(batch.messages[0].kind, OrchMessageKind::Status);
    // Worker/task/dispatch durable rows agree.
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().state,
        OrchTaskState::Ready
    );
    assert_eq!(
        store
            .get_orch_dispatch(&dispatch.id)
            .unwrap()
            .unwrap()
            .worker
            .state,
        OrchWorkerState::Abandoned
    );
}

#[test]
fn abandon_stop_unknown_and_receipt_replay_and_conflict() {
    let (store, _dir) = open_store();
    let (_run, _task, dispatch) = setup(&store, "Task B");
    make_unknown(&store, &dispatch.id, OrchWorkerState::StopUnknown);
    let first =
        abandon_dispatch(&store, &request(&dispatch.id, "r1"), 3, SafeU64::new(3_000)).unwrap();
    assert_eq!(first.result.dispatch.state, OrchDispatchState::Failed);
    assert!(first.result.status.body.contains("stop_unknown"));
    // Same request_id + same payload replays without a second mail.
    let replay =
        abandon_dispatch(&store, &request(&dispatch.id, "r1"), 3, SafeU64::new(3_100)).unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.result, first.result);
    let messages = store
        .list_orch_messages(&first.result.dispatch.run_id, false)
        .unwrap();
    assert_eq!(messages.len(), 1, "{messages:?}");
    // Same request_id + different payload conflicts.
    let (_run2, _task2, other) = setup(&store, "Other");
    make_unknown(&store, &other.id, OrchWorkerState::StartUnknown);
    let conflict = abandon_dispatch(&store, &request(&other.id, "r1"), 3, SafeU64::new(3_200));
    // Different run -> its own receipt namespace, so use the same run:
    assert!(conflict.is_ok());
    let same_run_task = OrchTask {
        id: new_orch_task_id(),
        run_id: first.result.dispatch.run_id.clone(),
        kind: Default::default(),
        parent_id: None,
        title: "Task C".to_string(),
        spec: "spec".to_string(),
        deps: Vec::new(),
        state: OrchTaskState::Ready,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(100),
        updated_ms: SafeU64::new(100),
    };
    store.insert_orch_task(&same_run_task).unwrap();
    let third = commands::start_dispatch(
        &store,
        &same_run_task.id,
        WorkerSpec {
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
            vm_name: None,
        },
        1,
        None,
        SafeU64::new(3_300),
    )
    .unwrap();
    make_unknown(&store, &third.id, OrchWorkerState::StartUnknown);
    let error =
        abandon_dispatch(&store, &request(&third.id, "r1"), 3, SafeU64::new(3_400)).unwrap_err();
    assert_eq!(error.code(), &ErrorCode::RequestConflict);
}

#[test]
fn abandon_trips_breaker_at_threshold() {
    let (store, _dir) = open_store();
    let (run, _task, dispatch) = setup(&store, "Task breaker");
    make_unknown(&store, &dispatch.id, OrchWorkerState::StartUnknown);
    let outcome =
        abandon_dispatch(&store, &request(&dispatch.id, "r1"), 1, SafeU64::new(3_000)).unwrap();
    assert_eq!(
        outcome.result.dispatch.state,
        OrchDispatchState::CircuitBroken
    );
    assert_eq!(outcome.result.task.state, OrchTaskState::Failed);
    let escalation = outcome.result.escalation.expect("escalation");
    assert_eq!(escalation.kind, OrchMessageKind::Escalation);
    assert_eq!(escalation.r#from, "system");
    let batch = receive_batch(&store, &run_mailbox(&run.id), None, SafeU64::new(3_100))
        .unwrap()
        .expect("batch");
    let kinds: Vec<_> = batch.messages.iter().map(|m| m.kind).collect();
    assert!(kinds.contains(&OrchMessageKind::Escalation), "{kinds:?}");
    assert!(kinds.contains(&OrchMessageKind::Status), "{kinds:?}");
}

#[test]
fn abandon_rejects_pending_terminal_and_live_workers_without_changes() {
    let (store, _dir) = open_store();
    let (_run, _task, pending) = setup(&store, "Pending");
    let error =
        abandon_dispatch(&store, &request(&pending.id, "r1"), 3, SafeU64::new(3_000)).unwrap_err();
    assert_eq!(error.code(), &ErrorCode::LifecycleConflict);
    assert_eq!(
        store.get_orch_dispatch(&pending.id).unwrap().unwrap().state,
        OrchDispatchState::Pending
    );

    let (_run2, _task2, live) = setup(&store, "Live");
    transition_dispatch(
        &store,
        &live.id,
        OrchDispatchState::Dispatched,
        SafeU64::new(2_500),
    )
    .unwrap();
    transition_worker(&store, &live.id, OrchWorkerState::Ready).unwrap();
    let error =
        abandon_dispatch(&store, &request(&live.id, "r1"), 3, SafeU64::new(3_000)).unwrap_err();
    assert_eq!(error.code(), &ErrorCode::LifecycleConflict);
    assert_eq!(
        store
            .get_orch_dispatch(&live.id)
            .unwrap()
            .unwrap()
            .worker
            .state,
        OrchWorkerState::Ready
    );

    let (_run3, _task3, done) = setup(&store, "Done");
    make_unknown(&store, &done.id, OrchWorkerState::StartUnknown);
    abandon_dispatch(&store, &request(&done.id, "r1"), 3, SafeU64::new(3_000)).unwrap();
    let error =
        abandon_dispatch(&store, &request(&done.id, "r2"), 3, SafeU64::new(3_100)).unwrap_err();
    assert_eq!(error.code(), &ErrorCode::StaleDispatch);
    let messages = store.list_orch_messages(&done.run_id, false).unwrap();
    assert_eq!(messages.len(), 1, "no extra mail for rejected abandon");
}
