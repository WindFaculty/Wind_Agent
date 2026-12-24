use std::cell::Cell;

use serde_json::json;
use tempfile::TempDir;
use tempfile::tempdir;
use windagent_orchestration_api::{OrchIsolation, OrchRun};
use windagent_types::{ErrorCode, SessionId};

use super::*;
use crate::OrchStore;
use crate::mailbox::{ack_batch, receive_batch, run_mailbox};

const TASK_METHOD: &str = "orch_done";
const RETRY_METHOD: &str = "orch/worker.retry";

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
            objective: "test run".to_string(),
            coordinator_session_id: SessionId::from("sess-coord"),
            created_ms: SafeU64::new(1_000),
            updated_ms: SafeU64::new(1_000),
        })
        .unwrap();
    run_id
}

fn seed_task(
    store: &OrchStore,
    run_id: &OrchRunId,
    id: &str,
    state: OrchTaskState,
    attempt: u64,
) -> OrchTask {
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
        attempt: SafeU64::new(attempt),
        created_ms: SafeU64::new(2_000),
        updated_ms: SafeU64::new(2_000),
    };
    store.insert_orch_task(&task).unwrap();
    task
}

fn seed_dispatch(
    store: &OrchStore,
    run_id: &OrchRunId,
    task_id: &OrchTaskId,
    id: &str,
    worktree_id: Option<&str>,
    created_ms: u64,
) -> OrchDispatch {
    let dispatch = OrchDispatch {
        id: OrchDispatchId::from(id),
        run_id: run_id.clone(),
        task_id: task_id.clone(),
        retry_of: None,
        state: OrchDispatchState::Dispatched,
        worker: OrchWorker {
            agent: "internal".to_string(),
            model_ref: None,
            effort: Some("high".to_string()),
            kind: None,
            isolation: if worktree_id.is_some() {
                OrchIsolation::Worktree
            } else {
                OrchIsolation::Shared
            },
            worktree_id: worktree_id.map(str::to_string),
            session_id: None,
            state: OrchWorkerState::Ready,
            last_error: None,
        },
        depth: SafeU64::new(0),
        outcome: None,
        summary: None,
        files_modified: Vec::new(),
        changeset_id: None,
        created_ms: SafeU64::new(created_ms),
        updated_ms: SafeU64::new(created_ms),
    };
    store.insert_orch_dispatch(&dispatch).unwrap();
    dispatch
}

fn plan_task(key: &str, deps: &[&str]) -> NewOrchTask {
    NewOrchTask {
        key: key.to_string(),
        title: format!("Task {key}"),
        spec: format!("Spec {key}"),
        deps: deps.iter().map(|dep| (*dep).to_string()).collect(),
        parent_key: None,
    }
}

fn completion(
    request_id: &str,
    dispatch_id: &OrchDispatchId,
    outcome: OrchOutcome,
    summary: Option<&str>,
) -> CompleteDispatchRequest {
    CompleteDispatchRequest {
        method: TASK_METHOD.to_string(),
        request_id: request_id.to_string(),
        dispatch_id: dispatch_id.clone(),
        outcome,
        summary: summary.map(str::to_string),
        files_modified: Vec::new(),
        changeset_id: None,
    }
}

fn retry_request(
    request_id: &str,
    dispatch_id: &OrchDispatchId,
    worktree_id: Option<&str>,
) -> RetryDispatchRequest {
    RetryDispatchRequest {
        method: RETRY_METHOD.to_string(),
        request_id: request_id.to_string(),
        dispatch_id: dispatch_id.clone(),
        worktree_id: worktree_id.map(str::to_string),
        isolation: None,
    }
}

fn activate(store: &OrchStore, dispatch: &OrchDispatch, now: u64) -> OrchDispatch {
    transition_dispatch(
        store,
        &dispatch.id,
        OrchDispatchState::Dispatched,
        SafeU64::new(now),
    )
    .unwrap();
    transition_worker(store, &dispatch.id, OrchWorkerState::Ready).unwrap();
    store.get_orch_dispatch(&dispatch.id).unwrap().unwrap()
}

fn messages_of(store: &OrchStore, run_id: &OrchRunId, kind: OrchMessageKind) -> Vec<OrchMessage> {
    store
        .list_orch_messages(run_id, false)
        .unwrap()
        .into_iter()
        .filter(|message| message.kind == kind)
        .collect()
}

fn escalations(store: &OrchStore, run_id: &OrchRunId) -> Vec<OrchMessage> {
    messages_of(store, run_id, OrchMessageKind::Escalation)
}

fn stucks(store: &OrchStore, run_id: &OrchRunId) -> Vec<OrchMessage> {
    messages_of(store, run_id, OrchMessageKind::Stuck)
}

