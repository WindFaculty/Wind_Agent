//! Overview additions for the management page: running sessions are only
//! original conversations, and a provider without its needed key is not
//! counted as healthy.

use crate::common;
use crate::manage_support;

use common::{MockProvider, MockStep};
use manage_support::*;
use serde_json::{Value, json};

#[test]
fn overview_running_sessions_leave_out_worker_sessions() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = profile_with_orchestration(mock_coord.port, mock_worker.port, None);
    let workspace = git_workspace();
    let (mut client, workspace_id, coord) = open_coordinator(&profile, workspace.path());
    let run_id = plan_tasks(
        &mut client,
        &coord,
        &mock_coord,
        &workspace_id,
        "Phiên đang chạy",
        json!([{ "key": "r", "title": "Việc chạy", "spec": "Chạy lâu." }]),
    );
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_id = task_titled(&snapshot, "Việc chạy").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    let release = release_flag();
    mock_worker.set_steps(vec![MockStep::WaitFor(release, "xong".to_string())]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "shared",
        vec![],
    );
    let worker = wait_worker(&mut client, &run_id, "Việc chạy", |worker| {
        worker["state"] == "running"
    });
    let worker_session = worker["session_id"]
        .as_str()
        .expect("worker session")
        .to_string();
    let overview = client.call("overview.get", json!({}));
    let running = overview["overview"]["running_sessions"]
        .as_array()
        .expect("running_sessions");
    assert!(
        !running.iter().any(|id| id == worker_session.as_str()),
        "worker session must not be listed as a running conversation: {overview}"
    );
    assert!(
        running.iter().all(|id| id.as_str() != Some(coord.as_str())),
        "idle coordinator is not running: {overview}"
    );
    client.close();
}

#[test]
fn overview_healthy_providers_require_a_saved_key() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = profile_with_orchestration(mock_coord.port, mock_worker.port, None);
    let workspace = git_workspace();
    let (mut client, _workspace_id, _coord) = open_coordinator(&profile, workspace.path());
    let added = client.call(
        "provider.upsert",
        json!({
            "provider_id": "needs-key",
            "name": "Cần khóa",
            "protocol": "openai_chat",
            "base_url": "http://127.0.0.1:1/v1",
            "auth": "bearer",
        }),
    );
    assert_eq!(added["credential_saved"], false, "{added}");
    assert_eq!(added["health"]["state"], "unknown", "{added}");
    let listed = client.call("provider.list", json!({}));
    let providers = listed["items"].as_array().expect("providers");
    let expected_enabled = providers
        .iter()
        .filter(|provider| provider["enabled"] == true)
        .count();
    let expected_healthy = providers
        .iter()
        .filter(|provider| {
            let has_key = provider["auth"] == "none" || provider["credential_saved"] == true;
            let state = provider["health"]["state"].as_str().unwrap_or("");
            provider["enabled"] == true && has_key && matches!(state, "healthy" | "unknown")
        })
        .count();
    assert!(
        expected_healthy < expected_enabled,
        "the new provider needs a key and must not count: {listed}"
    );
    let overview: Value = client.call("overview.get", json!({}));
    assert_eq!(
        overview["overview"]["providers_enabled"],
        json!(expected_enabled),
        "{overview}"
    );
    assert_eq!(
        overview["overview"]["providers_healthy"],
        json!(expected_healthy),
        "{overview}"
    );
    client.close();
}
