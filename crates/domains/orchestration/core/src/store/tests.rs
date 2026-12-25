use tempfile::tempdir;
use windagent_orchestration_api::{
    OrchDispatchState, OrchGateState, OrchIsolation, OrchMessageKind, OrchWorkerState,
};
use windagent_types::{ModelId, ModelRef, ProviderId};

use super::*;
use crate::OrchStore;

fn open_store() -> (OrchStore, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let store = OrchStore::open_file(&dir.path().join("scheduler.sqlite")).unwrap();
    (store, dir)
}

fn model() -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from("openrouter"),
        model_id: ModelId::from("flint"),
    }
}

fn sample_run() -> OrchRun {
    OrchRun {
        id: OrchRunId::from("run_1"),
        objective: "Ship orchestration".to_string(),
        coordinator_session_id: SessionId::from("sess-coord"),
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    }
}

fn sample_worker() -> OrchWorker {
    OrchWorker {
        agent: "acp:opencode".to_string(),
        model_ref: Some(model()),
        effort: Some("high".to_string()),
        kind: None,
        isolation: OrchIsolation::Worktree,
        worktree_id: Some("wt-1".to_string()),
        session_id: Some(SessionId::from("sess-worker")),
        state: OrchWorkerState::Ready,
        last_error: Some("none".to_string()),
    }
}

fn sample_task() -> OrchTask {
    OrchTask {
        id: OrchTaskId::from("task_1"),
        run_id: OrchRunId::from("run_1"),
        kind: Default::default(),
        parent_id: Some(OrchTaskId::from("task_0")),
        title: "Add protocol types".to_string(),
        spec: "Define the orchestration contract".to_string(),
        deps: vec![OrchTaskId::from("task_0"), OrchTaskId::from("task_2")],
        state: OrchTaskState::Ready,
        result: Some("done".to_string()),
        note: Some("working".to_string()),
        attempt: SafeU64::new(2),
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    }
}

fn sample_dispatch() -> OrchDispatch {
    OrchDispatch {
        id: OrchDispatchId::from("disp_1"),
        run_id: OrchRunId::from("run_1"),
        task_id: OrchTaskId::from("task_1"),
        retry_of: Some(OrchDispatchId::from("disp_0")),
        state: OrchDispatchState::Dispatched,
        worker: sample_worker(),
        depth: SafeU64::new(1),
        outcome: Some(OrchOutcome::Succeeded),
        summary: Some("all tests pass".to_string()),
        files_modified: vec!["crates/example-contract/src/methods/orchestration.rs".to_string()],
        changeset_id: Some(ChangeSetId::from("cs-1")),
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    }
}

fn sample_message() -> OrchMessage {
    OrchMessage {
        id: OrchMessageId::from("msg_1"),
        run_id: OrchRunId::from("run_1"),
        dispatch_id: Some(OrchDispatchId::from("disp_1")),
        kind: OrchMessageKind::WorkerDone,
        r#from: "agent:internal".to_string(),
        to: "run:run_1".to_string(),
        subject: "Task done".to_string(),
        body: "Finished task_1".to_string(),
        thread_id: Some("thread-1".to_string()),
        created_ms: SafeU64::new(1_700_000_000_000),
        delivered_ms: Some(SafeU64::new(1_700_000_000_500)),
        acknowledged_ms: Some(SafeU64::new(1_700_000_000_800)),
    }
}

fn sample_gate() -> OrchGate {
    OrchGate {
        id: OrchGateId::from("gate_1"),
        run_id: OrchRunId::from("run_1"),
        task_id: OrchTaskId::from("task_1"),
        question: "Which branch?".to_string(),
        options: vec!["main".to_string(), "feature".to_string()],
        state: OrchGateState::Resolved,
        resolution: Some("main".to_string()),
        created_ms: SafeU64::new(1_700_000_000_000),
        resolved_ms: Some(SafeU64::new(1_700_000_001_000)),
    }
}

