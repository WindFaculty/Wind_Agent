//! API v4 management workers: asking, notes, readable stop reasons, usage
//! caller names and worker approval display.

use crate::common;
use crate::manage_support;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::v4::Client;
use common::{MockProvider, MockStep, tool};
use manage_support::*;
use serde_json::{Value, json};

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

fn run_of(client: &mut Client, run_id: &str) -> Value {
    client.call("orchestration.run.get", json!({ "run_id": run_id }))
}

#[test]
fn worker_asking_the_coordinator_stays_running() {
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
        json!([{ "key": "q", "title": "Việc hỏi", "spec": "Làm việc rồi hỏi." }]),
    );
    let snapshot = run_of(&mut client, &run_id);
    let task_id = task_titled(&snapshot, "Việc hỏi").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    mock_worker.set_steps(vec![ask_step("Nên chọn bảng màu nào?")]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "shared",
        vec![],
    );
    let worker = wait_worker(&mut client, &run_id, "Việc hỏi", |worker| {
        worker["activity"] == "Chờ agent chính trả lời"
    });
    assert_eq!(worker["state"], "running", "{worker}");
    let snapshot = run_of(&mut client, &run_id);
    assert_eq!(snapshot["run"]["state"], "running", "{snapshot}");
    assert!(worker["approval_id"].is_null(), "{worker}");
    client.close();
}

#[test]
fn worker_notes_show_in_activity_and_log() {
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
        "Ghi chú tiến độ",
        json!([{ "key": "n", "title": "Việc ghi chú", "spec": "Ghi chú tiến độ." }]),
    );
    let snapshot = run_of(&mut client, &run_id);
    let task_id = task_titled(&snapshot, "Việc ghi chú").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    let release = release_flag();
    mock_worker.set_steps(vec![
        note_step("Đang dựng biểu mẫu"),
        MockStep::WaitFor(release, "xong".to_string()),
    ]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "shared",
        vec![],
    );
    let worker = wait_worker(&mut client, &run_id, "Việc ghi chú", |worker| {
        worker["activity"] == "Đang dựng biểu mẫu"
    });
    assert_eq!(worker["state"], "running", "{worker}");
    let worker_id = worker["worker_id"].as_str().expect("worker id").to_string();
    let texts = event_logged_texts(&mut client, &worker_id);
    assert!(
        texts.iter().any(|text| text == "Đang dựng biểu mẫu"),
        "worker log: {texts:?}"
    );
    client.close();
}

#[test]
fn usage_call_names_the_task_not_the_worker_session() {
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
        "Tên việc trong sổ chi phí",
        json!([{ "key": "u", "title": "Việc dùng model", "spec": "Gọi model rồi xong." }]),
    );
    let snapshot = run_of(&mut client, &run_id);
    let task_id = task_titled(&snapshot, "Việc dùng model").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    mock_worker.set_steps(vec![done_step(
        "succeeded",
        "Đã gọi model xong. Không còn gì.",
    )]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "shared",
        vec![],
    );
    let worker = wait_worker(&mut client, &run_id, "Việc dùng model", |worker| {
        worker["state"] == "succeeded"
    });
    let worker_session = worker["session_id"]
        .as_str()
        .expect("worker session")
        .to_string();
    let mut items = Vec::new();
    wait_until(Duration::from_secs(10), || {
        let page = client.call(
            "usage.call.list",
            json!({
                "from_ms": 0,
                "to_ms": now_ms() + 60_000,
                "session_id": worker_session,
            }),
        );
        items = page["items"].as_array().cloned().unwrap_or_default();
        !items.is_empty()
    });
    let call = &items[0];
    assert_eq!(call["caller"]["kind"], "worker", "{call}");
    assert_eq!(call["caller"]["name"], "Việc dùng model", "{call}");
    assert!(
        !call["caller"]["name"]
            .as_str()
            .unwrap_or_default()
            .contains("Worker disp_"),
        "{call}"
    );
    client.close();
}

