//! PH14 (TASK-ORCH-014): orchestration events and worker retry through API v4.

use crate::common;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};
use windagent_disk::ProfileRoot;
use windagent_orchestration_api::{
    OrchDispatch, OrchIsolation, OrchOutcome, OrchRun, OrchTask, OrchTaskState, OrchWorker,
    OrchWorkerState,
};
use windagent_runtime_host::work::WorkStore;
use windagent_types::{OrchDispatchId, OrchRunId, OrchTaskId, SafeU64, SessionId};

fn change_type(update: &Value) -> &str {
    update["type"].as_str().unwrap_or("")
}

fn change_log_len(profile: &ProfileFixture) -> i64 {
    let path = ProfileRoot::new(profile.root().to_path_buf()).work_db();
    let conn = rusqlite::Connection::open(path).expect("open scheduler db");
    conn.query_row("SELECT COUNT(*) FROM orch_changes", [], |row| row.get(0))
        .expect("count orch_changes")
}

#[test]
fn orch_plan_pushes_orch_update_notifications_and_drains_the_change_log() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_plan",
            json!({
                "objective": "Xây DAG ba task",
                "tasks": [
                    { "key": "a", "title": "Task A", "spec": "Làm A" },
                    { "key": "b", "title": "Task B", "spec": "Làm B", "deps": ["a"] },
                    { "key": "c", "title": "Task C", "spec": "Làm C", "deps": ["a"] }
                ]
            }),
        )]),
        MockStep::Text("Đã lập kế hoạch.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(workspace.path());
    host.set_orchestration(true);

    let created = host.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let completed = host.talk(&session_id, "Chia việc thành ba task.");
    assert_eq!(completed["state"], "completed", "{completed}");

    let runs = host.call("orchestration.run.list", json!({}));
    let run_id = runs["items"][0]["run_id"].as_str().expect("run id");
    let topic = format!("orchestration:{run_id}");
    host.subscribe_from_start(&topic);
    host.event(&topic, "run.updated");
    let updates = host.topic_events(&topic);
    assert_eq!(updates.len(), 4, "{updates:?}");
    let runs: Vec<&Value> = updates
        .iter()
        .filter(|update| change_type(update) == "run.updated")
        .collect();
    assert_eq!(runs.len(), 1, "{updates:?}");
    assert_eq!(runs[0]["data"]["run_id"], run_id);
    assert_eq!(runs[0]["data"]["objective"], "Xây DAG ba task");
    assert_eq!(runs[0]["data"]["coordinator_session_id"], session_id);
    let mut titles: Vec<String> = updates
        .iter()
        .filter(|update| change_type(update) == "task.updated")
        .map(|update| {
            assert_eq!(update["topic"], topic);
            update["data"]["title"].as_str().unwrap_or("").to_string()
        })
        .collect();
    titles.sort();
    assert_eq!(titles, vec!["Task A", "Task B", "Task C"]);
    let task_b = updates
        .iter()
        .find(|update| change_type(update) == "task.updated" && update["data"]["title"] == "Task B")
        .expect("task B update");
    assert_eq!(task_b["data"]["state"], "pending");
    assert_eq!(task_b["data"]["deps"].as_array().map(Vec::len), Some(1));

    // The read RPCs still work after the flush and see the same state.
    let detail = host.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(
        detail["tasks"].as_array().map(Vec::len),
        Some(3),
        "{detail}"
    );

    host.close();
    assert_eq!(
        change_log_len(&profile),
        0,
        "emitted change-log rows must be deleted"
    );
}

fn seed_failed_dispatch(
    store: &WorkStore,
    run_id: &OrchRunId,
    task_id: &OrchTaskId,
    dispatch_id: &OrchDispatchId,
) {
    let task = OrchTask {
        id: task_id.clone(),
        run_id: run_id.clone(),
        kind: Default::default(),
        parent_id: None,
        title: format!("Task {task_id}"),
        spec: "spec".to_string(),
        deps: Vec::new(),
        state: OrchTaskState::Ready,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(1_100),
        updated_ms: SafeU64::new(1_100),
    };
    store.insert_orch_task(&task).unwrap();
    let dispatch = OrchDispatch {
        id: dispatch_id.clone(),
        run_id: run_id.clone(),
        task_id: task_id.clone(),
        retry_of: None,
        state: windagent_orchestration_api::OrchDispatchState::Failed,
        worker: OrchWorker {
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
            session_id: None,
            state: OrchWorkerState::Failed,
            last_error: Some("boom".to_string()),
        },
        depth: SafeU64::new(1),
        outcome: Some(OrchOutcome::Failed),
        summary: Some("boom".to_string()),
        files_modified: Vec::new(),
        changeset_id: None,
        created_ms: SafeU64::new(1_200),
        updated_ms: SafeU64::new(1_200),
    };
    store.insert_orch_dispatch(&dispatch).unwrap();
}

