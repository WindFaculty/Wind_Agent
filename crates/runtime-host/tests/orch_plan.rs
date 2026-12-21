//! F07 (TASK-ORCH-007): Orchestrate mode + `orch_plan` through the real host.

mod common;

use std::time::Duration;

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code, tool,
};
use serde_json::json;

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

#[test]
fn orchestrate_session_orch_plan_creates_three_task_dag() {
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

    // Orchestration is off by default: Orchestrate mode is rejected on both
    // session/new and session/set_mode.
    let disabled = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    assert_eq!(error_code(&disabled), "invalid_params", "{disabled}");
    assert!(
        disabled["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("orchestration.enabled=false")),
        "{disabled}"
    );

    set_mock_credential(&mut host);
    let normal = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "normal",
            "execution": "host"
        }),
    );
    assert!(normal.get("error").is_none(), "{normal}");
    let normal_id = normal["result"]["session_id"]
        .as_str()
        .expect("normal session id")
        .to_string();
    let disabled_mode = host.request(
        "session/set_mode",
        json!({ "session_id": normal_id, "mode": "orchestrate" }),
    );
    assert_eq!(
        error_code(&disabled_mode),
        "invalid_params",
        "{disabled_mode}"
    );
    assert!(
        disabled_mode["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("orchestration.enabled=false")),
        "{disabled_mode}"
    );

    enable_orchestration(&mut host);
    // Switching an existing session to Orchestrate attaches the coordinator service.
    let switched = host.request(
        "session/set_mode",
        json!({ "session_id": normal_id, "mode": "orchestrate" }),
    );
    assert!(switched.get("error").is_none(), "{switched}");
    assert_eq!(switched["result"]["mode"], "orchestrate", "{switched}");

    // Orchestrate mode is rejected on VM execution with a clear Vietnamese message.
    let rejected = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "orchestrate",
            "execution": "vm"
        }),
    );
    assert_eq!(error_code(&rejected), "invalid_params", "{rejected}");
    assert!(
        rejected["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Chế độ Điều phối")),
        "{rejected}"
    );

    // The coordinator runs as a host session.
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

    // Read RPCs expose the Run, its three tasks, deps and states.
    let runs = host.request("orch/run.list", json!({}));
    assert!(runs.get("error").is_none(), "{runs}");
    let runs_array = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs_array.len(), 1, "{runs}");
    let run_id = runs_array[0]["id"].as_str().expect("run id").to_string();
    assert_eq!(runs_array[0]["objective"], "Xây DAG ba task");
    assert_eq!(runs_array[0]["coordinator_session_id"], session_id);

    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert!(detail.get("error").is_none(), "{detail}");
    let tasks = detail["result"]["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 3, "{detail}");
    let by_title = |title: &str| {
        tasks
            .iter()
            .find(|task| task["title"] == title)
            .unwrap_or_else(|| panic!("missing {title}: {detail}"))
            .clone()
    };
    let a = by_title("Task A");
    let b = by_title("Task B");
    let c = by_title("Task C");
    let a_id = a["id"].as_str().expect("task a id");
    assert_eq!(a["state"], "ready", "{detail}");
    assert_eq!(b["state"], "pending", "{detail}");
    assert_eq!(c["state"], "pending", "{detail}");
    assert_eq!(b["deps"], json!([a_id]), "{detail}");
    assert_eq!(c["deps"], json!([a_id]), "{detail}");
    assert_eq!(a["attempt"], 0, "{detail}");

    let ready = host.request(
        "orch/task.list",
        json!({ "run_id": run_id, "state": "ready" }),
    );
    assert_eq!(
        ready["result"]["tasks"].as_array().map(Vec::len),
        Some(1),
        "{ready}"
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    assert!(messages.get("error").is_none(), "{messages}");
    assert_eq!(
        messages["result"]["messages"].as_array().map(Vec::len),
        Some(0),
        "{messages}"
    );
    let missing = host.request("orch/run.get", json!({ "run_id": "run_missing" }));
    assert_eq!(error_code(&missing), "not_found", "{missing}");

    assert_eq!(host.shutdown().code(), Some(0));
}