fn run_in_tx<T>(
    store: &OrchStore,
    action: impl FnOnce(&Transaction<'_>) -> Result<T, LifecycleError>,
) -> Result<T, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = action(&tx);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

#[test]
fn stale_dispatch_completion_after_retry_is_rejected_without_changes() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_stale");
    let task = seed_task(&store, &run_id, "task_stale", OrchTaskState::Dispatched, 1);
    let first = seed_dispatch(
        &store,
        &run_id,
        &task.id,
        "disp_stale_1",
        Some("wt-1"),
        1_000,
    );
    store
        .with_conn(|conn| crate::store::set_worker_vm(conn, &first.id, "default"))
        .unwrap();

    // Retry while the dispatch is still dispatched is a lifecycle conflict.
    let early = retry_dispatch(
        &store,
        &retry_request("early-retry", &first.id, None),
        SafeU64::new(1_050),
    )
    .unwrap_err();
    assert_eq!(*early.code, ErrorCode::LifecycleConflict);
    assert_eq!(store.list_orch_dispatches(&run_id).unwrap().len(), 1);

    // Under-threshold failure: dispatch failed, task ready, worker failed.
    let failed = complete_dispatch(
        &store,
        &completion("fail-1", &first.id, OrchOutcome::Failed, Some("boom")),
        3,
        SafeU64::new(2_000),
    )
    .unwrap();
    assert!(!failed.replayed);
    assert_eq!(failed.result.dispatch.state, OrchDispatchState::Failed);
    assert_eq!(failed.result.dispatch.outcome, Some(OrchOutcome::Failed));
    assert_eq!(failed.result.task.state, OrchTaskState::Ready);
    assert_eq!(failed.result.task.attempt, SafeU64::new(1));
    assert_eq!(failed.result.dispatch.worker.state, OrchWorkerState::Failed);
    assert!(failed.result.escalation.is_none());
    assert!(failed.result.promoted.is_empty());

    // Retry reuses the worktree, records retry_of, bumps attempt, queues pending.
    let retried = retry_dispatch(
        &store,
        &retry_request("retry-1", &first.id, None),
        SafeU64::new(3_000),
    )
    .unwrap();
    assert!(!retried.replayed);
    let second = &retried.result.dispatch;
    assert_ne!(second.id, first.id);
    assert_eq!(second.retry_of, Some(first.id.clone()));
    assert_eq!(second.state, OrchDispatchState::Pending);
    assert_eq!(second.worker.state, OrchWorkerState::Starting);
    assert_eq!(second.worker.worktree_id, Some("wt-1".to_string()));
    let place = store
        .with_conn(|conn| crate::store::fetch_orch_worker_meta(conn, &second.id))
        .unwrap()
        .and_then(|meta| meta.vm_name);
    assert_eq!(place.as_deref(), Some("default"), "thử lại ở đúng nơi cũ");
    assert_eq!(second.worker.agent, "internal");
    assert_eq!(second.worker.effort, Some("high".to_string()));
    assert_eq!(second.created_ms, SafeU64::new(3_000));
    assert_eq!(retried.result.task.state, OrchTaskState::Dispatched);
    assert_eq!(retried.result.task.attempt, SafeU64::new(2));

    // The old (retried) dispatch reports done again -> stale_dispatch.
    let stale = complete_dispatch(
        &store,
        &completion("late-1", &first.id, OrchOutcome::Succeeded, Some("late")),
        3,
        SafeU64::new(4_000),
    )
    .unwrap_err();
    assert_eq!(*stale.code, ErrorCode::StaleDispatch);
    assert_eq!(
        store.get_orch_dispatch(&first.id).unwrap().unwrap().state,
        OrchDispatchState::Failed
    );
    let task_after = store.get_orch_task(&task.id).unwrap().unwrap();
    assert_eq!(task_after.state, OrchTaskState::Dispatched);
    assert_eq!(task_after.attempt, SafeU64::new(2));
    assert_eq!(
        store.get_orch_dispatch(&second.id).unwrap().unwrap().state,
        OrchDispatchState::Pending
    );
    assert!(
        store
            .get_orch_receipt(&run_id, TASK_METHOD, "late-1")
            .unwrap()
            .is_none(),
        "stale completion must not write a receipt"
    );

    // A worktree override on retry replaces the reused worktree.
    let other_task = seed_task(
        &store,
        &run_id,
        "task_override",
        OrchTaskState::Dispatched,
        1,
    );
    let failing = seed_dispatch(
        &store,
        &run_id,
        &other_task.id,
        "disp_override_1",
        Some("wt-old"),
        5_000,
    );
    complete_dispatch(
        &store,
        &completion("fail-override", &failing.id, OrchOutcome::Failed, None),
        3,
        SafeU64::new(5_100),
    )
    .unwrap();
    let overridden = retry_dispatch(
        &store,
        &retry_request("retry-override", &failing.id, Some("wt-new")),
        SafeU64::new(5_200),
    )
    .unwrap();
    assert_eq!(
        overridden.result.dispatch.worker.worktree_id,
        Some("wt-new".to_string())
    );
}

