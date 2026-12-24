use tempfile::TempDir;
use tempfile::tempdir;
use windagent_orchestration_api::{OrchIsolation, OrchRun, OrchTaskState};
use windagent_types::{ErrorCode, SessionId};

use super::*;

const EXPECTED_TASK_EDGES: &[(OrchTaskState, OrchTaskState)] = &[
    (OrchTaskState::Pending, OrchTaskState::Ready),
    (OrchTaskState::Pending, OrchTaskState::Blocked),
    (OrchTaskState::Pending, OrchTaskState::Failed),
    (OrchTaskState::Ready, OrchTaskState::Dispatched),
    (OrchTaskState::Ready, OrchTaskState::Blocked),
    (OrchTaskState::Ready, OrchTaskState::Failed),
    (OrchTaskState::Dispatched, OrchTaskState::Completed),
    (OrchTaskState::Dispatched, OrchTaskState::Ready),
    (OrchTaskState::Dispatched, OrchTaskState::Failed),
    (OrchTaskState::Blocked, OrchTaskState::Ready),
    (OrchTaskState::Blocked, OrchTaskState::Failed),
];
const EXPECTED_DISPATCH_EDGES: &[(OrchDispatchState, OrchDispatchState)] = &[
    (OrchDispatchState::Pending, OrchDispatchState::Dispatched),
    (OrchDispatchState::Pending, OrchDispatchState::Failed),
    (OrchDispatchState::Pending, OrchDispatchState::CircuitBroken),
    (OrchDispatchState::Dispatched, OrchDispatchState::Completed),
    (OrchDispatchState::Dispatched, OrchDispatchState::Failed),
    (
        OrchDispatchState::Dispatched,
        OrchDispatchState::CircuitBroken,
    ),
];
const EXPECTED_WORKER_EDGES: &[(OrchWorkerState, OrchWorkerState)] = &[
    (OrchWorkerState::Starting, OrchWorkerState::Ready),
    (OrchWorkerState::Starting, OrchWorkerState::StartUnknown),
    (OrchWorkerState::Starting, OrchWorkerState::Stopping),
    (OrchWorkerState::Starting, OrchWorkerState::Failed),
    (OrchWorkerState::Starting, OrchWorkerState::Stopped),
    (OrchWorkerState::Starting, OrchWorkerState::Abandoned),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Ready),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Stopping),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Failed),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Stopped),
    (OrchWorkerState::StartUnknown, OrchWorkerState::Abandoned),
    (OrchWorkerState::Ready, OrchWorkerState::StartUnknown),
    (OrchWorkerState::Ready, OrchWorkerState::Succeeded),
    (OrchWorkerState::Ready, OrchWorkerState::Stopping),
    (OrchWorkerState::Ready, OrchWorkerState::Failed),
    (OrchWorkerState::Ready, OrchWorkerState::Abandoned),
    (OrchWorkerState::Stopping, OrchWorkerState::Stopped),
    (OrchWorkerState::Stopping, OrchWorkerState::StopUnknown),
    (OrchWorkerState::Stopping, OrchWorkerState::Ready),
    (OrchWorkerState::Stopping, OrchWorkerState::Failed),
    (OrchWorkerState::Stopping, OrchWorkerState::Abandoned),
    (OrchWorkerState::StopUnknown, OrchWorkerState::Ready),
    (OrchWorkerState::StopUnknown, OrchWorkerState::Stopped),
    (OrchWorkerState::StopUnknown, OrchWorkerState::Failed),
    (OrchWorkerState::StopUnknown, OrchWorkerState::Abandoned),
];
const TASK_STATES: [OrchTaskState; 6] = [
    OrchTaskState::Pending,
    OrchTaskState::Ready,
    OrchTaskState::Dispatched,
    OrchTaskState::Completed,
    OrchTaskState::Failed,
    OrchTaskState::Blocked,
];
const DISPATCH_STATES: [OrchDispatchState; 5] = [
    OrchDispatchState::Pending,
    OrchDispatchState::Dispatched,
    OrchDispatchState::Completed,
    OrchDispatchState::Failed,
    OrchDispatchState::CircuitBroken,
];
const WORKER_STATES: [OrchWorkerState; 9] = [
    OrchWorkerState::Starting,
    OrchWorkerState::Ready,
    OrchWorkerState::StartUnknown,
    OrchWorkerState::Stopping,
    OrchWorkerState::StopUnknown,
    OrchWorkerState::Succeeded,
    OrchWorkerState::Failed,
    OrchWorkerState::Stopped,
    OrchWorkerState::Abandoned,
];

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

