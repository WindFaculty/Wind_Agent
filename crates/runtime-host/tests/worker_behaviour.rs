//! Hành vi ở ranh giới của `run_worker_inner`: các nhánh dựng được nhanh qua
//! host thật (không cần worker gọi model). Các nhánh chỉ chạm được bằng cách
//! phá bất biến DB nội bộ hoặc cần worker chạy xong một lượt model được ghi
//! rõ trong `reports/be3-behaviour.md`.

mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};

fn set_mock_credentials(host: &mut HostProcess) {
    for provider in ["mock-coord", "mock-worker"] {
        let response = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(response.get("error").is_none(), "{provider}: {response}");
    }
}

fn enable_orchestration(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"] = json!({ "enabled": true, "min_free_disk_gb": 0 });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn spawn_and_setup(profile: &ProfileFixture, workspace: &Path) -> (HostProcess, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    set_mock_credentials(&mut host);
    enable_orchestration(&mut host);
    let workspace_id = host.open_workspace(workspace);
    let created = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock-coord", "model_id": "mock-coord" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    assert!(created.get("error").is_none(), "{created}");
    let session_id = created["result"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    (host, session_id)
}

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn single_run_id(host: &mut HostProcess) -> String {
    let runs = host.request("orch/run.list", json!({}));
    assert!(runs.get("error").is_none(), "{runs}");
    let runs = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["id"].as_str().expect("run id").to_string()
}

fn plan_one_task(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
) -> (String, String) {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({
                    "objective": "Worker behaviour test",
                    "tasks": [{ "key": "a", "title": "Say hi", "spec": "Say hi." }]
                }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    host.prompt(coord, "plan");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    let run_id = single_run_id(host);
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let task_id = detail["result"]["tasks"]
        .as_array()
        .expect("tasks")
        .first()
        .and_then(|task| task["id"].as_str())
        .expect("task id")
        .to_string();
    (run_id, task_id)
}

fn start_task(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    task_id: &str,
    isolation: &str,
) {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": task_id,
                    "agent": "internal",
                    "model_ref": "mock-worker/mock-worker",
                    "isolation": isolation
                }),
            )]),
            MockStep::Text("started".to_string()),
        ],
    );
    host.prompt(coord, "start");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
}

fn wait_for_run(
    host: &mut HostProcess,
    run_id: &str,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let response = host.request("orch/run.get", json!({ "run_id": run_id }));
        let result = response["result"].clone();
        if predicate(&result) {
            return result;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for run {run_id}: {result}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn worktree_entries(profile: &ProfileFixture) -> Vec<String> {
    let dir = profile.root().join("worktrees");
    match fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Worktree không tạo được (workspace không phải git repo): runner phải dừng
/// trước khi gọi model của worker, báo dispatch failed kèm lỗi tạo worktree và
/// không để lại worktree rác trong registry/thư mục.
#[test]
fn worktree_creation_failure_fails_dispatch_before_worker_model_call() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());
    let (run_id, task_id) = plan_one_task(&mut host, &coord, &mock_coord);
    start_task(&mut host, &coord, &mock_coord, &task_id, "worktree");

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(10), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 1
                && matches!(
                    dispatches[0]["state"].as_str(),
                    Some("failed" | "circuit_broken" | "completed")
                )
        })
    });
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["agent"], "internal", "{detail}");
    let detail_text = detail.to_string();
    assert!(
        detail_text.contains("worktree create failed"),
        "dispatch phải ghi lỗi tạo worktree: {detail}"
    );
    assert_eq!(
        mock_worker.requests().len(),
        0,
        "worker không được gọi model khi chưa có worktree"
    );
    assert!(
        worktree_entries(&profile).is_empty(),
        "không được để lại thư mục worktree: {:?}",
        worktree_entries(&profile)
    );
    let listed = host.request("worktree/list", json!({}));
    assert!(listed.get("error").is_none(), "{listed}");
    assert_eq!(
        listed["result"]["worktrees"].as_array().map(Vec::len),
        Some(0),
        "không được để lại dòng worktree trong registry: {listed}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}