#[test]
fn circuit_breaker_trips_after_three_failures_and_emits_one_escalation() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_cb");
    let task = seed_task(&store, &run_id, "task_cb", OrchTaskState::Dispatched, 1);
    let d1 = seed_dispatch(&store, &run_id, &task.id, "disp_cb_1", None, 1_000);
    let first = complete_dispatch(
        &store,
        &completion("cb-f1", &d1.id, OrchOutcome::Failed, Some("e1")),
        3,
        SafeU64::new(1_100),
    )
    .unwrap();
    assert_eq!(first.result.dispatch.state, OrchDispatchState::Failed);
    assert_eq!(first.result.task.state, OrchTaskState::Ready);
    assert!(first.result.escalation.is_none());
    assert!(escalations(&store, &run_id).is_empty());

    let r2 = retry_dispatch(
        &store,
        &retry_request("cb-r2", &d1.id, None),
        SafeU64::new(1_200),
    )
    .unwrap();
    let d2 = activate(&store, &r2.result.dispatch, 1_250);
    let second = complete_dispatch(
        &store,
        &completion("cb-f2", &d2.id, OrchOutcome::Failed, Some("e2")),
        3,
        SafeU64::new(1_300),
    )
    .unwrap();
    assert_eq!(second.result.dispatch.state, OrchDispatchState::Failed);
    assert_eq!(second.result.task.state, OrchTaskState::Ready);
    assert!(second.result.escalation.is_none());
    assert!(escalations(&store, &run_id).is_empty());

    let r3 = retry_dispatch(
        &store,
        &retry_request("cb-r3", &d2.id, None),
        SafeU64::new(1_400),
    )
    .unwrap();
    let d3 = activate(&store, &r3.result.dispatch, 1_450);
    let third = complete_dispatch(
        &store,
        &completion("cb-f3", &d3.id, OrchOutcome::Failed, Some("last boom")),
        3,
        SafeU64::new(1_500),
    )
    .unwrap();
    assert_eq!(
        third.result.dispatch.state,
        OrchDispatchState::CircuitBroken,
        "the threshold failure goes straight to circuit_broken"
    );
    assert_eq!(third.result.dispatch.outcome, Some(OrchOutcome::Failed));
    assert_eq!(third.result.dispatch.summary.as_deref(), Some("last boom"));
    assert_eq!(third.result.task.state, OrchTaskState::Failed);
    assert_eq!(third.result.task.attempt, SafeU64::new(3));
    assert_eq!(third.result.dispatch.worker.state, OrchWorkerState::Failed);

    let escalation = third.result.escalation.clone().expect("escalation message");
    assert_eq!(escalation.kind, OrchMessageKind::Escalation);
    assert_eq!(escalation.from, "system");
    assert_eq!(escalation.to, format!("run:{}", run_id.as_str()));
    assert_eq!(escalation.dispatch_id, Some(d3.id.clone()));
    assert_eq!(escalation.run_id, run_id);
    assert!(escalation.body.contains('3'), "{}", escalation.body);
    assert!(escalation.body.contains("last boom"), "{}", escalation.body);
    assert_eq!(escalation.delivered_ms, None);
    assert_eq!(escalation.acknowledged_ms, None);
    assert_eq!(escalation.created_ms, SafeU64::new(1_500));
    let stored = escalations(&store, &run_id);
    assert_eq!(stored, vec![escalation]);

    // Retry on circuit_broken is rejected and creates nothing.
    let retry_err = retry_dispatch(
        &store,
        &retry_request("cb-r4", &d3.id, None),
        SafeU64::new(1_600),
    )
    .unwrap_err();
    assert_eq!(*retry_err.code, ErrorCode::LifecycleConflict);
    assert_eq!(store.list_orch_dispatches(&run_id).unwrap().len(), 3);

    // Same request_id replays the stored result despite the terminal state.
    let replay = complete_dispatch(
        &store,
        &completion("cb-f3", &d3.id, OrchOutcome::Failed, Some("last boom")),
        3,
        SafeU64::new(1_700),
    )
    .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.result, third.result);
    assert_eq!(escalations(&store, &run_id).len(), 1);

    // Same request_id with a different payload conflicts and changes nothing.
    let conflict = complete_dispatch(
        &store,
        &completion("cb-f3", &d3.id, OrchOutcome::Failed, Some("other")),
        3,
        SafeU64::new(1_800),
    )
    .unwrap_err();
    assert_eq!(*conflict.code, ErrorCode::RequestConflict);
    assert_eq!(
        store.get_orch_dispatch(&d3.id).unwrap().unwrap().state,
        OrchDispatchState::CircuitBroken
    );
    assert_eq!(escalations(&store, &run_id).len(), 1);

    // A fresh request id on the finished dispatch is stale_dispatch.
    let stale = complete_dispatch(
        &store,
        &completion("cb-other", &d3.id, OrchOutcome::Failed, Some("last boom")),
        3,
        SafeU64::new(1_900),
    )
    .unwrap_err();
    assert_eq!(*stale.code, ErrorCode::StaleDispatch);
}