fn sample_delivery() -> OrchDeliveryRow {
    OrchDeliveryRow {
        batch_id: "batch_1".to_string(),
        message_id: OrchMessageId::from("msg_1"),
        mailbox: "run:run_1".to_string(),
        delivered_ms: SafeU64::new(1_700_000_000_500),
        acknowledged_ms: None,
    }
}

fn sample_receipt() -> OrchReceipt {
    OrchReceipt {
        method: "orch/worker.stop".to_string(),
        request_id: "req-1".to_string(),
        run_id: OrchRunId::from("run_1"),
        payload_hash: "a".repeat(64),
        result_json: r#"{"dispatch":{"id":"disp_1"}}"#.to_string(),
        created_ms: SafeU64::new(1_700_000_000_000),
    }
}

#[test]
fn check_constraints_reject_unknown_states() {
    let (store, _dir) = open_store();
    for sql in [
        "INSERT INTO orch_tasks (id, run_id, title, spec, state, attempt, created_ms, updated_ms) \
         VALUES ('task_x','run_x','t','s','bogus',0,1,1)",
        "INSERT INTO orch_dispatches (id, run_id, task_id, state, depth, files_modified, \
         created_ms, updated_ms) VALUES ('disp_x','run_x','task_x','bogus',0,'[]',1,1)",
        "INSERT INTO orch_dispatches (id, run_id, task_id, state, depth, outcome, \
         files_modified, created_ms, updated_ms) \
         VALUES ('disp_x','run_x','task_x','pending',0,'bogus','[]',1,1)",
        "INSERT INTO orch_workers (dispatch_id, run_id, agent, isolation, state) \
         VALUES ('disp_x','run_x','internal','shared','bogus')",
        "INSERT INTO orch_workers (dispatch_id, run_id, agent, isolation, state) \
         VALUES ('disp_x','run_x','internal','bogus','ready')",
        "INSERT INTO orch_gates (id, run_id, task_id, question, options, state, created_ms) \
         VALUES ('gate_x','run_x','task_x','q','[]','bogus',1)",
        "INSERT INTO orch_messages (id, run_id, kind, from_agent, to_target, subject, body, \
         created_ms) VALUES ('msg_x','run_x','bogus','coordinator','run:run_x','s','b',1)",
    ] {
        let result = store.with_conn(|conn| {
            conn.execute(sql, [])?;
            Ok(())
        });
        assert!(result.is_err(), "CHECK must reject: {sql}");
    }
}