fn make_task(run_id: &OrchRunId, id: &str, state: OrchTaskState) -> OrchTask {
    OrchTask {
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
    }
}

fn make_dispatch(
    run_id: &OrchRunId,
    id: &str,
    state: OrchDispatchState,
    worker_state: OrchWorkerState,
) -> OrchDispatch {
    OrchDispatch {
        id: OrchDispatchId::from(id),
        run_id: run_id.clone(),
        task_id: OrchTaskId::from("task_any"),
        retry_of: None,
        state,
        worker: OrchWorker {
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
            session_id: None,
            state: worker_state,
            last_error: None,
        },
        depth: SafeU64::new(0),
        outcome: None,
        summary: None,
        files_modified: Vec::new(),
        changeset_id: None,
        created_ms: SafeU64::new(100),
        updated_ms: SafeU64::new(100),
    }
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

#[test]
fn transition_tables_match_des_orch_002_and_cover_every_pair() {
    assert_eq!(TASK_TRANSITIONS, EXPECTED_TASK_EDGES);
    assert_eq!(DISPATCH_TRANSITIONS, EXPECTED_DISPATCH_EDGES);
    assert_eq!(WORKER_TRANSITIONS, EXPECTED_WORKER_EDGES);
    // Terminal states have no outgoing edge.
    for terminal in [OrchTaskState::Completed, OrchTaskState::Failed] {
        assert!(!TASK_TRANSITIONS.iter().any(|(from, _)| *from == terminal));
    }
    for terminal in [
        OrchDispatchState::Completed,
        OrchDispatchState::Failed,
        OrchDispatchState::CircuitBroken,
    ] {
        assert!(
            !DISPATCH_TRANSITIONS
                .iter()
                .any(|(from, _)| *from == terminal)
        );
    }
    for terminal in [
        OrchWorkerState::Succeeded,
        OrchWorkerState::Failed,
        OrchWorkerState::Stopped,
        OrchWorkerState::Abandoned,
    ] {
        assert!(!WORKER_TRANSITIONS.iter().any(|(from, _)| *from == terminal));
    }

    let (store, _dir) = open_store();
    let now = SafeU64::new(9_999);

    // Every task pair.
    for (from_index, from) in TASK_STATES.into_iter().enumerate() {
        for (to_index, to) in TASK_STATES.into_iter().enumerate() {
            let run_id = insert_run(&store, &format!("run_{from_index}_{to_index}"));
            let initial = make_task(&run_id, &format!("task_{from_index}_{to_index}"), from);
            store.insert_orch_task(&initial).unwrap();
            let result = transition_task(&store, &initial.id, to, now);
            if from == to {
                let outcome = result.expect("same-state is an idempotent no-op");
                assert_eq!(outcome.task, initial);
                assert!(outcome.promoted.is_empty());
                assert_eq!(store.get_orch_task(&initial.id).unwrap(), Some(initial));
            } else if EXPECTED_TASK_EDGES.contains(&(from, to)) {
                let outcome = result.expect("legal edge");
                assert_eq!(outcome.task.state, to);
                assert_eq!(outcome.task.updated_ms, now);
                assert_eq!(store.get_orch_task(&initial.id).unwrap().unwrap().state, to);
            } else {
                let error = result.expect_err("illegal edge");
                assert_eq!(*error.code, ErrorCode::LifecycleConflict);
                assert!(
                    store.get_orch_task(&initial.id).unwrap().unwrap().state == from,
                    "task {from:?} -> {to:?} must leave state unchanged"
                );
            }
        }
    }

    // Every dispatch pair.
    for (from_index, from) in DISPATCH_STATES.into_iter().enumerate() {
        for (to_index, to) in DISPATCH_STATES.into_iter().enumerate() {
            let run_id = insert_run(&store, &format!("run_d_{from_index}_{to_index}"));
            let initial = make_dispatch(
                &run_id,
                &format!("disp_{from_index}_{to_index}"),
                from,
                OrchWorkerState::Ready,
            );
            store.insert_orch_dispatch(&initial).unwrap();
            let result = transition_dispatch(&store, &initial.id, to, now);
            if from == to {
                assert_eq!(result.expect("same-state is an idempotent no-op"), initial);
            } else if EXPECTED_DISPATCH_EDGES.contains(&(from, to)) {
                let updated = result.expect("legal edge");
                assert_eq!(updated.state, to);
                assert_eq!(updated.updated_ms, now);
                assert_eq!(
                    store.get_orch_dispatch(&initial.id).unwrap().unwrap().state,
                    to
                );
            } else {
                let error = result.expect_err("illegal edge");
                assert_eq!(*error.code, ErrorCode::LifecycleConflict);
                assert!(
                    store.get_orch_dispatch(&initial.id).unwrap().unwrap().state == from,
                    "dispatch {from:?} -> {to:?} must leave state unchanged"
                );
            }
        }
    }

    // Every worker pair.
    for (from_index, from) in WORKER_STATES.into_iter().enumerate() {
        for (to_index, to) in WORKER_STATES.into_iter().enumerate() {
            let run_id = insert_run(&store, &format!("run_w_{from_index}_{to_index}"));
            let initial = make_dispatch(
                &run_id,
                &format!("disp_w_{from_index}_{to_index}"),
                OrchDispatchState::Dispatched,
                from,
            );
            store.insert_orch_dispatch(&initial).unwrap();
            let result = transition_worker(&store, &initial.id, to);
            if from == to {
                assert_eq!(
                    result.expect("same-state is an idempotent no-op"),
                    initial.worker
                );
            } else if EXPECTED_WORKER_EDGES.contains(&(from, to)) {
                let updated = result.expect("legal edge");
                assert_eq!(updated.state, to);
                assert_eq!(
                    store.get_orch_worker(&initial.id).unwrap().unwrap().state,
                    to
                );
            } else {
                let error = result.expect_err("illegal edge");
                assert_eq!(*error.code, ErrorCode::LifecycleConflict);
                assert!(
                    store.get_orch_worker(&initial.id).unwrap().unwrap().state == from,
                    "worker {from:?} -> {to:?} must leave state unchanged"
                );
            }
        }
    }
}

#[test]
fn dag_plan_creates_ready_roots_and_pending_children_then_promotes_on_completion() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_dag");
    let now = SafeU64::new(5_000);
    let mut b = plan_task("b", &["a"]);
    b.parent_key = Some("a".to_string());
    let batch = vec![
        plan_task("a", &[]),
        b,
        plan_task("c", &["a"]),
        plan_task("d", &["b", "c"]),
    ];
    let created = create_orch_tasks(&store, &run_id, &batch, now).unwrap();
    assert_eq!(created.len(), 4);
    let [a, b, c, d] = created.as_slice() else {
        panic!("expected 4 created tasks");
    };
    assert_eq!(a.state, OrchTaskState::Ready);
    assert_eq!(b.state, OrchTaskState::Pending);
    assert_eq!(c.state, OrchTaskState::Pending);
    assert_eq!(d.state, OrchTaskState::Pending);
    for task in &created {
        assert_eq!(task.attempt, SafeU64::new(0));
        assert_eq!(task.created_ms, now);
        assert_eq!(task.updated_ms, now);
        assert_eq!(task.run_id, run_id);
    }
    assert!(a.id.as_str().starts_with("task_"));
    assert_eq!(b.parent_id, Some(a.id.clone()));
    assert_eq!(b.deps, vec![a.id.clone()]);
    assert_eq!(c.deps, vec![a.id.clone()]);
    assert_eq!(d.deps, vec![b.id.clone(), c.id.clone()]);

    // A: ready -> dispatched (no promotion), then dispatched -> completed.
    let dispatched = transition_task(
        &store,
        &a.id,
        OrchTaskState::Dispatched,
        SafeU64::new(5_100),
    )
    .unwrap();
    assert_eq!(dispatched.task.state, OrchTaskState::Dispatched);
    assert!(dispatched.promoted.is_empty());
    let completed =
        transition_task(&store, &a.id, OrchTaskState::Completed, SafeU64::new(5_200)).unwrap();
    assert_eq!(completed.task.state, OrchTaskState::Completed);
    // B and C share created_ms, so (created_ms, id) order is id-based.
    let mut promoted_ids: Vec<&str> = completed
        .promoted
        .iter()
        .map(|task| task.id.as_str())
        .collect();
    promoted_ids.sort_unstable();
    let mut expected_ids = vec![b.id.as_str(), c.id.as_str()];
    expected_ids.sort_unstable();
    assert_eq!(promoted_ids, expected_ids);
    assert!(
        completed
            .promoted
            .iter()
            .all(|task| task.state == OrchTaskState::Ready)
    );
    assert_eq!(
        store.get_orch_task(&d.id).unwrap().unwrap().state,
        OrchTaskState::Pending
    );

    // Completing B alone does not satisfy D (still waits for C).
    transition_task(
        &store,
        &b.id,
        OrchTaskState::Dispatched,
        SafeU64::new(5_300),
    )
    .unwrap();
    let b_done =
        transition_task(&store, &b.id, OrchTaskState::Completed, SafeU64::new(5_400)).unwrap();
    assert!(b_done.promoted.is_empty());
    assert_eq!(
        store.get_orch_task(&d.id).unwrap().unwrap().state,
        OrchTaskState::Pending
    );
    // Completing C promotes D.
    transition_task(
        &store,
        &c.id,
        OrchTaskState::Dispatched,
        SafeU64::new(5_500),
    )
    .unwrap();
    let c_done =
        transition_task(&store, &c.id, OrchTaskState::Completed, SafeU64::new(5_600)).unwrap();
    assert_eq!(
        c_done
            .promoted
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        vec![d.id.as_str()]
    );
    assert_eq!(
        store.get_orch_task(&d.id).unwrap().unwrap().state,
        OrchTaskState::Ready
    );

    // Repeating the same completion is an idempotent no-op.
    let again =
        transition_task(&store, &c.id, OrchTaskState::Completed, SafeU64::new(5_700)).unwrap();
    assert!(again.promoted.is_empty());
    assert_eq!(again.task.updated_ms, SafeU64::new(5_600));
}