#[test]
fn circuit_breaker_threshold_is_respected() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_cb2");
    let task = seed_task(&store, &run_id, "task_cb2", OrchTaskState::Dispatched, 1);
    let d1 = seed_dispatch(&store, &run_id, &task.id, "disp_cb2_1", None, 1_000);
    let first = complete_dispatch(
        &store,
        &completion("cb2-f1", &d1.id, OrchOutcome::Failed, Some("e1")),
        2,
        SafeU64::new(1_100),
    )
    .unwrap();
    assert_eq!(first.result.dispatch.state, OrchDispatchState::Failed);
    assert!(first.result.escalation.is_none());

    let r2 = retry_dispatch(
        &store,
        &retry_request("cb2-r2", &d1.id, None),
        SafeU64::new(1_200),
    )
    .unwrap();
    let d2 = activate(&store, &r2.result.dispatch, 1_250);
    let second = complete_dispatch(
        &store,
        &completion("cb2-f2", &d2.id, OrchOutcome::Failed, Some("e2")),
        2,
        SafeU64::new(1_300),
    )
    .unwrap();
    assert_eq!(
        second.result.dispatch.state,
        OrchDispatchState::CircuitBroken
    );
    assert_eq!(second.result.task.state, OrchTaskState::Failed);
    assert_eq!(escalations(&store, &run_id).len(), 1);

    // Threshold 1 trips on the first failure.
    let one_run = insert_run(&store, "run_cb1");
    let one_task = seed_task(&store, &one_run, "task_cb1", OrchTaskState::Dispatched, 1);
    let one_dispatch = seed_dispatch(&store, &one_run, &one_task.id, "disp_cb1_1", None, 2_000);
    let hit = complete_dispatch(
        &store,
        &completion(
            "cb1-f1",
            &one_dispatch.id,
            OrchOutcome::Failed,
            Some("boom"),
        ),
        1,
        SafeU64::new(2_100),
    )
    .unwrap();
    assert_eq!(hit.result.dispatch.state, OrchDispatchState::CircuitBroken);
    assert_eq!(hit.result.task.state, OrchTaskState::Failed);
    assert_eq!(escalations(&store, &one_run).len(), 1);
}

#[test]
fn successful_completion_sets_fields_and_promotes_dependents() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_success");
    let created = create_orch_tasks(
        &store,
        &run_id,
        &[plan_task("a", &[]), plan_task("b", &["a"])],
        SafeU64::new(1_000),
    )
    .unwrap();
    let [a, b] = created.as_slice() else {
        panic!("expected 2 tasks");
    };
    transition_task(
        &store,
        &a.id,
        OrchTaskState::Dispatched,
        SafeU64::new(1_100),
    )
    .unwrap();
    let dispatch = seed_dispatch(&store, &run_id, &a.id, "disp_success_1", None, 1_100);
    let mut request = completion(
        "ok-1",
        &dispatch.id,
        OrchOutcome::Succeeded,
        Some("all done"),
    );
    request.files_modified = vec!["src/lib.rs".to_string()];
    request.changeset_id = Some(ChangeSetId::from("cs-1"));
    let done = complete_dispatch(&store, &request, 3, SafeU64::new(1_200)).unwrap();
    assert!(!done.replayed);
    assert_eq!(done.result.dispatch.state, OrchDispatchState::Completed);
    assert_eq!(done.result.dispatch.outcome, Some(OrchOutcome::Succeeded));
    assert_eq!(done.result.dispatch.summary.as_deref(), Some("all done"));
    assert_eq!(done.result.dispatch.files_modified, vec!["src/lib.rs"]);
    assert_eq!(
        done.result.dispatch.changeset_id,
        Some(ChangeSetId::from("cs-1"))
    );
    assert_eq!(
        done.result.dispatch.worker.state,
        OrchWorkerState::Succeeded
    );
    assert_eq!(done.result.task.state, OrchTaskState::Completed);
    assert_eq!(
        done.result
            .promoted
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        vec![b.id.as_str()]
    );
    assert_eq!(
        store.get_orch_task(&b.id).unwrap().unwrap().state,
        OrchTaskState::Ready
    );
    assert!(done.result.escalation.is_none());
    assert!(done.result.stuck.is_none());

    // Same request id replays; a new one on the ended dispatch is stale.
    let replay = complete_dispatch(&store, &request, 3, SafeU64::new(1_300)).unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.result, done.result);
    let stale = complete_dispatch(
        &store,
        &completion(
            "ok-2",
            &dispatch.id,
            OrchOutcome::Succeeded,
            Some("all done"),
        ),
        3,
        SafeU64::new(1_400),
    )
    .unwrap_err();
    assert_eq!(*stale.code, ErrorCode::StaleDispatch);
}