#[test]
fn worker_retry_rpc_is_receipted_pushes_updates_and_startup_clears_old_log() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let run_id = OrchRunId::from("run_seed");
    let task_one = OrchTaskId::from("task_seed_1");
    let task_two = OrchTaskId::from("task_seed_2");
    let dispatch_one = OrchDispatchId::from("disp_seed_1");
    let dispatch_two = OrchDispatchId::from("disp_seed_2");
    let (mut setup, _) = Client::open(&profile);
    let workspace_id = setup.open_workspace(workspace.path());
    let session = setup.new_session(&workspace_id, "auto");
    let coordinator = SessionId::from(session.as_str());
    setup.close();
    {
        let store =
            WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db()).unwrap();
        store
            .insert_orch_run(&OrchRun {
                id: run_id.clone(),
                objective: "Seed run".to_string(),
                coordinator_session_id: coordinator,
                created_ms: SafeU64::new(1_000),
                updated_ms: SafeU64::new(1_000),
            })
            .unwrap();
        seed_failed_dispatch(&store, &run_id, &task_one, &dispatch_one);
        seed_failed_dispatch(&store, &run_id, &task_two, &dispatch_two);
    }

    let (mut host, _) = Client::open(&profile);
    host.open_workspace(workspace.path());

    let topic = format!("orchestration:{run_id}");
    let started = host.subscribe(&[&topic]);
    assert_eq!(
        started["topics"][0]["watermark"]["seq"], 0,
        "startup must not publish the old rows"
    );
    host.call("event.unsubscribe", json!({ "topics": [topic] }));
    let snapshot = host.call(
        "orchestration.run.get",
        json!({ "run_id": run_id.as_str() }),
    );
    host.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": topic, "since": snapshot["watermark"] }] }),
    );

    // Rows logged before host startup are dropped, not replayed.
    assert!(
        host.topic_events(&topic).is_empty(),
        "startup must clear the change log: {:?}",
        host.topic_events(&topic)
    );

    assert_eq!(
        change_log_len(&profile),
        0,
        "startup must clear the change log"
    );

    // Disabled orchestration rejects the action.
    host.set_orchestration(false);
    let disabled = host.reply_with_request_id(
        "orchestration.worker.retry",
        json!({ "worker_id": dispatch_one.as_str() }),
        "retry-req-1",
    );
    assert_eq!(
        disabled["error"]["data"]["code"], "policy_denied",
        "{disabled}"
    );

    host.set_orchestration(true);
    // The answer of a request_id never changes, so trying again takes a new one.
    let repeated = host.reply_with_request_id(
        "orchestration.worker.retry",
        json!({ "worker_id": dispatch_one.as_str() }),
        "retry-req-1",
    );
    assert_eq!(repeated["error"], disabled["error"], "{repeated}");
    let frames_before = host.topic_events(&topic).len();
    assert_eq!(frames_before, 0);

    let retried = host.reply_with_request_id(
        "orchestration.worker.retry",
        json!({ "worker_id": dispatch_one.as_str() }),
        "retry-req-2",
    );
    assert!(retried.get("error").is_none(), "{retried}");
    let dispatch = retried["result"].clone();
    let new_id = dispatch["worker_id"]
        .as_str()
        .expect("new dispatch id")
        .to_string();
    assert!(new_id.starts_with("disp_"), "{dispatch}");
    assert_ne!(new_id, dispatch_one.as_str());
    let store = WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db()).unwrap();
    let stored_dispatch = store
        .get_orch_dispatch(&OrchDispatchId::from(new_id.as_str()))
        .unwrap()
        .expect("retry dispatch");
    assert_eq!(stored_dispatch.retry_of.as_ref(), Some(&dispatch_one));
    assert_eq!(
        stored_dispatch.state,
        windagent_orchestration_api::OrchDispatchState::Pending
    );
    assert_eq!(dispatch["task_id"], task_one.as_str());
    assert_eq!(dispatch["state"], "queued");
    assert_eq!(stored_dispatch.depth.get(), 1);

    host.event(&topic, "run.updated");
    let updates = host.topic_events(&topic);
    assert_eq!(updates.len(), 3, "{updates:?}");
    let types: Vec<&str> = updates.iter().map(change_type).collect();
    assert_eq!(types, vec!["worker.updated", "task.updated", "run.updated"]);
    assert_eq!(updates[0]["data"]["worker_id"], new_id.as_str());
    assert_eq!(updates[0]["data"], dispatch);
    assert_eq!(updates[1]["data"]["task_id"], task_one.as_str());
    assert_eq!(updates[1]["data"]["state"], "running");
    let task = store
        .get_orch_task(&task_one)
        .unwrap()
        .expect("retried task");
    assert_eq!(task.attempt.get(), 1);
    assert_eq!(task.state, OrchTaskState::Dispatched);
    assert_eq!(updates[2]["data"]["run_id"], run_id.as_str());
    assert!(updates.iter().all(|update| update["topic"] == topic));

    // Replaying the same request_id returns the stored dispatch and emits no
    // new orchestration events.
    let replayed = host.reply_with_request_id(
        "orchestration.worker.retry",
        json!({ "worker_id": dispatch_one.as_str() }),
        "retry-req-2",
    );
    assert!(replayed.get("error").is_none(), "{replayed}");
    assert_eq!(replayed["result"]["worker_id"], new_id.as_str());
    assert_eq!(
        host.topic_events(&topic).len(),
        3,
        "a replayed receipt must not emit new updates"
    );

    // Same request_id with a different payload conflicts before applying.
    let conflict = host.reply_with_request_id(
        "orchestration.worker.retry",
        json!({ "worker_id": dispatch_two.as_str() }),
        "retry-req-2",
    );
    assert_eq!(
        conflict["error"]["data"]["code"], "invalid_params",
        "{conflict}"
    );
    assert_eq!(host.topic_events(&topic).len(), 3);

    // A fresh request on a dispatch that is not retryable reports the state conflict.
    let conflict_state = host.reply_with_request_id(
        "orchestration.worker.retry",
        json!({ "worker_id": dispatch_one.as_str() }),
        "retry-req-3",
    );
    assert_eq!(
        conflict_state["error"]["data"]["code"], "invalid_state",
        "{conflict_state}"
    );
    assert_eq!(host.topic_events(&topic).len(), 3);

    host.close();
    assert_eq!(
        change_log_len(&profile),
        0,
        "the change log must be empty after the flush"
    );
}
