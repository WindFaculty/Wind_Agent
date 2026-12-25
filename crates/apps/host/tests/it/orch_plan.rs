//! F07 (TASK-ORCH-007): Orchestrate mode + `orch_plan` through the real host.

use crate::common;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::json;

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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = Client::in_process(&profile);
    let workspace_id = host.open_workspace(workspace.path());

    // While orchestration is off, Orchestrate mode is rejected on both
    // session.create and session.mode.set.
    host.set_orchestration(false);
    let disabled = host.error(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    assert_eq!(disabled["code"], "invalid_params", "{disabled}");
    assert!(
        disabled["message"]
            .as_str()
            .is_some_and(|message| message.contains("orchestration.enabled=false")),
        "{disabled}"
    );

    let normal = host.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "normal",
            "execution": "host"
        }),
    );
    let normal_id = normal["session"]["session_id"]
        .as_str()
        .expect("normal session id")
        .to_string();
    let disabled_mode = host.error(
        "session.mode.set",
        json!({ "session_id": normal_id, "mode": "orchestrate" }),
    );
    assert_eq!(disabled_mode["code"], "invalid_params", "{disabled_mode}");
    assert!(
        disabled_mode["message"]
            .as_str()
            .is_some_and(|message| message.contains("orchestration.enabled=false")),
        "{disabled_mode}"
    );

    host.set_orchestration(true);
    // Switching an existing session to Orchestrate attaches the coordinator service.
    let switched = host.call(
        "session.mode.set",
        json!({ "session_id": normal_id, "mode": "orchestrate" }),
    );
    assert_eq!(switched["mode"], "orchestrate", "{switched}");

    // Orchestrate mode is rejected on VM execution with a clear Vietnamese message.
    let rejected = host.error(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "orchestrate",
            "execution": "vm"
        }),
    );
    assert_eq!(rejected["code"], "invalid_params", "{rejected}");
    assert!(
        rejected["message"]
            .as_str()
            .is_some_and(|message| message.contains("Chế độ Điều phối")),
        "{rejected}"
    );

    // The coordinator runs as a host session.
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

    // Read RPCs expose the Run, its three tasks, deps and states.
    let runs = host.call("orchestration.run.list", json!({}));
    let runs_array = runs["items"].as_array().expect("runs");
    assert_eq!(runs_array.len(), 1, "{runs}");
    let run_id = runs_array[0]["run_id"]
        .as_str()
        .expect("run id")
        .to_string();
    assert_eq!(runs_array[0]["objective"], "Xây DAG ba task");
    assert_eq!(runs_array[0]["coordinator_session_id"], session_id);

    let detail = host.call("orchestration.run.get", json!({ "run_id": run_id }));
    let tasks = detail["tasks"].as_array().expect("tasks");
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
    let a_id = a["task_id"].as_str().expect("task a id");
    assert_eq!(a["state"], "ready", "{detail}");
    assert_eq!(b["state"], "pending", "{detail}");
    assert_eq!(c["state"], "pending", "{detail}");
    assert_eq!(b["deps"], json!([a_id]), "{detail}");
    assert_eq!(c["deps"], json!([a_id]), "{detail}");
    let task = host
        .host
        .state
        .work
        .get_orch_task(&windagent_types::OrchTaskId::from(a_id))
        .unwrap()
        .expect("task A in store");
    assert_eq!(task.attempt.get(), 0, "{detail}");

    let ready = host.call(
        "orchestration.task.list",
        json!({ "run_id": run_id, "state": "ready" }),
    );
    assert_eq!(ready["items"].as_array().map(Vec::len), Some(1), "{ready}");
    let messages = host.call("orchestration.message.list", json!({ "run_id": run_id }));
    assert_eq!(
        messages["items"].as_array().map(Vec::len),
        Some(0),
        "{messages}"
    );
    let missing = host.error("orchestration.run.get", json!({ "run_id": "run_missing" }));
    assert_eq!(missing["code"], "not_found", "{missing}");

    host.close();
}