#[test]
fn blocked_only_run_emits_exactly_one_stuck_message_and_rearms_after_progress() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_stuck");
    let created = create_orch_tasks(
        &store,
        &run_id,
        &[plan_task("a", &[]), plan_task("b", &["a"])],
        SafeU64::new(3_000),
    )
    .unwrap();
    let [a, _b] = created.as_slice() else {
        panic!("expected 2 tasks");
    };
    // A ready keeps the Run runnable.
    assert!(
        detect_stuck(&store, &run_id, SafeU64::new(3_100))
            .unwrap()
            .is_none()
    );
    assert!(stucks(&store, &run_id).is_empty());

    // Block A: only blocked A and pending B remain.
    transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(3_200)).unwrap();
    let first = detect_stuck(&store, &run_id, SafeU64::new(3_300))
        .unwrap()
        .expect("stuck reported");
    assert_eq!(first.kind, OrchMessageKind::Stuck);
    assert_eq!(first.from, "system");
    assert_eq!(first.to, format!("run:{}", run_id.as_str()));
    assert_eq!(first.dispatch_id, None);
    assert!(first.body.contains(a.id.as_str()), "{}", first.body);
    assert_eq!(first.created_ms, SafeU64::new(3_300));
    assert_eq!(first.delivered_ms, None);
    assert_eq!(first.acknowledged_ms, None);

    // Calling again while still stuck creates nothing more.
    assert!(
        detect_stuck(&store, &run_id, SafeU64::new(3_400))
            .unwrap()
            .is_none()
    );
    assert!(
        detect_stuck(&store, &run_id, SafeU64::new(3_500))
            .unwrap()
            .is_none()
    );
    assert_eq!(stucks(&store, &run_id).len(), 1);

    // Runnable again clears the marker; stuck again emits a fresh message.
    transition_task(&store, &a.id, OrchTaskState::Ready, SafeU64::new(3_600)).unwrap();
    assert!(
        detect_stuck(&store, &run_id, SafeU64::new(3_700))
            .unwrap()
            .is_none()
    );
    transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(3_800)).unwrap();
    let second = detect_stuck(&store, &run_id, SafeU64::new(3_900))
        .unwrap()
        .expect("second stuck episode");
    assert_ne!(second.id, first.id);
    assert_eq!(stucks(&store, &run_id).len(), 2);
    assert!(
        detect_stuck(&store, &run_id, SafeU64::new(4_000))
            .unwrap()
            .is_none()
    );
    assert_eq!(stucks(&store, &run_id).len(), 2);

    let error =
        detect_stuck(&store, &OrchRunId::from("run_missing"), SafeU64::new(4_100)).unwrap_err();
    assert_eq!(*error.code, ErrorCode::NotFound);
}

#[test]
fn completion_that_leaves_only_blocked_tasks_emits_stuck_once() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_stuck_complete");
    let created = create_orch_tasks(
        &store,
        &run_id,
        &[plan_task("a", &[]), plan_task("b", &[])],
        SafeU64::new(5_000),
    )
    .unwrap();
    let [a, b] = created.as_slice() else {
        panic!("expected 2 tasks");
    };
    transition_task(&store, &b.id, OrchTaskState::Blocked, SafeU64::new(5_100)).unwrap();
    transition_task(
        &store,
        &a.id,
        OrchTaskState::Dispatched,
        SafeU64::new(5_200),
    )
    .unwrap();
    let dispatch = seed_dispatch(&store, &run_id, &a.id, "disp_stuck_complete", None, 5_200);
    let done = complete_dispatch(
        &store,
        &completion(
            "stuck-complete",
            &dispatch.id,
            OrchOutcome::Succeeded,
            Some("ok"),
        ),
        3,
        SafeU64::new(5_300),
    )
    .unwrap();
    assert_eq!(done.result.task.state, OrchTaskState::Completed);
    let stuck = done
        .result
        .stuck
        .clone()
        .expect("stuck emitted in completion tx");
    assert_eq!(stuck.kind, OrchMessageKind::Stuck);
    assert_eq!(stucks(&store, &run_id).len(), 1);
    assert!(
        detect_stuck(&store, &run_id, SafeU64::new(5_400))
            .unwrap()
            .is_none()
    );
    assert_eq!(stucks(&store, &run_id).len(), 1);
}