#[test]
fn plan_batch_rejects_cycle_unknown_dep_self_and_duplicates_without_writing() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_invalid");
    let now = SafeU64::new(6_000);
    let existing = create_orch_tasks(&store, &run_id, &[plan_task("x", &[])], now).unwrap();
    assert_eq!(existing.len(), 1);

    let cases: Vec<(Vec<NewOrchTask>, &str)> = vec![
        (
            vec![plan_task("a", &["b"]), plan_task("b", &["a"])],
            "cycle",
        ),
        (vec![plan_task("self", &["self"])], "itself"),
        (vec![plan_task("u", &["ghost"])], "ghost"),
        (
            vec![plan_task("dup", &[]), plan_task("dup", &[])],
            "duplicate",
        ),
        (
            vec![NewOrchTask {
                key: "Bad Key".to_string(),
                title: "t".to_string(),
                spec: "s".to_string(),
                deps: Vec::new(),
                parent_key: None,
            }],
            "invalid task key",
        ),
        (
            vec![NewOrchTask {
                parent_key: Some("nope".to_string()),
                ..plan_task("orphan", &[])
            }],
            "parent_key",
        ),
        (
            vec![plan_task("ok", &[]), plan_task("bad", &["ghost"])],
            "ghost",
        ),
    ];
    for (batch, expected_fragment) in &cases {
        let error = create_orch_tasks(&store, &run_id, batch, now).expect_err("batch rejected");
        assert_eq!(*error.code, ErrorCode::InvalidParams, "{error:?}");
        assert!(
            error.message.contains(expected_fragment),
            "expected {expected_fragment:?} in {:?}",
            error.message
        );
        assert_eq!(
            store.list_orch_tasks(&run_id, None).unwrap().len(),
            1,
            "rejected batch must write nothing"
        );
    }

    // Three-node cycle pointing forward and backward.
    let error = create_orch_tasks(
        &store,
        &run_id,
        &[
            plan_task("n1", &["n2"]),
            plan_task("n2", &["n3"]),
            plan_task("n3", &["n1"]),
        ],
        now,
    )
    .unwrap_err();
    assert_eq!(*error.code, ErrorCode::InvalidParams);
    assert!(error.message.contains("cycle"));

    // Empty batch and missing run.
    let error = create_orch_tasks(&store, &run_id, &[], now).unwrap_err();
    assert_eq!(*error.code, ErrorCode::InvalidParams);
    let error = create_orch_tasks(
        &store,
        &OrchRunId::from("run_missing"),
        &[plan_task("x", &[])],
        now,
    )
    .unwrap_err();
    assert_eq!(*error.code, ErrorCode::NotFound);
}

