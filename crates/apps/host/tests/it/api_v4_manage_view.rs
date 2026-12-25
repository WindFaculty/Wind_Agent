//! API v4 management view: plan order, progress over all children and the
//! coordinator's wake mail shown as activity instead of a user message.

use crate::common;
use crate::manage_support;

use std::time::Duration;

use common::v4::Client;
use common::{MockProvider, MockStep};
use manage_support::*;
use serde_json::{Value, json};

#[test]
fn tasks_follow_plan_order_and_survive_restart() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = profile_with_orchestration(mock_coord.port, mock_worker.port, None);
    let workspace = git_workspace();
    let (mut client, workspace_id, coord) = open_coordinator(&profile, workspace.path());

    let tasks = json!([
        { "key": "z", "title": "Khảo sát", "spec": "Khảo sát giao diện." },
        { "key": "a", "title": "Dựng giao diện", "spec": "Dựng các trang." },
        { "key": "m", "title": "Bảng màu", "spec": "Chọn bảng màu.", "parent_key": "z" },
        { "key": "b", "title": "Kiểm tra", "spec": "Chạy kiểm tra." },
        { "key": "n", "title": "Thư viện", "spec": "Chọn thư viện.", "parent_key": "z" },
        { "key": "c", "title": "Báo cáo", "spec": "Viết báo cáo." }
    ]);
    let run_id = plan_tasks(
        &mut client,
        &coord,
        &mock_coord,
        &workspace_id,
        "Thứ tự kế hoạch",
        tasks,
    );
    let expected = vec![
        "Khảo sát",
        "Bảng màu",
        "Thư viện",
        "Dựng giao diện",
        "Kiểm tra",
        "Báo cáo",
    ];
    let titles = |snapshot: &Value| -> Vec<String> {
        snapshot["tasks"]
            .as_array()
            .expect("tasks")
            .iter()
            .map(|task| task["title"].as_str().expect("title").to_string())
            .collect()
    };
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(titles(&snapshot), expected, "{snapshot}");
    for _ in 0..5 {
        let again = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        assert_eq!(titles(&again), expected, "{again}");
    }
    let listed = client.call("orchestration.task.list", json!({ "run_id": run_id }));
    let listed_titles: Vec<String> = listed["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|task| task["title"].as_str().expect("title").to_string())
        .collect();
    assert_eq!(listed_titles, expected, "{listed}");

    client.close();
    let (mut reopened, _) = Client::open(&profile);
    let after = reopened.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(titles(&after), expected, "{after}");
    reopened.close();
}

#[test]
fn progress_counts_every_child_with_missing_as_zero() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = profile_with_orchestration(mock_coord.port, mock_worker.port, None);
    let workspace = git_workspace();
    let (mut client, workspace_id, coord) = open_coordinator(&profile, workspace.path());

    let tasks = json!([
        { "key": "p", "title": "Sáu phần", "spec": "Gom sáu phần việc." },
        { "key": "c1", "title": "Con 1", "spec": "Làm phần 1.", "parent_key": "p" },
        { "key": "c2", "title": "Con 2", "spec": "Làm phần 2.", "parent_key": "p" },
        { "key": "c3", "title": "Con 3", "spec": "Làm phần 3.", "parent_key": "p" },
        { "key": "c4", "title": "Con 4", "spec": "Làm phần 4.", "parent_key": "p" },
        { "key": "c5", "title": "Con 5", "spec": "Làm phần 5.", "parent_key": "p" },
        { "key": "c6", "title": "Con 6", "spec": "Làm phần 6.", "parent_key": "p" }
    ]);
    let run_id = plan_tasks(
        &mut client,
        &coord,
        &mock_coord,
        &workspace_id,
        "Tiến độ sáu phần",
        tasks,
    );
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let child_id = task_titled(&snapshot, "Con 1").expect("Con 1")["task_id"]
        .as_str()
        .expect("child id")
        .to_string();
    mock_worker.set_steps(vec![done_step(
        "succeeded",
        "Đã xong phần 1. Không còn gì.",
    )]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &child_id,
        "mock-worker",
        "shared",
        vec![],
    );
    let snapshot = wait_tasks(&mut client, &run_id, |snap| {
        task_titled(snap, "Con 1").is_some_and(|task| task["state"] == "completed")
            && worker_titled(snap, "Con 1").is_some_and(|worker| worker["state"] == "succeeded")
    });
    let parent = task_titled(&snapshot, "Sáu phần").expect("parent");
    let parent_progress = parent["progress"].as_f64().expect("parent progress");
    assert!(
        (parent_progress - 0.17).abs() < 0.005,
        "parent progress must average all six children: {parent}"
    );
    let run_progress = snapshot["run"]["progress"].as_f64().expect("run progress");
    assert!(
        (run_progress - 0.17).abs() < 0.005,
        "run progress must include unfinished work as zero: {snapshot}"
    );
    let done = task_titled(&snapshot, "Con 1").expect("Con 1 done");
    assert_eq!(done["progress"], json!(1.0), "{done}");
    let untouched = task_titled(&snapshot, "Con 2").expect("Con 2");
    assert!(
        untouched["progress"].is_null() || untouched["progress"].as_f64() == Some(0.0),
        "{untouched}"
    );
    client.close();
}

#[test]
fn wake_mail_is_an_activity_item_not_a_user_message() {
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
        "Thư đánh thức",
        json!([{ "key": "s", "title": "Khảo sát", "spec": "Khảo sát giao diện cũ." }]),
    );
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_id = task_titled(&snapshot, "Khảo sát").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    mock_worker.set_steps(vec![done_step(
        "succeeded",
        "Đã khảo sát xong. Không còn gì.",
    )]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "shared",
        vec![MockStep::Text("đã nhận thư".to_string())],
    );

    let mut items = Vec::new();
    wait_until(Duration::from_secs(30), || {
        let whole = client.call("session.get", json!({ "session_id": coord }));
        items = whole["items"].as_array().cloned().unwrap_or_default();
        items.iter().any(|item| {
            item["body"]["type"] == "activity" && item["body"]["title"] == "Khảo sát đã xong"
        })
    });
    let activity = items
        .iter()
        .find(|item| item["body"]["type"] == "activity")
        .expect("activity item");
    assert_eq!(activity["body"]["title"], "Khảo sát đã xong", "{activity}");
    assert_eq!(activity["body"]["ok"], true, "activity ok: {activity}");
    assert_eq!(
        activity["body"]["kind"], "orchestration",
        "activity kind: {activity}"
    );
    let leaked: Vec<&Value> = items
        .iter()
        .filter(|item| {
            item["body"]["type"] == "user_message"
                && item["body"]["content"]
                    .to_string()
                    .contains("[Orchestration mail")
        })
        .collect();
    assert!(
        leaked.is_empty(),
        "wake mail shown as user message: {leaked:?}"
    );

    let mut wake = Value::Null;
    wait_until(Duration::from_secs(10), || {
        let requests = mock_coord.requests();
        if let Some(found) = requests.into_iter().rev().find(|request| {
            request["messages"]
                .to_string()
                .contains("[Orchestration mail · run")
        }) {
            wake = found;
            return true;
        }
        false
    });
    let content = wake["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| message.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(content.contains("[Orchestration mail · run"), "{wake}");
    assert!(content.contains("khảo sát xong"), "{wake}");
    client.close();
}