#[test]
fn user_stop_shows_readable_reason() {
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
        "Người dùng dừng",
        json!([{ "key": "s", "title": "Dừng tay", "spec": "Chờ." }]),
    );
    let snapshot = run_of(&mut client, &run_id);
    let task_id = task_titled(&snapshot, "Dừng tay").expect("task")["task_id"]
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
    let worker = wait_worker(&mut client, &run_id, "Dừng tay", |worker| {
        worker["state"] == "running"
    });
    let worker_id = worker["worker_id"].as_str().expect("worker id").to_string();
    client.call(
        "orchestration.worker.stop",
        json!({ "worker_id": worker_id }),
    );
    let stopped = wait_worker(&mut client, &run_id, "Dừng tay", |worker| {
        worker["state"] == "stopped"
    });
    assert_eq!(stopped["activity"], "Bạn đã dừng", "{stopped}");
    let texts = event_logged_texts(&mut client, &worker_id);
    assert!(texts.iter().any(|text| text == "Bạn đã dừng"), "{texts:?}");
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("stopped by coordinator")),
        "{texts:?}"
    );
    client.close();
}

#[test]
fn coordinator_stop_shows_readable_reason() {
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
        "Agent chính dừng",
        json!([{ "key": "s", "title": "Dừng bởi agent", "spec": "Chờ." }]),
    );
    let snapshot = run_of(&mut client, &run_id);
    let task_id = task_titled(&snapshot, "Dừng bởi agent").expect("task")["task_id"]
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
        "worktree",
        vec![],
    );
    let worker = wait_worker(&mut client, &run_id, "Dừng bởi agent", |worker| {
        worker["state"] == "running"
    });
    let worker_id = worker["worker_id"].as_str().expect("worker id").to_string();
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool("orch_stop", json!({ "dispatch_id": worker_id }))]),
            MockStep::Text("stopped".to_string()),
        ],
    );
    client.call(
        "turn.start",
        json!({ "session_id": coord, "content": [{ "type": "text", "text": "dừng worker" }] }),
    );
    let stopped = wait_worker(&mut client, &run_id, "Dừng bởi agent", |worker| {
        worker["state"] == "stopped"
    });
    assert_eq!(stopped["activity"], "Agent chính đã dừng", "{stopped}");
    let texts = event_logged_texts(&mut client, &worker_id);
    assert!(
        texts.iter().any(|text| text == "Agent chính đã dừng"),
        "{texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("stopped by coordinator")),
        "{texts:?}"
    );
    client.close();
}

#[test]
fn turn_cap_shows_readable_reason() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = profile_with_orchestration(mock_coord.port, mock_worker.port, Some(1));
    let workspace = git_workspace();
    let (mut client, workspace_id, coord) = open_coordinator(&profile, workspace.path());
    let run_id = plan_tasks(
        &mut client,
        &coord,
        &mock_coord,
        &workspace_id,
        "Hết lượt",
        json!([{ "key": "t", "title": "Hết lượt", "spec": "Chạy quá giới hạn." }]),
    );
    let snapshot = run_of(&mut client, &run_id);
    let task_id = task_titled(&snapshot, "Hết lượt").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    mock_worker.set_steps(vec![note_step("một bước")]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "shared",
        vec![],
    );
    let failed = wait_worker(&mut client, &run_id, "Hết lượt", |worker| {
        worker["state"] == "failed"
    });
    assert_eq!(failed["activity"], "Dừng vì đã chạy đủ 1 lượt", "{failed}");
    let worker_id = failed["worker_id"].as_str().expect("worker id").to_string();
    let texts = event_logged_texts(&mut client, &worker_id);
    assert!(
        texts.iter().any(|text| text == "Dừng vì đã chạy đủ 1 lượt"),
        "{texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("turn cap")),
        "{texts:?}"
    );
    client.close();
}