#[test]
fn plan_batch_can_depend_on_existing_run_tasks_across_batches() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_cross");
    let now = SafeU64::new(7_000);
    let first = create_orch_tasks(
        &store,
        &run_id,
        &[plan_task("a", &[]), plan_task("b", &["a"])],
        now,
    )
    .unwrap();
    let [a, b] = first.as_slice() else {
        panic!("expected 2 tasks");
    };
    assert_eq!(a.state, OrchTaskState::Ready);
    assert_eq!(b.state, OrchTaskState::Pending);

    // Completing A promotes B; B is still not completed.
    transition_task(&store, &a.id, OrchTaskState::Dispatched, now).unwrap();
    let done = transition_task(&store, &a.id, OrchTaskState::Completed, now).unwrap();
    assert_eq!(
        done.promoted
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        vec![b.id.as_str()]
    );

    // New batch references existing task ids from the previous batch.
    let second = create_orch_tasks(
        &store,
        &run_id,
        &[
            plan_task("c", &[b.id.as_str()]),
            plan_task("d", &[a.id.as_str()]),
        ],
        SafeU64::new(7_100),
    )
    .unwrap();
    let [c, d] = second.as_slice() else {
        panic!("expected 2 tasks");
    };
    assert_eq!(c.state, OrchTaskState::Pending, "B is only ready");
    assert_eq!(d.state, OrchTaskState::Ready, "A is completed");
    assert_eq!(c.deps, vec![b.id.clone()]);
    assert_eq!(d.deps, vec![a.id.clone()]);

    // Completing B promotes C from the later batch.
    transition_task(&store, &b.id, OrchTaskState::Dispatched, now).unwrap();
    let b_done = transition_task(&store, &b.id, OrchTaskState::Completed, now).unwrap();
    assert_eq!(
        b_done
            .promoted
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        vec![c.id.as_str()]
    );
}