#[test]
fn every_documented_state_is_accepted_by_check_constraints() {
    let (store, _dir) = open_store();
    store.insert_orch_run(&sample_run()).unwrap();
    for (index, state) in [
        OrchTaskState::Pending,
        OrchTaskState::Ready,
        OrchTaskState::Dispatched,
        OrchTaskState::Completed,
        OrchTaskState::Failed,
        OrchTaskState::Blocked,
    ]
    .into_iter()
    .enumerate()
    {
        let mut task = sample_task();
        task.id = OrchTaskId::from(format!("task_state_{index}"));
        task.state = state;
        store.insert_orch_task(&task).unwrap();
        assert_eq!(store.get_orch_task(&task.id).unwrap().unwrap().state, state);
    }
    for (index, state) in [
        OrchDispatchState::Pending,
        OrchDispatchState::Dispatched,
        OrchDispatchState::Completed,
        OrchDispatchState::Failed,
        OrchDispatchState::CircuitBroken,
    ]
    .into_iter()
    .enumerate()
    {
        for (outcome_index, outcome) in [OrchOutcome::Succeeded, OrchOutcome::Failed]
            .into_iter()
            .enumerate()
        {
            let mut dispatch = sample_dispatch();
            dispatch.id = OrchDispatchId::from(format!("disp_state_{index}_{outcome_index}"));
            dispatch.state = state;
            dispatch.outcome = Some(outcome);
            store.insert_orch_dispatch(&dispatch).unwrap();
            let stored = store.get_orch_dispatch(&dispatch.id).unwrap().unwrap();
            assert_eq!(stored.state, state);
            assert_eq!(stored.outcome, Some(outcome));
        }
    }
    for (index, state) in [
        OrchWorkerState::Starting,
        OrchWorkerState::Ready,
        OrchWorkerState::StartUnknown,
        OrchWorkerState::Stopping,
        OrchWorkerState::StopUnknown,
        OrchWorkerState::Succeeded,
        OrchWorkerState::Failed,
        OrchWorkerState::Stopped,
        OrchWorkerState::Abandoned,
    ]
    .into_iter()
    .enumerate()
    {
        for (isolation_index, isolation) in [OrchIsolation::Shared, OrchIsolation::Worktree]
            .into_iter()
            .enumerate()
        {
            let mut dispatch = sample_dispatch();
            dispatch.id = OrchDispatchId::from(format!("disp_worker_{index}_{isolation_index}"));
            dispatch.worker.state = state;
            dispatch.worker.isolation = isolation;
            store.insert_orch_dispatch(&dispatch).unwrap();
            let stored = store.get_orch_worker(&dispatch.id).unwrap().unwrap();
            assert_eq!(stored.state, state);
            assert_eq!(stored.isolation, isolation);
        }
    }
    for (index, kind) in [
        OrchMessageKind::WorkerDone,
        OrchMessageKind::Question,
        OrchMessageKind::Answer,
        OrchMessageKind::Escalation,
        OrchMessageKind::Status,
        OrchMessageKind::Gate,
        OrchMessageKind::Stuck,
        OrchMessageKind::Approval,
    ]
    .into_iter()
    .enumerate()
    {
        let mut message = sample_message();
        message.id = OrchMessageId::from(format!("msg_kind_{index}"));
        message.kind = kind;
        store.insert_orch_message(&message).unwrap();
        assert_eq!(
            store.get_orch_message(&message.id).unwrap().unwrap().kind,
            kind
        );
    }
    for (index, state) in [
        OrchGateState::Pending,
        OrchGateState::Resolved,
        OrchGateState::Timeout,
    ]
    .into_iter()
    .enumerate()
    {
        let mut gate = sample_gate();
        gate.id = OrchGateId::from(format!("gate_state_{index}"));
        gate.state = state;
        store.insert_orch_gate(&gate).unwrap();
        assert_eq!(store.get_orch_gate(&gate.id).unwrap().unwrap().state, state);
    }
}

#[test]
fn orch_runs_round_trip_and_list_in_creation_order() {
    let (store, _dir) = open_store();
    let run = sample_run();
    store.insert_orch_run(&run).unwrap();
    assert_eq!(store.get_orch_run(&run.id).unwrap(), Some(run.clone()));

    let mut later = sample_run();
    later.id = OrchRunId::from("run_2");
    later.objective = "Second".to_string();
    later.created_ms = SafeU64::new(1_700_000_002_000);
    store.insert_orch_run(&later).unwrap();

    let mut earlier = sample_run();
    earlier.id = OrchRunId::from("run_0");
    earlier.created_ms = SafeU64::new(1_699_999_999_000);
    store.insert_orch_run(&earlier).unwrap();

    let runs = store.list_orch_runs().unwrap();
    assert_eq!(
        runs.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
        vec!["run_0", "run_1", "run_2"]
    );
    assert_eq!(runs[1], run);
    assert_eq!(
        store.get_orch_run(&OrchRunId::from("run_missing")).unwrap(),
        None
    );
}