#[test]
fn retry_receipts_are_idempotent_and_conflict_on_different_payload() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_retry_receipt");
    let task = seed_task(&store, &run_id, "task_rr", OrchTaskState::Dispatched, 1);
    let d1 = seed_dispatch(&store, &run_id, &task.id, "disp_rr_1", Some("wt-1"), 1_000);
    complete_dispatch(
        &store,
        &completion("rr-f1", &d1.id, OrchOutcome::Failed, Some("boom")),
        3,
        SafeU64::new(1_100),
    )
    .unwrap();
    let request = retry_request("rr-retry", &d1.id, Some("wt-x"));
    let first = retry_dispatch(&store, &request, SafeU64::new(1_200)).unwrap();
    assert!(!first.replayed);
    let replay = retry_dispatch(&store, &request, SafeU64::new(1_300)).unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.result, first.result);
    assert_eq!(
        store.list_orch_dispatches(&run_id).unwrap().len(),
        2,
        "replay creates no new dispatch"
    );
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().attempt,
        SafeU64::new(2),
        "attempt is bumped only once"
    );
    let receipts = store.list_orch_receipts(&run_id).unwrap();
    let retry_receipts: Vec<_> = receipts
        .iter()
        .filter(|receipt| receipt.method == RETRY_METHOD)
        .collect();
    assert_eq!(retry_receipts.len(), 1);
    assert_eq!(retry_receipts[0].payload_hash.len(), 64);

    let conflict = retry_dispatch(
        &store,
        &retry_request("rr-retry", &d1.id, Some("wt-y")),
        SafeU64::new(1_400),
    )
    .unwrap_err();
    assert_eq!(*conflict.code, ErrorCode::RequestConflict);
    assert_eq!(store.list_orch_dispatches(&run_id).unwrap().len(), 2);

    // Retrying the new (pending) dispatch is a lifecycle conflict.
    let not_failed = retry_dispatch(
        &store,
        &retry_request("rr-retry-2", &first.result.dispatch.id, None),
        SafeU64::new(1_500),
    )
    .unwrap_err();
    assert_eq!(*not_failed.code, ErrorCode::LifecycleConflict);
}

#[test]
fn with_receipt_helper_replays_stored_result_and_rejects_conflicts() {
    assert_eq!(
        receipt_payload_hash(&json!({ "b": 2, "a": 1, "request_id": "x" })),
        receipt_payload_hash(&json!({ "request_id": "y", "a": 1, "b": 2 }))
    );
    assert_eq!(receipt_payload_hash(&json!({ "a": 1 })).len(), 64);
    assert_ne!(
        receipt_payload_hash(&json!({ "a": 1 })),
        receipt_payload_hash(&json!({ "a": 2 }))
    );

    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_helper");
    let calls = Cell::new(0_u32);
    let first = run_in_tx(&store, |tx| {
        with_receipt(
            tx,
            "orch/test",
            "req-1",
            &run_id,
            &json!({ "value": 1 }),
            SafeU64::new(100),
            |_tx| {
                calls.set(calls.get() + 1);
                Ok(42_u32)
            },
        )
    })
    .unwrap();
    assert_eq!(
        first,
        ReceiptOutcome {
            result: 42,
            replayed: false
        }
    );
    assert_eq!(calls.get(), 1);
    let second = run_in_tx(&store, |tx| {
        with_receipt(
            tx,
            "orch/test",
            "req-1",
            &run_id,
            &json!({ "value": 1, "request_id": "ignored" }),
            SafeU64::new(200),
            |_tx| {
                calls.set(calls.get() + 1);
                Ok(99_u32)
            },
        )
    })
    .unwrap();
    assert_eq!(
        second,
        ReceiptOutcome {
            result: 42,
            replayed: true
        }
    );
    assert_eq!(calls.get(), 1, "replay must not run the closure");

    let conflict = run_in_tx(&store, |tx| {
        with_receipt(
            tx,
            "orch/test",
            "req-1",
            &run_id,
            &json!({ "value": 2 }),
            SafeU64::new(300),
            |_tx| Ok(7_u32),
        )
    })
    .unwrap_err();
    assert_eq!(*conflict.code, ErrorCode::RequestConflict);
    let stored = store
        .get_orch_receipt(&run_id, "orch/test", "req-1")
        .unwrap()
        .unwrap();
    assert_eq!(stored.created_ms, SafeU64::new(100));
    assert_eq!(calls.get(), 1);
}

#[test]
fn stuck_marker_column_migrates_pre_ph05_orch_runs() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE orch_runs (
                id TEXT PRIMARY KEY,
                objective TEXT NOT NULL,
                coordinator_session_id TEXT NOT NULL,
                created_ms INTEGER NOT NULL,
                updated_ms INTEGER NOT NULL
            );
            INSERT INTO orch_runs VALUES ('run_old', 'old', 'sess', 1, 1);",
        )
        .unwrap();
    }
    let store = OrchStore::open_file(&path).unwrap();
    let columns: Vec<String> = store
        .with_conn(|conn| {
            let mut stmt = conn.prepare("PRAGMA table_info(orch_runs)")?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(names)
        })
        .unwrap();
    assert!(columns.iter().any(|column| column == "stuck_reported"));
    assert_eq!(
        store
            .get_orch_run(&OrchRunId::from("run_old"))
            .unwrap()
            .unwrap()
            .objective,
        "old"
    );
}