#[test]
fn identical_updates_are_idempotent() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_idem");
    let task = make_task(&run_id, "task_idem", OrchTaskState::Ready);
    store.insert_orch_task(&task).unwrap();
    let first = transition_task(
        &store,
        &task.id,
        OrchTaskState::Dispatched,
        SafeU64::new(2_000),
    )
    .unwrap();
    let second = transition_task(
        &store,
        &task.id,
        OrchTaskState::Dispatched,
        SafeU64::new(2_001),
    )
    .unwrap();
    assert_eq!(first, second);
    assert_eq!(first.task.updated_ms, SafeU64::new(2_000));
    assert_eq!(
        store.get_orch_task(&task.id).unwrap().unwrap().updated_ms,
        SafeU64::new(2_000)
    );

    let dispatch = make_dispatch(
        &run_id,
        "disp_idem",
        OrchDispatchState::Pending,
        OrchWorkerState::Starting,
    );
    store.insert_orch_dispatch(&dispatch).unwrap();
    let first = transition_dispatch(
        &store,
        &dispatch.id,
        OrchDispatchState::Dispatched,
        SafeU64::new(3_000),
    )
    .unwrap();
    let second = transition_dispatch(
        &store,
        &dispatch.id,
        OrchDispatchState::Dispatched,
        SafeU64::new(3_001),
    )
    .unwrap();
    assert_eq!(first, second);
    assert_eq!(first.updated_ms, SafeU64::new(3_000));

    let first = transition_worker(&store, &dispatch.id, OrchWorkerState::Ready).unwrap();
    let second = transition_worker(&store, &dispatch.id, OrchWorkerState::Ready).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.state, OrchWorkerState::Ready);

    // Terminal no-op keeps the record unchanged.
    let completed = make_task(&run_id, "task_done", OrchTaskState::Completed);
    store.insert_orch_task(&completed).unwrap();
    let same = transition_task(
        &store,
        &completed.id,
        OrchTaskState::Completed,
        SafeU64::new(4_000),
    )
    .unwrap();
    assert_eq!(same.task, completed);

    // Two concurrent identical updates: both succeed, one writes.
    let concurrent = make_task(&run_id, "task_concurrent", OrchTaskState::Ready);
    store.insert_orch_task(&concurrent).unwrap();
    let (left, right) = std::thread::scope(|scope| {
        let left = scope.spawn(|| {
            transition_task(
                &store,
                &concurrent.id,
                OrchTaskState::Dispatched,
                SafeU64::new(8_000),
            )
        });
        let right = scope.spawn(|| {
            transition_task(
                &store,
                &concurrent.id,
                OrchTaskState::Dispatched,
                SafeU64::new(8_001),
            )
        });
        (left.join().unwrap(), right.join().unwrap())
    });
    let left = left.expect("first concurrent update");
    let right = right.expect("second concurrent update");
    assert_eq!(left.task.state, OrchTaskState::Dispatched);
    assert_eq!(right.task.state, OrchTaskState::Dispatched);
    let stored = store.get_orch_task(&concurrent.id).unwrap().unwrap();
    assert_eq!(stored.state, OrchTaskState::Dispatched);
    assert!(stored.updated_ms == SafeU64::new(8_000) || stored.updated_ms == SafeU64::new(8_001));
}