#[test]
fn orch_tasks_round_trip_with_deps_and_filter_by_run_and_state() {
    let (store, _dir) = open_store();
    let task = sample_task();
    store.insert_orch_task(&task).unwrap();
    assert_eq!(store.get_orch_task(&task.id).unwrap(), Some(task.clone()));

    // Minimal task: every optional column NULL and no deps.
    let minimal = OrchTask {
        id: OrchTaskId::from("task_min"),
        run_id: OrchRunId::from("run_1"),
        kind: Default::default(),
        parent_id: None,
        title: "Minimal".to_string(),
        spec: "No optional fields".to_string(),
        deps: Vec::new(),
        state: OrchTaskState::Pending,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(1_700_000_000_100),
        updated_ms: SafeU64::new(1_700_000_000_200),
    };
    store.insert_orch_task(&minimal).unwrap();
    assert_eq!(store.get_orch_task(&minimal.id).unwrap(), Some(minimal));

    let mut other_run = task.clone();
    other_run.id = OrchTaskId::from("task_other");
    other_run.run_id = OrchRunId::from("run_2");
    other_run.state = OrchTaskState::Completed;
    store.insert_orch_task(&other_run).unwrap();

    let all = store
        .list_orch_tasks(&OrchRunId::from("run_1"), None)
        .unwrap();
    assert_eq!(
        all.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
        vec!["task_1", "task_min"]
    );
    assert_eq!(all[0], task);
    let ready = store
        .list_orch_tasks(&OrchRunId::from("run_1"), Some(OrchTaskState::Ready))
        .unwrap();
    assert_eq!(
        ready
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["task_1"]
    );
    let pending = store
        .list_orch_tasks(&OrchRunId::from("run_1"), Some(OrchTaskState::Pending))
        .unwrap();
    assert_eq!(
        pending
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["task_min"]
    );
    assert!(
        store
            .list_orch_tasks(&OrchRunId::from("run_1"), Some(OrchTaskState::Failed))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn orch_dispatches_and_workers_round_trip() {
    let (store, _dir) = open_store();
    let dispatch = sample_dispatch();
    store.insert_orch_dispatch(&dispatch).unwrap();
    assert_eq!(
        store.get_orch_dispatch(&dispatch.id).unwrap(),
        Some(dispatch.clone())
    );
    assert_eq!(
        store.get_orch_worker(&dispatch.id).unwrap(),
        Some(dispatch.worker.clone())
    );

    // Minimal dispatch: every optional column NULL.
    let minimal = OrchDispatch {
        id: OrchDispatchId::from("disp_min"),
        run_id: OrchRunId::from("run_1"),
        task_id: OrchTaskId::from("task_1"),
        retry_of: None,
        state: OrchDispatchState::Pending,
        worker: OrchWorker {
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
            session_id: None,
            state: OrchWorkerState::Starting,
            last_error: None,
        },
        depth: SafeU64::new(0),
        outcome: None,
        summary: None,
        files_modified: Vec::new(),
        changeset_id: None,
        created_ms: SafeU64::new(1_700_000_000_100),
        updated_ms: SafeU64::new(1_700_000_000_200),
    };
    store.insert_orch_dispatch(&minimal).unwrap();
    assert_eq!(
        store.get_orch_dispatch(&minimal.id).unwrap(),
        Some(minimal.clone())
    );
    assert_eq!(
        store.get_orch_worker(&minimal.id).unwrap(),
        Some(minimal.worker)
    );

    let mut other_run = dispatch.clone();
    other_run.id = OrchDispatchId::from("disp_other");
    other_run.run_id = OrchRunId::from("run_2");
    store.insert_orch_dispatch(&other_run).unwrap();

    let dispatches = store
        .list_orch_dispatches(&OrchRunId::from("run_1"))
        .unwrap();
    assert_eq!(
        dispatches
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["disp_1", "disp_min"]
    );
    assert_eq!(dispatches[0], dispatch);
    assert_eq!(
        store
            .get_orch_dispatch(&OrchDispatchId::from("disp_missing"))
            .unwrap(),
        None
    );
}

#[test]
fn orch_messages_round_trip_in_fifo_order_and_filter_unread() {
    let (store, _dir) = open_store();
    let message = sample_message();
    store.insert_orch_message(&message).unwrap();
    assert_eq!(
        store.get_orch_message(&message.id).unwrap(),
        Some(message.clone())
    );

    let minimal = OrchMessage {
        id: OrchMessageId::from("msg_min"),
        run_id: OrchRunId::from("run_1"),
        dispatch_id: None,
        kind: OrchMessageKind::Question,
        r#from: "agent:internal".to_string(),
        to: "run:run_1".to_string(),
        subject: "Need input".to_string(),
        body: "Which branch?".to_string(),
        thread_id: None,
        created_ms: SafeU64::new(1_700_000_000_000),
        delivered_ms: None,
        acknowledged_ms: None,
    };
    store.insert_orch_message(&minimal).unwrap();
    assert_eq!(
        store.get_orch_message(&minimal.id).unwrap(),
        Some(minimal.clone())
    );

    // FIFO by insertion order (rowid), even when created_ms ties.
    let mut acked = sample_message();
    acked.id = OrchMessageId::from("msg_0");
    acked.delivered_ms = Some(SafeU64::new(1_700_000_000_500));
    acked.acknowledged_ms = Some(SafeU64::new(1_700_000_000_800));
    store.insert_orch_message(&acked).unwrap();
    let mut later = sample_message();
    later.id = OrchMessageId::from("msg_later");
    later.created_ms = SafeU64::new(1_700_000_002_000);
    later.delivered_ms = None;
    later.acknowledged_ms = None;
    store.insert_orch_message(&later).unwrap();

    let all = store
        .list_orch_messages(&OrchRunId::from("run_1"), false)
        .unwrap();
    assert_eq!(
        all.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
        vec!["msg_1", "msg_min", "msg_0", "msg_later"]
    );
    assert_eq!(all[0], message);

    // Unread = not delivered or not acknowledged.
    let unread = store
        .list_orch_messages(&OrchRunId::from("run_1"), true)
        .unwrap();
    assert_eq!(
        unread
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["msg_min", "msg_later"]
    );
    let mut delivered_unacked = sample_message();
    delivered_unacked.id = OrchMessageId::from("msg_unacked");
    delivered_unacked.acknowledged_ms = None;
    store.insert_orch_message(&delivered_unacked).unwrap();
    let unread = store
        .list_orch_messages(&OrchRunId::from("run_1"), true)
        .unwrap();
    assert!(unread.iter().any(|item| item.id.as_str() == "msg_unacked"));
    assert!(!unread.iter().any(|item| item.id.as_str() == "msg_1"));
}

#[test]
fn orch_deliveries_round_trip_and_list_by_mailbox() {
    let (store, _dir) = open_store();
    let delivery = sample_delivery();
    store.insert_orch_delivery(&delivery).unwrap();
    assert_eq!(
        store.list_orch_deliveries("run:run_1").unwrap(),
        vec![delivery.clone()]
    );

    let mut acked = OrchDeliveryRow {
        batch_id: "batch_2".to_string(),
        message_id: OrchMessageId::from("msg_2"),
        mailbox: "run:run_1".to_string(),
        delivered_ms: SafeU64::new(1_700_000_000_600),
        acknowledged_ms: Some(SafeU64::new(1_700_000_000_900)),
    };
    store.insert_orch_delivery(&acked).unwrap();
    let other_box = OrchDeliveryRow {
        batch_id: "batch_1".to_string(),
        message_id: OrchMessageId::from("msg_3"),
        mailbox: "dispatch:disp_1".to_string(),
        delivered_ms: SafeU64::new(1_700_000_000_400),
        acknowledged_ms: None,
    };
    store.insert_orch_delivery(&other_box).unwrap();

    let run_box = store.list_orch_deliveries("run:run_1").unwrap();
    assert_eq!(run_box.len(), 2);
    assert_eq!(run_box[0], delivery);
    assert_eq!(run_box[1].acknowledged_ms, acked.acknowledged_ms);
    let dispatch_box = store.list_orch_deliveries("dispatch:disp_1").unwrap();
    assert_eq!(dispatch_box, vec![other_box]);

    acked.acknowledged_ms = None;
    store.insert_orch_delivery(&acked).unwrap_err();
}

#[test]
fn orch_gates_round_trip() {
    let (store, _dir) = open_store();
    let gate = sample_gate();
    store.insert_orch_gate(&gate).unwrap();
    assert_eq!(store.get_orch_gate(&gate.id).unwrap(), Some(gate.clone()));

    let minimal = OrchGate {
        id: OrchGateId::from("gate_min"),
        run_id: OrchRunId::from("run_1"),
        task_id: OrchTaskId::from("task_1"),
        question: "Proceed?".to_string(),
        options: Vec::new(),
        state: OrchGateState::Pending,
        resolution: None,
        created_ms: SafeU64::new(1_700_000_000_500),
        resolved_ms: None,
    };
    store.insert_orch_gate(&minimal).unwrap();
    assert_eq!(
        store.get_orch_gate(&minimal.id).unwrap(),
        Some(minimal.clone())
    );

    let mut other_run = gate.clone();
    other_run.id = OrchGateId::from("gate_other");
    other_run.run_id = OrchRunId::from("run_2");
    store.insert_orch_gate(&other_run).unwrap();

    let gates = store.list_orch_gates(&OrchRunId::from("run_1")).unwrap();
    assert_eq!(
        gates
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["gate_1", "gate_min"]
    );
    assert_eq!(gates[0], gate);
}

#[test]
fn orch_receipts_round_trip_by_key_and_by_run() {
    let (store, _dir) = open_store();
    let receipt = sample_receipt();
    store.insert_orch_receipt(&receipt).unwrap();
    assert_eq!(
        store
            .get_orch_receipt(&receipt.run_id, "orch/worker.stop", "req-1")
            .unwrap(),
        Some(receipt.clone())
    );
    assert_eq!(
        store
            .get_orch_receipt(&receipt.run_id, "orch/worker.stop", "req-2")
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .get_orch_receipt(&receipt.run_id, "orch/worker.retry", "req-1")
            .unwrap(),
        None
    );

    let other = OrchReceipt {
        method: "orch/worker.retry".to_string(),
        request_id: "req-1".to_string(),
        run_id: OrchRunId::from("run_2"),
        payload_hash: "b".repeat(64),
        result_json: "{}".to_string(),
        created_ms: SafeU64::new(1_700_000_000_100),
    };
    store.insert_orch_receipt(&other).unwrap();
    // FIX-3: the receipt key is scoped by Run, so the same (method,
    // request_id) in another Run is a distinct receipt.
    let same_key_other_run = OrchReceipt {
        method: "orch/worker.stop".to_string(),
        request_id: "req-1".to_string(),
        run_id: OrchRunId::from("run_2"),
        payload_hash: "c".repeat(64),
        result_json: "{}".to_string(),
        created_ms: SafeU64::new(1_700_000_000_200),
    };
    store.insert_orch_receipt(&same_key_other_run).unwrap();
    // A duplicate within the same Run is still rejected by the primary key.
    let duplicate = OrchReceipt {
        payload_hash: "d".repeat(64),
        ..same_key_other_run.clone()
    };
    store.insert_orch_receipt(&duplicate).unwrap_err();

    assert_eq!(
        store.list_orch_receipts(&OrchRunId::from("run_1")).unwrap(),
        vec![receipt]
    );
    assert_eq!(
        store.list_orch_receipts(&OrchRunId::from("run_2")).unwrap(),
        vec![other, same_key_other_run]
    );
}

#[test]
fn id_generators_use_documented_prefixes_and_are_unique() {
    assert!(new_orch_run_id().as_str().starts_with("run_"));
    assert!(new_orch_task_id().as_str().starts_with("task_"));
    assert!(new_orch_dispatch_id().as_str().starts_with("disp_"));
    assert!(new_orch_message_id().as_str().starts_with("msg_"));
    assert!(new_orch_gate_id().as_str().starts_with("gate_"));

    assert_ne!(new_orch_run_id(), new_orch_run_id());
    assert_ne!(new_orch_task_id(), new_orch_task_id());
    assert_ne!(new_orch_dispatch_id(), new_orch_dispatch_id());
    assert_ne!(new_orch_message_id(), new_orch_message_id());
    assert_ne!(new_orch_gate_id(), new_orch_gate_id());
}

#[test]
fn recover_company_review_claims_resets_only_company_deciding_rows() {
    let (store, _dir) = open_store();
    store
        .with_conn(|conn| {
            for (id, kind, state) in [
                ("appr_company", "company_review", "deciding"),
                ("appr_worker", "worker", "deciding"),
            ] {
                conn.execute(
                    "INSERT INTO orch_approvals (id, kind, run_id, task_id, dispatch_id, \
                     session_id, workspace_id, message_id, schedule_id, action_key, tool, \
                     category, reason, details, action_summary, scope, scope_reason, \
                     judge_request_json, state, decide_token, decided_by, decision_reason, \
                     judge_json, created_ms, decided_ms, consumed_ms, review_of, requested_by) \
                     VALUES (?1, ?2, 'run-1', NULL, NULL, NULL, NULL, NULL, NULL, ?3, \
                     'company_review', 'external_agent', 'r', 'd', 'r', 'human_only', NULL, \
                     NULL, ?4, 'dec_tok', 'human', NULL, NULL, 1, 2, NULL, NULL, NULL)",
                    params![id, kind, format!("key-{id}"), state],
                )?;
            }
            Ok(())
        })
        .unwrap();
    let recovered = store.with_conn(recover_company_review_claims).unwrap();
    assert_eq!(recovered, 1);
    let company = store
        .with_conn(|conn| fetch_company_review_approval_by_action_key(conn, "key-appr_company"))
        .unwrap()
        .unwrap();
    assert_eq!(company.state, "pending");
    assert!(company.decide_token.is_none());
    assert!(company.decided_by.is_none());
    assert!(company.decided_ms.is_none());
    let worker = store
        .with_conn(|conn| fetch_orch_approval(conn, "appr_worker"))
        .unwrap()
        .unwrap();
    assert_eq!(worker.state, "deciding");
    assert_eq!(worker.decide_token.as_deref(), Some("dec_tok"));
}

#[test]
fn opening_an_existing_db_is_idempotent_with_orch_rows() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite");
    let (run, task, dispatch, message, gate, delivery, receipt) = {
        let store = OrchStore::open_file(&path).unwrap();
        let run = sample_run();
        let task = sample_task();
        let dispatch = sample_dispatch();
        let message = sample_message();
        let gate = sample_gate();
        let delivery = sample_delivery();
        let receipt = sample_receipt();
        store.insert_orch_run(&run).unwrap();
        store.insert_orch_task(&task).unwrap();
        store.insert_orch_dispatch(&dispatch).unwrap();
        store.insert_orch_message(&message).unwrap();
        store.insert_orch_gate(&gate).unwrap();
        store.insert_orch_delivery(&delivery).unwrap();
        store.insert_orch_receipt(&receipt).unwrap();
        (run, task, dispatch, message, gate, delivery, receipt)
    };
    let reopened = OrchStore::open_file(&path).unwrap();
    assert_eq!(reopened.get_orch_run(&run.id).unwrap(), Some(run));
    assert_eq!(reopened.get_orch_task(&task.id).unwrap(), Some(task));
    assert_eq!(
        reopened.get_orch_dispatch(&dispatch.id).unwrap(),
        Some(dispatch)
    );
    assert_eq!(
        reopened.get_orch_message(&message.id).unwrap(),
        Some(message)
    );
    assert_eq!(reopened.get_orch_gate(&gate.id).unwrap(), Some(gate));
    assert_eq!(
        reopened.list_orch_deliveries(&delivery.mailbox).unwrap(),
        vec![delivery]
    );
    assert_eq!(
        reopened
            .get_orch_receipt(&receipt.run_id, &receipt.method, &receipt.request_id)
            .unwrap(),
        Some(receipt)
    );
}
