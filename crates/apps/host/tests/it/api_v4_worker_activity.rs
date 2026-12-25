//! API v4: worker reports show the real outcome in the main conversation's
//! activity items, also after a restart, and use the same words as the
//! notification.

use crate::common;
use crate::manage_support;

use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture};
use manage_support::*;
use serde_json::{Value, json};

fn activities(client: &mut Client, session_id: &str) -> Vec<Value> {
    let whole = client.call("session.get", json!({ "session_id": session_id }));
    whole["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|item| item["body"]["type"] == "activity")
        .collect()
}

fn wait_activity(client: &mut Client, session_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(activity) = activities(client, session_id).into_iter().next() {
            return activity;
        }
        assert!(
            Instant::now() < deadline,
            "no activity item in coordinator session"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn wait_idle(client: &mut Client, session_id: &str) {
    wait_until(Duration::from_secs(10), || {
        let whole = client.call("session.get", json!({ "session_id": session_id }));
        whole["session"]["active_turn_id"].is_null()
    });
}

fn with_worker_timeout(profile: &ProfileFixture, secs: u64) {
    let path = profile.root().join("config").join("settings.json");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&path).expect("read settings"))
        .expect("parse settings");
    settings["background"] = json!({ "per_run_timeout_secs": secs });
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&settings).expect("settings"),
    )
    .expect("write settings");
}

#[test]
fn failed_worker_report_is_an_error_activity_and_survives_restart() {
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
        "Nhập dữ liệu",
        json!([{ "key": "d", "title": "Nhập dữ liệu", "spec": "Đọc dữ liệu từ tệp nguồn." }]),
    );
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_id = task_titled(&snapshot, "Nhập dữ liệu").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    mock_worker.set_steps(vec![done_step("failed", "Không đọc được tệp nguồn.")]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "shared",
        vec![],
    );

    let activity = wait_activity(&mut client, &coord);
    assert_eq!(activity["body"]["kind"], "orchestration", "{activity}");
    assert_eq!(
        activity["body"]["title"], "Nhập dữ liệu bị lỗi",
        "{activity}"
    );
    assert_eq!(activity["body"]["ok"], false, "{activity}");
    let mut worker_note = Value::Null;
    wait_until(Duration::from_secs(10), || {
        let notes = client.call("notification.list", json!({}));
        if let Some(found) = notes["items"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|note| note["target"]["type"] == "worker")
        {
            worker_note = found.clone();
            return true;
        }
        false
    });
    assert_eq!(
        worker_note["title"], "Worker bị lỗi: Nhập dữ liệu",
        "{worker_note}"
    );
    wait_idle(&mut client, &coord);
    client.close();

    let (mut reopened, _) = Client::open(&profile);
    let after = activities(&mut reopened, &coord);
    let replayed = after.first().expect("activity after restart");
    assert_eq!(
        replayed["body"]["title"], "Nhập dữ liệu bị lỗi",
        "{replayed}"
    );
    assert_eq!(replayed["body"]["ok"], false, "{replayed}");
    reopened.close();
}

#[test]
fn a_stopped_worker_is_reported_as_stopped() {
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
        "Dừng giữa chừng",
        json!([{ "key": "s", "title": "Việc dừng", "spec": "Chờ lâu." }]),
    );
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_id = task_titled(&snapshot, "Việc dừng").expect("task")["task_id"]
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
    let worker = wait_worker(&mut client, &run_id, "Việc dừng", |worker| {
        worker["state"] == "running"
    });
    let worker_id = worker["worker_id"].as_str().expect("worker id").to_string();
    client.call(
        "orchestration.worker.stop",
        json!({ "worker_id": worker_id }),
    );
    wait_worker(&mut client, &run_id, "Việc dừng", |worker| {
        worker["state"] == "stopped"
    });
    let activity = wait_activity(&mut client, &coord);
    assert_eq!(activity["body"]["title"], "Việc dừng đã dừng", "{activity}");
    assert_eq!(activity["body"]["ok"], false, "{activity}");
    client.close();
}

#[test]
fn a_timed_out_worker_is_reported_as_timed_out() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = profile_with_orchestration(mock_coord.port, mock_worker.port, None);
    with_worker_timeout(&profile, 1);
    let workspace = git_workspace();
    let (mut client, workspace_id, coord) = open_coordinator(&profile, workspace.path());
    let run_id = plan_tasks(
        &mut client,
        &coord,
        &mock_coord,
        &workspace_id,
        "Quá giờ",
        json!([{ "key": "t", "title": "Việc chậm", "spec": "Chờ quá lâu." }]),
    );
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_id = task_titled(&snapshot, "Việc chậm").expect("task")["task_id"]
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
    wait_worker(&mut client, &run_id, "Việc chậm", |worker| {
        worker["state"] == "failed"
    });
    let activity = wait_activity(&mut client, &coord);
    assert_eq!(
        activity["body"]["title"], "Việc chậm quá thời gian",
        "{activity}"
    );
    assert_eq!(activity["body"]["ok"], false, "{activity}");
    client.close();
}

#[test]
fn a_worker_question_reads_as_asking() {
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
        "Hỏi agent chính",
        json!([{ "key": "q", "title": "Việc hỏi", "spec": "Làm rồi hỏi." }]),
    );
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_id = task_titled(&snapshot, "Việc hỏi").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    mock_worker.set_steps(vec![ask_step("Chọn màu nào?")]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "shared",
        vec![],
    );
    let activity = wait_activity(&mut client, &coord);
    assert_eq!(activity["body"]["title"], "Việc hỏi đang hỏi", "{activity}");
    assert_eq!(activity["body"]["ok"], true, "{activity}");
    client.close();
}