#[test]
fn transition_missing_rows_return_not_found() {
    let (store, _dir) = open_store();
    let error = transition_task(
        &store,
        &OrchTaskId::from("task_missing"),
        OrchTaskState::Ready,
        SafeU64::new(1),
    )
    .unwrap_err();
    assert_eq!(*error.code, ErrorCode::NotFound);
    let error = transition_dispatch(
        &store,
        &OrchDispatchId::from("disp_missing"),
        OrchDispatchState::Dispatched,
        SafeU64::new(1),
    )
    .unwrap_err();
    assert_eq!(*error.code, ErrorCode::NotFound);
    let error = transition_worker(
        &store,
        &OrchDispatchId::from("disp_missing"),
        OrchWorkerState::Ready,
    )
    .unwrap_err();
    assert_eq!(*error.code, ErrorCode::NotFound);
}

#[test]
fn dependency_graph_validation_keeps_the_company_earlier_rule() {
    let existing: HashSet<String> = ["task_existing".to_string()].into_iter().collect();
    let keys = ["a".to_string(), "b".to_string()];
    let ok = [Vec::new(), vec!["a".to_string()]];
    assert!(
        validate_dependency_graph(&keys, &ok, &HashSet::new(), DependencyOrder::EarlierOnly)
            .is_ok()
    );
    let forward = [vec!["b".to_string()], Vec::new()];
    let error = validate_dependency_graph(
        &keys,
        &forward,
        &HashSet::new(),
        DependencyOrder::EarlierOnly,
    )
    .unwrap_err();
    assert!(error.contains("later or self"));
    assert!(
        validate_dependency_graph(&keys, &forward, &existing, DependencyOrder::AnyAcyclic).is_ok()
    );
    let cycle = [vec!["b".to_string()], vec!["a".to_string()]];
    let error = validate_dependency_graph(&keys, &cycle, &existing, DependencyOrder::AnyAcyclic)
        .unwrap_err();
    assert!(error.contains("cycle"));
    let external = [vec!["task_existing".to_string()]];
    let external_keys = ["a".to_string()];
    assert!(
        validate_dependency_graph(
            &external_keys,
            &external,
            &existing,
            DependencyOrder::AnyAcyclic
        )
        .is_ok()
    );
    assert!(
        validate_dependency_graph(
            &external_keys,
            &external,
            &existing,
            DependencyOrder::EarlierOnly
        )
        .unwrap_err()
        .contains("unknown key")
    );
}