#[test]
fn escalation_tripped_by_completion_is_delivered_through_run_mailbox() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_mail_escalation");
    let task = seed_task(
        &store,
        &run_id,
        "task_mail_escalation",
        OrchTaskState::Dispatched,
        1,
    );
    let dispatch = seed_dispatch(
        &store,
        &run_id,
        &task.id,
        "disp_mail_escalation",
        None,
        1_000,
    );
    let done = complete_dispatch(
        &store,
        &completion(
            "mail-cb-f1",
            &dispatch.id,
            OrchOutcome::Failed,
            Some("boom"),
        ),
        1,
        SafeU64::new(1_100),
    )
    .unwrap();
    let escalation = done.result.escalation.clone().expect("escalation inserted");
    assert_eq!(escalation.kind, OrchMessageKind::Escalation);
    assert_eq!(escalation.dispatch_id, Some(dispatch.id.clone()));
    assert_eq!(escalation.from, "system");

    let mailbox = run_mailbox(&run_id);
    let batch = receive_batch(&store, &mailbox, None, SafeU64::new(1_200))
        .unwrap()
        .expect("escalation batch");
    assert_eq!(batch.messages.len(), 1);
    assert_eq!(batch.messages[0].id, escalation.id);
    assert_eq!(batch.messages[0].kind, OrchMessageKind::Escalation);
    assert_eq!(batch.messages[0].to, mailbox);
    assert_eq!(batch.messages[0].from, "system");
    // Receiving again returns the same open batch (no duplicate message).
    let again = receive_batch(&store, &mailbox, None, SafeU64::new(1_250))
        .unwrap()
        .expect("same open batch");
    assert_eq!(again.batch_id, batch.batch_id);
    assert_eq!(again.messages.len(), 1);
    assert_eq!(escalations(&store, &run_id).len(), 1);
    // Acknowledging drains the mailbox.
    ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(1_300)).unwrap();
    assert!(
        receive_batch(&store, &mailbox, None, SafeU64::new(1_400))
            .unwrap()
            .is_none()
    );
}

#[test]
fn stuck_message_is_delivered_through_run_mailbox() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_mail_stuck");
    let created = create_orch_tasks(
        &store,
        &run_id,
        &[plan_task("a", &[]), plan_task("b", &["a"])],
        SafeU64::new(3_000),
    )
    .unwrap();
    let [a, _b] = created.as_slice() else {
        panic!("expected 2 tasks");
    };
    transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(3_100)).unwrap();
    let stuck = detect_stuck(&store, &run_id, SafeU64::new(3_200))
        .unwrap()
        .expect("stuck inserted");
    assert_eq!(stuck.kind, OrchMessageKind::Stuck);
    assert_eq!(stuck.dispatch_id, None);
    assert_eq!(stuck.from, "system");

    let mailbox = run_mailbox(&run_id);
    let batch = receive_batch(&store, &mailbox, None, SafeU64::new(3_300))
        .unwrap()
        .expect("stuck batch");
    assert_eq!(batch.messages.len(), 1);
    assert_eq!(batch.messages[0].id, stuck.id);
    assert_eq!(batch.messages[0].kind, OrchMessageKind::Stuck);
    assert_eq!(batch.messages[0].to, mailbox);
    assert_eq!(batch.messages[0].from, "system");
    // Still stuck: no second message, and no extra pending mail.
    ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(3_350)).unwrap();
    assert!(
        detect_stuck(&store, &run_id, SafeU64::new(3_400))
            .unwrap()
            .is_none()
    );
    assert!(
        receive_batch(&store, &mailbox, None, SafeU64::new(3_500))
            .unwrap()
            .is_none()
    );
    assert_eq!(stucks(&store, &run_id).len(), 1);
}
#[test]
fn receipts_are_scoped_by_run_for_the_same_tool_call_id() {
    let (store, _dir) = open_store();
    let r1 = insert_run(&store, "run_a");
    let r2 = insert_run(&store, "run_b");
    let t1 = seed_task(&store, &r1, "task_a", OrchTaskState::Dispatched, 1);
    let t2 = seed_task(&store, &r2, "task_b", OrchTaskState::Dispatched, 1);
    let d1 = seed_dispatch(&store, &r1, &t1.id, "disp_a", None, 3_000);
    let d2 = seed_dispatch(&store, &r2, &t2.id, "disp_b", None, 3_000);
    // Two Runs report done with the same provider tool_call_id.
    let first = complete_dispatch(
        &store,
        &completion("call-0", &d1.id, OrchOutcome::Succeeded, Some("a")),
        3,
        SafeU64::new(4_000),
    )
    .unwrap();
    assert!(!first.replayed);
    let second = complete_dispatch(
        &store,
        &completion("call-0", &d2.id, OrchOutcome::Succeeded, Some("b")),
        3,
        SafeU64::new(4_100),
    )
    .unwrap();
    assert!(
        !second.replayed,
        "same tool_call_id in another Run must be a fresh receipt"
    );
    assert_eq!(second.result.task.state, OrchTaskState::Completed);
    // Replay within the same Run still returns the stored result.
    let replay = complete_dispatch(
        &store,
        &completion("call-0", &d1.id, OrchOutcome::Succeeded, Some("a")),
        3,
        SafeU64::new(4_200),
    )
    .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.result.dispatch.id, d1.id);
    // Different payload for the same key in the same Run conflicts.
    let conflict = complete_dispatch(
        &store,
        &completion("call-0", &d1.id, OrchOutcome::Failed, Some("x")),
        3,
        SafeU64::new(4_300),
    )
    .unwrap_err();
    assert_eq!(*conflict.code, ErrorCode::RequestConflict);
}

