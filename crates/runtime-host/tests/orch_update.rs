//! PH14 (TASK-ORCH-014): host-side `orch/update` stream and the
//! `orch/worker.retry` action RPC, exercised through the real host binary.

mod common;

use std::time::Duration;

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code, tool,
};
use serde_json::{Value, json};
use windagent_orchestration_api::{
    OrchDispatch, OrchIsolation, OrchOutcome, OrchRun, OrchTask, OrchTaskState, OrchWorker,
    OrchWorkerState,
};
use windagent_runtime_host::work::WorkStore;
use windagent_store::ProfileRoot;
use windagent_types::{OrchDispatchId, OrchRunId, OrchTaskId, SafeU64, SessionId};

fn set_mock_credential(host: &mut HostProcess) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
}

fn enable_orchestration(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"] = json!({ "enabled": true, "min_free_disk_gb": 0 });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn orch_updates(frames: &[Value]) -> Vec<Value> {
    frames
        .iter()
        .filter(|frame| frame["method"] == "orch/update")
        .map(|frame| frame["params"].clone())
        .collect()
}

fn change_type(update: &Value) -> &str {
    update["change"]["type"].as_str().unwrap_or("")
}

fn change_log_len(profile: &ProfileFixture) -> i64 {
    let path = ProfileRoot::new(profile.root().to_path_buf()).schedules_path();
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
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    set_mock_credential(&mut host);
    enable_orchestration(&mut host);

    let created = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    assert!(created.get("error").is_none(), "{created}");
    let session_id = created["result"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    host.prompt(&session_id, "Chia việc thành ba task.");
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "{completed}"
    );

    let updates = orch_updates(&host.received_frames());
    assert_eq!(updates.len(), 4, "{updates:?}");
    let runs: Vec<&Value> = updates
        .iter()
        .filter(|update| change_type(update) == "run_upserted")
        .collect();
    assert_eq!(runs.len(), 1, "{updates:?}");
    let run_id = runs[0]["run_id"].as_str().expect("run id").to_string();
    assert_eq!(runs[0]["change"]["run"]["objective"], "Xây DAG ba task");
    assert_eq!(
        runs[0]["change"]["run"]["coordinator_session_id"],
        session_id
    );
    let mut titles: Vec<String> = updates
        .iter()
        .filter(|update| change_type(update) == "task_upserted")
        .map(|update| {
            assert_eq!(update["run_id"], run_id.as_str());
            update["change"]["task"]["title"]
                .as_str()
                .unwrap_or("")
                .to_string()
        })
        .collect();
    titles.sort();
    assert_eq!(titles, vec!["Task A", "Task B", "Task C"]);
    let task_b = updates
        .iter()
        .find(|update| {
            change_type(update) == "task_upserted" && update["change"]["task"]["title"] == "Task B"
        })
        .expect("task B update");
    assert_eq!(task_b["change"]["task"]["state"], "pending");
    assert_eq!(
        task_b["change"]["task"]["deps"].as_array().map(Vec::len),
        Some(1)
    );

    // The read RPCs still work after the flush and see the same state.
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert!(detail.get("error").is_none(), "{detail}");
    assert_eq!(
        detail["result"]["tasks"].as_array().map(Vec::len),
        Some(3),
        "{detail}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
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
    {
        let store =
            WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).schedules_path())
                .unwrap();
        store
            .insert_orch_run(&OrchRun {
                id: run_id.clone(),
                objective: "Seed run".to_string(),
                coordinator_session_id: SessionId::from("sess_seed"),
                created_ms: SafeU64::new(1_000),
                updated_ms: SafeU64::new(1_000),
            })
            .unwrap();
        seed_failed_dispatch(&store, &run_id, &task_one, &dispatch_one);
        seed_failed_dispatch(&store, &run_id, &task_two, &dispatch_two);
    }

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    host.open_workspace(workspace.path());

    // Rows logged before host startup are dropped, not replayed.
    assert!(
        orch_updates(&host.received_frames()).is_empty(),
        "startup must clear the change log: {:?}",
        host.received_frames()
    );

    // Disabled orchestration rejects the action.
    let disabled = host.request(
        "orch/worker.retry",
        json!({ "dispatch_id": dispatch_one.as_str(), "request_id": "retry-req-1" }),
    );
    assert_eq!(error_code(&disabled), "policy_denied", "{disabled}");

    enable_orchestration(&mut host);
    let frames_before = orch_updates(&host.received_frames()).len();
    assert_eq!(frames_before, 0);

    let retried = host.request(
        "orch/worker.retry",
        json!({ "dispatch_id": dispatch_one.as_str(), "request_id": "retry-req-1" }),
    );
    assert!(retried.get("error").is_none(), "{retried}");
    let dispatch = retried["result"]["dispatch"].clone();
    let new_id = dispatch["id"]
        .as_str()
        .expect("new dispatch id")
        .to_string();
    assert!(new_id.starts_with("disp_"), "{dispatch}");
    assert_ne!(new_id, dispatch_one.as_str());
    assert_eq!(dispatch["retry_of"], dispatch_one.as_str());
    assert_eq!(dispatch["state"], "pending");
    assert_eq!(dispatch["task_id"], task_one.as_str());
    assert_eq!(dispatch["worker"]["state"], "starting");
    assert_eq!(dispatch["depth"], 1);

    let updates = orch_updates(&host.received_frames());
    assert_eq!(updates.len(), 3, "{updates:?}");
    let types: Vec<&str> = updates.iter().map(change_type).collect();
    assert_eq!(
        types,
        vec!["dispatch_upserted", "task_upserted", "run_upserted"]
    );
    assert_eq!(updates[0]["change"]["dispatch"]["id"], new_id.as_str());
    assert_eq!(
        updates[0]["change"]["dispatch"]["retry_of"],
        dispatch_one.as_str()
    );
    assert_eq!(updates[1]["change"]["task"]["id"], task_one.as_str());
    assert_eq!(updates[1]["change"]["task"]["state"], "dispatched");
    assert_eq!(updates[1]["change"]["task"]["attempt"], 1);
    assert_eq!(updates[2]["change"]["run"]["id"], run_id.as_str());
    assert!(
        updates
            .iter()
            .all(|update| update["run_id"] == run_id.as_str())
    );

    // Replaying the same request_id returns the stored dispatch and emits no
    // new orch/update frames.
    let replayed = host.request(
        "orch/worker.retry",
        json!({ "dispatch_id": dispatch_one.as_str(), "request_id": "retry-req-1" }),
    );
    assert!(replayed.get("error").is_none(), "{replayed}");
    assert_eq!(replayed["result"]["dispatch"]["id"], new_id.as_str());
    assert_eq!(
        orch_updates(&host.received_frames()).len(),
        3,
        "a replayed receipt must not emit new updates"
    );

    // Same request_id with a different payload conflicts before applying.
    let conflict = host.request(
        "orch/worker.retry",
        json!({ "dispatch_id": dispatch_two.as_str(), "request_id": "retry-req-1" }),
    );
    assert_eq!(error_code(&conflict), "request_conflict", "{conflict}");
    assert_eq!(orch_updates(&host.received_frames()).len(), 3);

    // A fresh request on a dispatch that is not retryable reports the state conflict.
    let conflict_state = host.request(
        "orch/worker.retry",
        json!({ "dispatch_id": dispatch_one.as_str(), "request_id": "retry-req-2" }),
    );
    assert_eq!(
        error_code(&conflict_state),
        "lifecycle_conflict",
        "{conflict_state}"
    );
    assert_eq!(orch_updates(&host.received_frames()).len(), 3);

    assert_eq!(host.shutdown().code(), Some(0));
    assert_eq!(
        change_log_len(&profile),
        0,
        "the change log must be empty after the flush"
    );
}