#[test]
fn worker_approval_shows_task_command_and_main_session() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = profile_with_orchestration(mock_coord.port, mock_worker.port, None);
    let (root, workspace, remote) = git_workspace_with_remote();
    let (mut client, workspace_id, coord) = open_coordinator(&profile, &workspace);
    let run_id = plan_tasks(
        &mut client,
        &coord,
        &mock_coord,
        &workspace_id,
        "Duyệt git push",
        json!([{ "key": "g", "title": "Khảo sát", "spec": "Đẩy nhánh lên remote." }]),
    );
    let snapshot = run_of(&mut client, &run_id);
    let task_id = task_titled(&snapshot, "Khảo sát").expect("task")["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    let push = || {
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "git push origin HEAD:refs/heads/worker-try" }),
        )])
    };
    mock_worker.set_steps(vec![
        push(),
        push(),
        done_step("succeeded", "Đã đẩy nhánh. Không còn gì."),
    ]);
    start_worker(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "mock-worker",
        "worktree",
        vec![],
    );
    let mut approval = Value::Null;
    wait_until(Duration::from_secs(30), || {
        let page = client.call("approval.list", json!({ "state": "pending" }));
        if let Some(first) = page["items"].as_array().and_then(|items| items.first()) {
            approval = first.clone();
            return true;
        }
        false
    });
    let approval_id = approval["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    assert_eq!(approval["category"], "git_remote_or_reset", "{approval}");
    assert_eq!(approval["source"]["label"], "Khảo sát", "{approval}");
    assert_eq!(
        approval["source"]["workspace_id"], workspace_id,
        "{approval}"
    );
    assert_eq!(approval["source"]["session_id"], coord, "{approval}");
    assert_eq!(
        approval["source"]["orchestration_run_id"], run_id,
        "{approval}"
    );
    let worker_id = approval["source"]["worker_id"]
        .as_str()
        .expect("worker id")
        .to_string();
    let command = approval["command"].as_str().expect("command");
    assert_eq!(
        command.trim(),
        "git push origin HEAD:refs/heads/worker-try",
        "{approval}"
    );
    assert!(!command.contains("Git Bash"), "{approval}");
    let summary = approval["summary"].as_str().expect("summary");
    assert!(
        !summary.contains('\n'),
        "summary must be one short sentence: {approval}"
    );
    assert!(!summary.contains("Git Bash"), "{approval}");
    assert!(summary.chars().count() < 200, "{approval}");

    let snap = wait_tasks(&mut client, &run_id, |snap| {
        workers(snap).iter().any(|worker| {
            worker["worker_id"] == worker_id.as_str() && worker["state"] == "waiting_user"
        })
    });
    assert_eq!(snap["run"]["state"], "waiting_user", "{snap}");

    let notes = client.call("notification.list", json!({}));
    let note = notes["items"]
        .as_array()
        .expect("notifications")
        .iter()
        .find(|item| {
            item["target"]["type"] == "approval"
                && item["target"]["approval_id"] == approval_id.as_str()
        })
        .expect("approval notification");
    assert_eq!(note["target"]["session_id"], coord, "{note}");
    assert_eq!(note["workspace_id"], workspace_id, "{note}");

    let before = remote_refs(&remote);
    client.call(
        "approval.decide",
        json!({ "approval_id": approval_id, "decision": "allow" }),
    );
    let finished = wait_tasks(&mut client, &run_id, |snap| {
        task_titled(snap, "Khảo sát").is_some_and(|task| task["state"] == "completed")
            && workers(snap).iter().any(|worker| {
                worker["worker_id"] == worker_id.as_str() && worker["state"] == "succeeded"
            })
    });
    assert!(finished["tasks"].is_array(), "{finished}");
    wait_until(Duration::from_secs(10), || remote_refs(&remote) != before);
    drop(root);
    client.close();
}