#[test]
fn same_ms_retry_keeps_new_dispatch_as_current_by_rowid() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_same_ms");
    let task = seed_task(
        &store,
        &run_id,
        "task_same_ms",
        OrchTaskState::Dispatched,
        1,
    );
    // Old id sorts AFTER any UUID id, so the old (created_ms, id) ordering
    // would pick it as "current" when the retry shares created_ms.
    let old = seed_dispatch(&store, &run_id, &task.id, "disp_zzzz-old", None, 5_000);
    let failed = complete_dispatch(
        &store,
        &completion("fail-old", &old.id, OrchOutcome::Failed, Some("boom")),
        3,
        SafeU64::new(5_000),
    )
    .unwrap();
    assert_eq!(failed.result.dispatch.state, OrchDispatchState::Failed);
    let retried = retry_dispatch(
        &store,
        &retry_request("retry-same-ms", &old.id, None),
        SafeU64::new(5_000),
    )
    .unwrap();
    let new = &retried.result.dispatch;
    assert_eq!(new.created_ms, SafeU64::new(5_000));
    assert!(new.id.as_str() < old.id.as_str());
    let active = activate(&store, new, 5_050);
    let done = complete_dispatch(
        &store,
        &completion("done-new", &active.id, OrchOutcome::Succeeded, Some("ok")),
        3,
        SafeU64::new(5_100),
    )
    .unwrap();
    assert_eq!(done.result.dispatch.state, OrchDispatchState::Completed);
    assert_eq!(done.result.task.state, OrchTaskState::Completed);
}

#[test]
fn stuck_marker_rearms_when_a_new_ready_task_completes() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_rearm");
    let created = create_orch_tasks(
        &store,
        &run_id,
        &[plan_task("a", &[]), plan_task("b", &["a"])],
        SafeU64::new(1_000),
    )
    .unwrap();
    let a = &created[0];
    transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(2_000)).unwrap();
    let first = detect_stuck(&store, &run_id, SafeU64::new(2_100))
        .unwrap()
        .expect("first stuck episode");
    // Coordinator adds a new runnable task C; it runs and completes.
    let added =
        create_orch_tasks(&store, &run_id, &[plan_task("c", &[])], SafeU64::new(3_000)).unwrap();
    assert_eq!(added[0].state, OrchTaskState::Ready);
    transition_task(
        &store,
        &added[0].id,
        OrchTaskState::Dispatched,
        SafeU64::new(3_100),
    )
    .unwrap();
    let d = seed_dispatch(&store, &run_id, &added[0].id, "disp_c", None, 3_100);
    let done = complete_dispatch(
        &store,
        &completion("done-c", &d.id, OrchOutcome::Succeeded, Some("ok")),
        3,
        SafeU64::new(3_200),
    )
    .unwrap();
    let second = done
        .result
        .stuck
        .expect("stuck re-emitted after the Run had runnable work again");
    assert_ne!(second.id, first.id);
    assert_eq!(stucks(&store, &run_id).len(), 2);
    // Unblocking A through transition_task re-arms the marker again.
    transition_task(&store, &a.id, OrchTaskState::Ready, SafeU64::new(3_300)).unwrap();
    transition_task(&store, &a.id, OrchTaskState::Blocked, SafeU64::new(3_400)).unwrap();
    assert!(
        detect_stuck(&store, &run_id, SafeU64::new(3_500))
            .unwrap()
            .is_some()
    );
    assert_eq!(stucks(&store, &run_id).len(), 3);
}
