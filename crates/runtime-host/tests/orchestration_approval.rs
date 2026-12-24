//! F11 (TASK-ORCH-011): coordinator and human approval of worker permission
//! asks through the real host binary with mock providers.

mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code, tool,
};
use serde_json::{Value, json};

fn set_mock_credentials(host: &mut HostProcess) {
    for provider in ["mock-coord", "mock-worker", "mock-worker-b"] {
        let res = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(res.get("error").is_none(), "{provider}: {res}");
    }
}

fn enable_orchestration(host: &mut HostProcess, extra: Value) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    let mut orchestration = json!({ "enabled": true, "min_free_disk_gb": 0 });
    if let (Some(target), Some(extra)) = (orchestration.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    settings["orchestration"] = orchestration;
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn spawn_setup(
    profile: &ProfileFixture,
    workspace: &Path,
    orchestration_extra: Value,
) -> (HostProcess, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    set_mock_credentials(&mut host);
    enable_orchestration(&mut host, orchestration_extra);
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
    let coord = created["result"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    (host, coord)
}

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn delete_patch(path: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "apply_patch",
        json!({ "patch": format!("*** Begin Patch\n*** Delete File: {path}\n*** End Patch") }),
    )])
}

fn done_call(summary: &str, files: &[&str]) -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "orch_done",
        json!({ "outcome": "succeeded", "summary": summary, "files_modified": files }),
    )])
}

fn plan_tasks(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    tasks: Value,
) -> (String, Vec<String>) {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "objective": "F11 approval test", "tasks": tasks }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    host.prompt(coord, "plan");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    let runs = host.request("orch/run.list", json!({}));
    let runs = runs["result"]["runs"].as_array().expect("runs");
    let run_id = runs[0]["id"].as_str().expect("run id").to_string();
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let task_ids = detail["result"]["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| task["id"].as_str().expect("task id").to_string())
        .collect();
    (run_id, task_ids)
}

fn start_task(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    task_id: &str,
    model_ref: &str,
) {
    start_task_iso(host, coord, mock_coord, task_id, model_ref, "shared");
}

fn start_task_iso(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    task_id: &str,
    model_ref: &str,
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
                    "model_ref": model_ref,
                    "isolation": isolation
                }),
            )]),
            MockStep::Text("started".to_string()),
        ],
    );
    host.prompt(coord, "start");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
}

fn messages(host: &mut HostProcess, run_id: &str) -> Vec<Value> {
    let listed = host.request("orch/message.list", json!({ "run_id": run_id }));
    assert!(listed.get("error").is_none(), "{listed}");
    listed["result"]["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn wait_for_approval_message(host: &mut HostProcess, run_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let list = messages(host, run_id);
        if let Some(message) = list
            .iter()
            .find(|message| message["kind"] == "approval" && message["from"] == "system")
        {
            return message.clone();
        }
        assert!(Instant::now() < deadline, "no approval message: {list:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn approvals(host: &mut HostProcess) -> Vec<Value> {
    let listed = host.request("approvals/list", json!({}));
    assert!(listed.get("error").is_none(), "{listed}");
    listed["result"]["approvals"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn wait_approvals(host: &mut HostProcess, predicate: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let list = approvals(host);
        if predicate(&list) {
            return list;
        }
        assert!(
            Instant::now() < deadline,
            "approvals predicate timed out: {list:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_run_terminal(host: &mut HostProcess, run_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let response = host.request("orch/run.get", json!({ "run_id": run_id }));
        let detail = response["result"].clone();
        let dispatches = detail["dispatches"].as_array().cloned().unwrap_or_default();
        if !dispatches.is_empty()
            && dispatches.iter().all(|dispatch| {
                matches!(
                    dispatch["state"].as_str(),
                    Some("completed" | "failed" | "circuit_broken")
                )
            })
        {
            return detail;
        }
        assert!(Instant::now() < deadline, "run did not settle: {detail}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn prompt_coordinator_tool(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    args: Value,
) {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool("orch_reply", args)]),
            MockStep::Text("noted".to_string()),
        ],
    );
    host.prompt(coord, "reply");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
}

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    use std::os::windows::process::CommandExt as _;
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("fixture dir");
        }
        fs::write(&target, content).expect("fixture file");
    }
    let run = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command
            .creation_flags(0x08000000)
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        let status = command.status().expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet"]);
    run(&["config", "core.autocrlf", "false"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

/// Waits for the coordinator wake turn caused by the approval mail to finish
/// (the mock's fallback step only acknowledges it), then prompts the
/// coordinator with the dynamic message id so the mock can call `orch_reply`.
fn prompt_coordinator_reply(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    message_id: &str,
    decision: &str,
    body: &str,
) {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_reply",
                json!({ "message_id": message_id, "decision": decision, "body": body }),
            )]),
            MockStep::Text("noted".to_string()),
        ],
    );
    host.prompt(coord, "reply to approval");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
}

/// Waits for the coordinator wake turn caused by the approval mail to finish
/// (the mock's fallback step only acknowledges it), then prompts the
/// coordinator with the dynamic message id so the mock can call `orch_reply`.
fn coordinator_reply(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    message_id: &str,
    decision: &str,
    body: &str,
) {
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    prompt_coordinator_reply(host, coord, mock_coord, message_id, decision, body);
}

fn set_judge(host: &mut HostProcess, verdict: Value) {
    let response = host.request(
        "debug/set_test_safety_verdict",
        json!({ "verdict": verdict }),
    );
    assert!(response.get("error").is_none(), "{response}");
}

fn last_request(mock: &MockProvider) -> String {
    mock.requests()
        .last()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// Every audit record written by the host, flattened.
fn audit_records(profile: &ProfileFixture) -> Vec<Value> {
    let dir = profile.root().join("audit");
    let mut records = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return records;
    };
    for entry in entries.flatten() {
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                records.push(value);
            }
        }
    }
    records
}

fn permission_audits(profile: &ProfileFixture) -> Vec<Value> {
    audit_records(profile)
        .into_iter()
        .filter(|record| record["kind"] == "permission")
        .collect()
}

#[test]
fn f11_1_coordinator_allow_deletes_file_and_audits_once() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("old.txt", "delete me\n"), ("keep.txt", "keep\n")]);
    mock_worker.set_steps(vec![
        delete_patch("old.txt"),
        delete_patch("old.txt"),
        done_call(
            "Deleted old.txt. The approval flow worked. Nothing is left.",
            &["old.txt"],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete old.txt", "spec": "Delete old.txt in the workspace." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    assert_eq!(approval["from"], "system");
    assert!(approval["dispatch_id"].is_string(), "{approval}");
    let body = approval["body"].as_str().unwrap();
    assert!(body.contains("scope: coordinator"), "{body}");
    assert!(body.contains("category: delete"), "{body}");
    assert!(body.contains("decision: \"allow\" | \"deny\""), "{body}");
    // While waiting for the reply the worker makes no new model request.
    assert_eq!(mock_worker.requests().len(), 1);

    let pending = wait_approvals(&mut host, |list| list.len() == 1);
    assert_eq!(pending[0]["dispatch_id"], approval["dispatch_id"]);
    assert_eq!(pending[0]["run_id"], run_id);
    assert_eq!(pending[0]["category"], "delete");

    set_judge(&mut host, json!("allow"));
    coordinator_reply(
        &mut host,
        &coord,
        &mock_coord,
        &message_id,
        "allow",
        "approved",
    );

    let detail = wait_run_terminal(&mut host, &run_id);
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "completed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "succeeded", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    assert!(!workspace.path().join("old.txt").exists());

    let list = messages(&mut host, &run_id);
    let approvals_mail: Vec<&Value> = list.iter().filter(|m| m["kind"] == "approval").collect();
    assert_eq!(approvals_mail.len(), 1, "{list:?}");
    let answers: Vec<&Value> = list.iter().filter(|m| m["kind"] == "answer").collect();
    assert_eq!(answers.len(), 1, "{list:?}");
    assert_eq!(answers[0]["from"], "coordinator");
    assert_eq!(answers[0]["thread_id"], approval["id"]);
    let answer_body = answers[0]["body"].as_str().unwrap();
    assert!(
        answer_body.starts_with("Approval granted (delete)"),
        "{answer_body}"
    );
    assert!(
        answer_body.contains("Approved by coordinator"),
        "{answer_body}"
    );
    assert!(
        answer_body.contains("Retry the action now"),
        "{answer_body}"
    );

    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    let data = &audits[0]["data"];
    assert_eq!(data["approver"], "coordinator");
    assert_eq!(data["decision"], "allow");
    assert_eq!(data["dispatch_id"], approval["dispatch_id"]);
    assert_eq!(data["run_id"], run_id);
    assert_eq!(data["category"], "delete");
    assert_eq!(data["judge"]["verdict"], "allow");
    assert_eq!(data["judge"]["fail_closed"], false);
    let judge_records = audit_records(&profile)
        .into_iter()
        .filter(|record| record["kind"] == "safety_verdict")
        .count();
    assert_eq!(judge_records, 0, "judge must not write its own audit row");
    assert!(approvals(&mut host).is_empty());

    // Worker history: paused tool result, granted answer, then retry + done.
    let requests = mock_worker.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    let second = requests[1].to_string();
    assert!(
        second.contains("Tool call paused: waiting for permission approval (delete)."),
        "{second}"
    );
    assert!(second.contains("Approval granted (delete)"), "{second}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_2_coordinator_deny_keeps_file_without_judge() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("keep.txt", "keep\n")]);
    mock_worker.set_steps(vec![
        delete_patch("keep.txt"),
        done_call("Deleted nothing because the coordinator denied it. The file is untouched. Nothing is left.", &[]),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete keep.txt", "spec": "Delete keep.txt." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    coordinator_reply(
        &mut host,
        &coord,
        &mock_coord,
        &message_id,
        "deny",
        "không xóa",
    );

    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    assert!(workspace.path().join("keep.txt").exists());

    let request_after = mock_worker.requests()[1].to_string();
    assert!(
        request_after.contains("Approval denied (delete)"),
        "{request_after}"
    );
    assert!(request_after.contains("không xóa"), "{request_after}");

    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "coordinator");
    assert_eq!(audits[0]["data"]["decision"], "deny");
    assert!(audits[0]["data"].get("judge").is_none(), "{:?}", audits[0]);
    assert_eq!(audits[0]["data"]["reason"], "không xóa");
    assert!(approvals(&mut host).is_empty());
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_3_judge_block_and_error_fail_closed_into_deny() {
    for (verdict, fail_closed) in [("block", false), ("error", true)] {
        let mock_coord = MockProvider::start(vec![]);
        let mock_worker = MockProvider::start(vec![]);
        let profile = ProfileFixture::new();
        profile.write_catalog(&[
            ("mock-coord".to_string(), mock_coord.port),
            ("mock-worker".to_string(), mock_worker.port),
        ]);
        let workspace = WorkspaceFixture::new(&[("keep.txt", "keep\n")]);
        mock_worker.set_steps(vec![
            delete_patch("keep.txt"),
            done_call(
                "Saw the denied approval. The file remains. Nothing is left.",
                &[],
            ),
            MockStep::Text("idle".to_string()),
        ]);
        let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
        let (run_id, tasks) = plan_tasks(
            &mut host,
            &coord,
            &mock_coord,
            json!([{ "key": "a", "title": "Delete keep.txt", "spec": "Delete keep.txt." }]),
        );
        start_task(
            &mut host,
            &coord,
            &mock_coord,
            &tasks[0],
            "mock-worker/mock-worker",
        );
        let approval = wait_for_approval_message(&mut host, &run_id);
        let message_id = approval["id"].as_str().unwrap().to_string();
        set_judge(&mut host, json!(verdict));
        coordinator_reply(
            &mut host,
            &coord,
            &mock_coord,
            &message_id,
            "allow",
            "please",
        );

        let detail = wait_run_terminal(&mut host, &run_id);
        assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
        assert!(workspace.path().join("keep.txt").exists());
        let worker_after = mock_worker.requests()[1].to_string();
        assert!(
            worker_after.contains("Approval denied (delete)"),
            "{worker_after}"
        );
        assert!(
            worker_after.contains("G7 safety judge blocked"),
            "{worker_after}"
        );

        let audits = permission_audits(&profile);
        assert_eq!(audits.len(), 1, "{verdict}: {audits:?}");
        let data = &audits[0]["data"];
        assert_eq!(data["approver"], "coordinator");
        assert_eq!(data["decision"], "deny");
        assert_eq!(data["judge"]["verdict"], "block", "{verdict}: {data}");
        assert_eq!(
            data["judge"]["fail_closed"], fail_closed,
            "{verdict}: {data}"
        );
        assert!(
            data["reason"]
                .as_str()
                .unwrap()
                .starts_with("G7 safety judge blocked:"),
            "{data}"
        );
        // Coordinator got the denied answer back as the tool result.
        let coordinator_after = last_request(&mock_coord);
        assert!(
            coordinator_after.contains("Approval denied (delete)"),
            "{coordinator_after}"
        );
        assert!(approvals(&mut host).is_empty());
        assert_eq!(host.shutdown().code(), Some(0));
    }
}

#[test]
fn f11_4_human_decide_wins_and_late_coordinator_gets_answer_conflict() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("old.txt", "delete me\n")]);
    mock_worker.set_steps(vec![
        delete_patch("old.txt"),
        delete_patch("old.txt"),
        done_call(
            "Deleted old.txt after the human allowed it. Nothing is left.",
            &["old.txt"],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete old.txt", "spec": "Delete old.txt." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    // Coordinator acknowledges the wake mail but does not decide yet.
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let pending = wait_approvals(&mut host, |list| list.len() == 1);
    let entry = &pending[0];
    assert_eq!(entry["dispatch_id"], approval["dispatch_id"]);
    assert_eq!(entry["run_id"], run_id);

    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": entry["run_id"],
            "action_key": entry["action_key"],
            "dispatch_id": entry["dispatch_id"],
            "decision": "allow",
            "comment": "hãy xóa cẩn thận"
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    assert_eq!(decided["result"]["state"], "running", "{decided}");
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    assert!(!workspace.path().join("old.txt").exists());
    let answers: Vec<Value> = messages(&mut host, &run_id)
        .into_iter()
        .filter(|message| message["kind"] == "answer")
        .collect();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0]["from"], "human");
    assert!(
        answers[0]["body"]
            .as_str()
            .is_some_and(|body| body.contains("hãy xóa cẩn thận")),
        "{answers:?}"
    );

    // Late coordinator allow on the already-decided approval: answer_conflict.
    coordinator_reply(&mut host, &coord, &mock_coord, &message_id, "allow", "late");
    let coordinator_after = last_request(&mock_coord);
    assert!(
        coordinator_after.contains("answer_conflict"),
        "{coordinator_after}"
    );
    // Second human decision also conflicts.
    let again = host.request(
        "approvals/decide",
        json!({
            "run_id": entry["run_id"],
            "action_key": entry["action_key"],
            "dispatch_id": entry["dispatch_id"],
            "decision": "deny"
        }),
    );
    assert_eq!(error_code(&again), "answer_conflict", "{again}");

    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "allow");
    assert_eq!(audits[0]["data"]["reason"], "hãy xóa cẩn thận");
    assert!(audits[0]["data"].get("judge").is_none(), "{:?}", audits[0]);
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_4b_orch_message_reply_is_human_without_toggle_scope_or_judge() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    // A human-only secret file read: the coordinator toggle is off and the
    // judge seam is blocked, yet the human RPC must still allow it.
    let workspace = WorkspaceFixture::new(&[(".env", "SECRET_TOKEN=abc123\n")]);
    mock_worker.set_steps(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        done_call(
            "Read .env after the human allowed it. The secret was seen. Nothing is left.",
            &[],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(
        &profile,
        workspace.path(),
        json!({ "coordinator_can_approve": false }),
    );
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Read .env", "spec": "Read .env." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    let body = approval["body"].as_str().unwrap();
    assert!(body.contains("scope: human_only (secret file)"), "{body}");
    set_judge(&mut host, json!("block"));
    let pending = wait_approvals(&mut host, |list| list.len() == 1);
    assert_eq!(pending[0]["dispatch_id"], approval["dispatch_id"]);
    assert_eq!(pending[0]["category"], "secret_file");

    let params = json!({
        "message_id": message_id,
        "body": "human ok",
        "request_id": "rpc-1",
        "decision": "allow"
    });
    let replied = host.request("orch/message.reply", params.clone());
    assert!(replied.get("error").is_none(), "{replied}");
    assert_eq!(replied["result"]["message"]["from"], "human", "{replied}");
    assert_eq!(replied["result"]["message"]["kind"], "answer", "{replied}");
    let answer_id = replied["result"]["message"]["id"].clone();
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    let worker_requests = mock_worker.requests();
    assert_eq!(worker_requests.len(), 3, "{worker_requests:?}");
    assert!(
        worker_requests[2]
            .to_string()
            .contains("SECRET_TOKEN=abc123"),
        "{}",
        worker_requests[2]
    );

    // Replaying the same request_id returns the stored answer.
    let replayed = host.request("orch/message.reply", params.clone());
    assert!(replayed.get("error").is_none(), "{replayed}");
    assert_eq!(replayed["result"]["message"]["id"], answer_id);
    // Same request_id with a different payload conflicts.
    let mut changed = params.clone();
    changed["body"] = json!("different reason");
    let conflict = host.request("orch/message.reply", changed);
    assert_eq!(error_code(&conflict), "request_conflict", "{conflict}");
    // A different request_id loses to the first answer.
    let mut second = params;
    second["request_id"] = json!("rpc-2");
    let late = host.request("orch/message.reply", second);
    assert_eq!(error_code(&late), "answer_conflict", "{late}");

    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    let data = &audits[0]["data"];
    assert_eq!(data["approver"], "human");
    assert_eq!(data["decision"], "allow");
    assert!(data.get("judge").is_none(), "{data}");
    assert_eq!(data["scope"], "human_only");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_5_toggle_off_blocks_coordinator_allow_and_reenable_applies_immediately() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("old.txt", "delete me\n")]);
    mock_worker.set_steps(vec![
        delete_patch("old.txt"),
        delete_patch("old.txt"),
        done_call(
            "Deleted old.txt after the toggle was re-enabled. Nothing is left.",
            &["old.txt"],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(
        &profile,
        workspace.path(),
        json!({ "coordinator_can_approve": false }),
    );
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete old.txt", "spec": "Delete old.txt." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    coordinator_reply(
        &mut host,
        &coord,
        &mock_coord,
        &message_id,
        "allow",
        "first try",
    );
    let coordinator_after = last_request(&mock_coord);
    assert!(
        coordinator_after.contains("coordinator approval is disabled"),
        "{coordinator_after}"
    );
    assert_eq!(approvals(&mut host).len(), 1);
    assert!(workspace.path().join("old.txt").exists());
    assert!(permission_audits(&profile).is_empty());
    assert_eq!(mock_worker.requests().len(), 1);

    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"] = json!({ "enabled": true, "coordinator_can_approve": true });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
    set_judge(&mut host, json!("allow"));
    prompt_coordinator_reply(
        &mut host,
        &coord,
        &mock_coord,
        &message_id,
        "allow",
        "second try",
    );

    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    assert!(!workspace.path().join("old.txt").exists());
    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "coordinator");
    assert_eq!(audits[0]["data"]["decision"], "allow");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_6_secret_file_is_human_only_and_human_allow_reads_it() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[(".env", "SECRET_TOKEN=abc123\n")]);
    mock_worker.set_steps(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        done_call(
            "Read .env after the human allowed it. The secret was seen. Nothing is left.",
            &[],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Read .env", "spec": "Read .env." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    assert!(
        approval["body"]
            .as_str()
            .unwrap()
            .contains("scope: human_only (secret file)"),
        "{approval}"
    );
    set_judge(&mut host, json!("allow"));
    coordinator_reply(
        &mut host,
        &coord,
        &mock_coord,
        &message_id,
        "allow",
        "coordinator try",
    );
    let coordinator_after = last_request(&mock_coord);
    assert!(
        coordinator_after.contains("policy_denied") && coordinator_after.contains("secret file"),
        "{coordinator_after}"
    );
    assert!(
        approval["body"]
            .as_str()
            .unwrap()
            .find("SECRET_TOKEN")
            .is_none()
    );
    assert_eq!(approvals(&mut host).len(), 1);
    assert!(permission_audits(&profile).is_empty());
    assert_eq!(mock_worker.requests().len(), 1);
    let pending = approvals(&mut host);
    let entry = &pending[0];
    assert_eq!(entry["category"], "secret_file");
    assert!(entry["dispatch_id"].is_string(), "{entry}");
    assert!(!entry.to_string().contains("SECRET_TOKEN"), "{entry}");

    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": entry["run_id"],
            "action_key": entry["action_key"],
            "dispatch_id": entry["dispatch_id"],
            "decision": "allow"
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    let worker_requests = mock_worker.requests();
    assert!(
        worker_requests[2]
            .to_string()
            .contains("SECRET_TOKEN=abc123"),
        "{}",
        worker_requests[2]
    );
    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "allow");
    assert!(audits[0]["data"].get("judge").is_none(), "{:?}", audits[0]);
    assert!(
        !audits[0].to_string().contains("SECRET_TOKEN"),
        "{:?}",
        audits[0]
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_6b_hard_deny_never_creates_an_approval() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[
        (".git/config", "[core]\n\trepositoryformatversion = 0\n"),
        ("README.md", "hello\n"),
    ]);
    mock_worker.set_steps(vec![
        delete_patch(".git/config"),
        done_call(
            "Policy blocked deleting .git/config. Nothing changed. Nothing is left.",
            &[],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete .git/config", "spec": "Delete .git/config." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    let list = messages(&mut host, &run_id);
    assert!(
        list.iter().all(|message| message["kind"] != "approval"),
        "hard deny must not create approval mail: {list:?}"
    );
    assert!(approvals(&mut host).is_empty());
    assert!(permission_audits(&profile).is_empty());
    assert!(workspace.path().join(".git").join("config").exists());
    let worker_after = mock_worker.requests()[1].to_string();
    assert!(
        worker_after.contains("Bị chặn bởi chính sách"),
        "{worker_after}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_9_stop_while_waiting_cancels_the_request() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("old.txt", "delete me\n")]);
    mock_worker.set_steps(vec![
        delete_patch("old.txt"),
        delete_patch("old.txt"),
        done_call(
            "Should not run. The worker was stopped. Nothing is left.",
            &[],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete old.txt", "spec": "Delete old.txt." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    let dispatch_id = approval["dispatch_id"].as_str().unwrap().to_string();
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    wait_approvals(&mut host, |list| list.len() == 1);
    let stopped = host.request(
        "orch/worker.stop",
        json!({ "dispatch_id": dispatch_id, "request_id": "stop-1" }),
    );
    assert!(stopped.get("error").is_none(), "{stopped}");
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(
        detail["dispatches"][0]["worker"]["state"], "stopped",
        "{detail}"
    );
    assert!(approvals(&mut host).is_empty());
    assert!(permission_audits(&profile).is_empty());
    assert_eq!(mock_worker.requests().len(), 1);
    assert!(workspace.path().join("old.txt").exists());

    // A late coordinator allow gets answer_conflict.
    coordinator_reply(
        &mut host,
        &coord,
        &mock_coord,
        &message_id,
        "allow",
        "too late",
    );
    let coordinator_after = last_request(&mock_coord);
    assert!(
        coordinator_after.contains("answer_conflict"),
        "{coordinator_after}"
    );
    assert!(permission_audits(&profile).is_empty());
    assert!(workspace.path().join("old.txt").exists());
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_13_two_dispatches_same_action_key_require_dispatch_id() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker_a = MockProvider::start(vec![]);
    let mock_worker_b = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker_a.port),
        ("mock-worker-b".to_string(), mock_worker_b.port),
    ]);
    // Two worktree workers delete the same relative file: PH10 serializes
    // shared workers on one workspace, so worktree keeps both concurrent.
    let repo = git_repo(&[("tmp.txt", "delete me\n"), ("README.md", "hello\n")]);
    let worker_steps = vec![
        delete_patch("tmp.txt"),
        delete_patch("tmp.txt"),
        done_call(
            "Deleted tmp.txt after the human allowed it. Nothing is left.",
            &["tmp.txt"],
        ),
        MockStep::Text("idle".to_string()),
    ];
    mock_worker_a.set_steps(worker_steps.clone());
    mock_worker_b.set_steps(worker_steps);
    let (mut host, coord) = spawn_setup(&profile, repo.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "a", "title": "Delete tmp.txt A", "spec": "Delete tmp.txt." },
            { "key": "b", "title": "Delete tmp.txt B", "spec": "Delete tmp.txt." }
        ]),
    );
    start_task_iso(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
        "worktree",
    );
    start_task_iso(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[1],
        "mock-worker-b/mock-worker-b",
        "worktree",
    );
    let pending = wait_approvals(&mut host, |list| list.len() == 2);
    let key = pending[0]["action_key"].as_str().unwrap().to_string();
    assert_eq!(pending[1]["action_key"], key, "{pending:?}");
    let dispatch_a = pending[0]["dispatch_id"].as_str().unwrap().to_string();
    let dispatch_b = pending[1]["dispatch_id"].as_str().unwrap().to_string();
    assert_ne!(dispatch_a, dispatch_b, "{pending:?}");

    // Without dispatch_id two rows matching (run_id, action_key) are ambiguous.
    let ambiguous = host.request(
        "approvals/decide",
        json!({ "run_id": run_id, "action_key": key, "decision": "allow" }),
    );
    assert_eq!(error_code(&ambiguous), "invalid_params", "{ambiguous}");

    let first = host.request(
        "approvals/decide",
        json!({
            "run_id": run_id,
            "action_key": key,
            "dispatch_id": dispatch_a,
            "decision": "allow"
        }),
    );
    assert!(first.get("error").is_none(), "{first}");
    let remaining = wait_approvals(&mut host, |list| list.len() == 1);
    assert_eq!(remaining[0]["dispatch_id"], dispatch_b, "{remaining:?}");
    let second = host.request(
        "approvals/decide",
        json!({
            "run_id": run_id,
            "action_key": key,
            "dispatch_id": dispatch_b,
            "decision": "allow"
        }),
    );
    assert!(second.get("error").is_none(), "{second}");
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(
        detail["dispatches"].as_array().unwrap().len(),
        2,
        "{detail}"
    );
    assert!(
        detail["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|dispatch| matches!(
                dispatch["state"].as_str(),
                Some("completed" | "failed" | "circuit_broken")
            )),
        "{detail}"
    );
    assert_eq!(approvals(&mut host).len(), 0);
    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 2, "{audits:?}");
    let mut audited: Vec<&str> = audits
        .iter()
        .map(|record| record["data"]["dispatch_id"].as_str().unwrap())
        .collect();
    audited.sort_unstable();
    let mut expected = vec![dispatch_a.as_str(), dispatch_b.as_str()];
    expected.sort_unstable();
    assert_eq!(audited, expected);
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_7_outside_workspace_delete_is_human_only() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let outside = tempfile::tempdir().expect("outside temp");
    let outside_file = outside.path().join("outside.txt");
    fs::write(&outside_file, "outside\n").expect("outside file");
    let command = format!("del /q \"{}\"", outside_file.display());
    let args = json!({ "command": command, "shell": "cmd" });
    mock_worker.set_steps(vec![
        MockStep::ToolCalls(vec![tool("run_command", args.clone())]),
        MockStep::ToolCalls(vec![tool("run_command", args.clone())]),
        done_call(
            "Deleted outside.txt after the human allowed it. Nothing is left.",
            &[],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete outside", "spec": "Run the delete command." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    let body = approval["body"].as_str().unwrap();
    assert!(body.contains("scope: human_only"), "{body}");
    // The coordinator cannot approve outside-workspace actions.
    set_judge(&mut host, json!("allow"));
    coordinator_reply(&mut host, &coord, &mock_coord, &message_id, "allow", "try");
    let coordinator_after = last_request(&mock_coord);
    assert!(
        coordinator_after.contains("policy_denied")
            && coordinator_after.contains("outside workspace"),
        "{coordinator_after}"
    );
    assert!(outside_file.exists());
    assert_eq!(approvals(&mut host).len(), 1);
    assert!(permission_audits(&profile).is_empty());

    let pending = approvals(&mut host);
    let entry = &pending[0];
    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": entry["run_id"],
            "action_key": entry["action_key"],
            "dispatch_id": entry["dispatch_id"],
            "decision": "allow"
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    assert!(
        !outside_file.exists(),
        "human approval must run the command"
    );
    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "allow");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_10_restart_while_waiting_cancels_the_pending_approval() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let repo = git_repo(&[("old.txt", "delete me\n"), ("README.md", "hello\n")]);
    mock_worker.set_steps(vec![
        delete_patch("old.txt"),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, repo.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete old.txt", "spec": "Delete old.txt." }]),
    );
    start_task_iso(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
        "worktree",
    );
    let _approval = wait_for_approval_message(&mut host, &run_id);
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    wait_approvals(&mut host, |list| list.len() == 1);
    host.kill();

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut state = String::new();
    let mut approvals_left = 1usize;
    while Instant::now() < deadline {
        let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
        state = detail["result"]["dispatches"][0]["worker"]["state"]
            .as_str()
            .unwrap_or("")
            .to_string();
        approvals_left = approvals(&mut host).len();
        if state == "start_unknown" && approvals_left == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        state, "start_unknown",
        "worker must be fenced after restart"
    );
    assert_eq!(approvals_left, 0, "pending approval must be cancelled");
    assert!(permission_audits(&profile).is_empty());
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_11_worktree_worker_approval_and_merge() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let repo = git_repo(&[("old.txt", "delete me\n"), ("README.md", "hello\n")]);
    mock_worker.set_steps(vec![
        delete_patch("old.txt"),
        delete_patch("old.txt"),
        done_call(
            "Deleted old.txt in the worktree. The approval flow worked. Nothing is left.",
            &["old.txt"],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, repo.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete old.txt", "spec": "Delete old.txt in the worktree." }]),
    );
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": tasks[0],
                    "agent": "internal",
                    "model_ref": "mock-worker/mock-worker",
                    "isolation": "worktree"
                }),
            )]),
            MockStep::Text("started".to_string()),
        ],
    );
    host.prompt(&coord, "start");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    set_judge(&mut host, json!("allow"));
    coordinator_reply(
        &mut host,
        &coord,
        &mock_coord,
        &message_id,
        "allow",
        "approved in worktree",
    );
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    assert!(
        !repo.path().join("old.txt").exists(),
        "merge must apply the delete"
    );
    assert_eq!(permission_audits(&profile).len(), 1);
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_decision_is_structured_and_missing_decision_is_rejected() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("old.txt", "delete me\n")]);
    mock_worker.set_steps(vec![
        delete_patch("old.txt"),
        done_call(
            "The coordinator denied the delete. The file remains. Nothing is left.",
            &[],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete old.txt", "spec": "Delete old.txt." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

    // Missing decision on an approval is invalid_params and changes nothing.
    prompt_coordinator_tool(
        &mut host,
        &coord,
        &mock_coord,
        json!({ "message_id": message_id, "body": "allow" }),
    );
    let coordinator_after = last_request(&mock_coord);
    assert!(
        coordinator_after.contains("approval replies require decision"),
        "{coordinator_after}"
    );
    assert_eq!(approvals(&mut host).len(), 1);
    assert!(permission_audits(&profile).is_empty());
    // The RPC rejects a missing decision too.
    let rpc = host.request(
        "orch/message.reply",
        json!({ "message_id": message_id, "body": "allow", "request_id": "rpc-no-decision" }),
    );
    assert_eq!(error_code(&rpc), "invalid_params", "{rpc}");
    assert_eq!(approvals(&mut host).len(), 1);

    // Body text is only a reason: decision=deny with body "allow" denies.
    prompt_coordinator_reply(&mut host, &coord, &mock_coord, &message_id, "deny", "allow");
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    assert!(workspace.path().join("old.txt").exists());
    let audits = permission_audits(&profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["decision"], "deny");
    assert_eq!(audits[0]["data"]["reason"], "allow");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_question_decision_is_rejected_and_human_rpc_answers_question() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    mock_worker.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_ask",
            json!({ "question": "Which branch?" }),
        )]),
        done_call("Got the branch answer. Nothing is left.", &[]),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Ask a question", "spec": "Ask which branch." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let question = loop {
        let list = messages(&mut host, &run_id);
        if let Some(message) = list.iter().find(|m| m["kind"] == "question") {
            break message.clone();
        }
        assert!(Instant::now() < deadline, "no question mail: {list:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    let question_id = question["id"].as_str().unwrap().to_string();
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    // A structured decision on a question mail is refused.
    prompt_coordinator_tool(
        &mut host,
        &coord,
        &mock_coord,
        json!({ "message_id": question_id, "body": "main", "decision": "allow" }),
    );
    let coordinator_after = last_request(&mock_coord);
    assert!(
        coordinator_after.contains("decision is only valid for approval messages"),
        "{coordinator_after}"
    );
    // Answer the question through the human RPC without a decision.
    let rpc = host.request(
        "orch/message.reply",
        json!({
            "message_id": question_id,
            "body": "Use main.",
            "request_id": "question-rpc-1"
        }),
    );
    assert!(rpc.get("error").is_none(), "{rpc}");
    assert_eq!(rpc["result"]["message"]["from"], "human", "{rpc}");
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    let list = messages(&mut host, &run_id);
    let answers: Vec<&Value> = list.iter().filter(|m| m["kind"] == "answer").collect();
    assert_eq!(answers.len(), 1, "{list:?}");
    assert_eq!(answers[0]["from"], "human");
    assert_eq!(answers[0]["body"], "Use main.");
    assert!(permission_audits(&profile).is_empty());
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f11_8_timeout_while_waiting_cancels_the_approval() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    // Worktree keeps the main workspace unlocked so this test exercises the
    // PH10 timeout + approval cancellation independently of the shared-lock fix.
    let repo = git_repo(&[("old.txt", "delete me\n"), ("README.md", "hello\n")]);
    mock_worker.set_steps(vec![
        delete_patch("old.txt"),
        done_call(
            "Should not run. The worker timed out. Nothing is left.",
            &[],
        ),
        MockStep::Text("idle".to_string()),
    ]);
    let (mut host, coord) = spawn_setup(&profile, repo.path(), json!({}));
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    // A long wall-clock cap so the worker reaches the approval step regardless
    // of host load; the debug seam below fires the deadline deterministically
    // once the approval is pending (no production behavior change).
    settings["background"] = json!({ "per_run_timeout_secs": 600 });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
    let (run_id, tasks) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Delete old.txt", "spec": "Delete old.txt." }]),
    );
    start_task_iso(
        &mut host,
        &coord,
        &mock_coord,
        &tasks[0],
        "mock-worker/mock-worker",
        "worktree",
    );
    let approval = wait_for_approval_message(&mut host, &run_id);
    let message_id = approval["id"].as_str().unwrap().to_string();
    let dispatch_id =
        host.request("orch/run.get", json!({ "run_id": run_id }))["result"]["dispatches"][0]["id"]
            .as_str()
            .expect("dispatch id")
            .to_string();
    // Drain the coordinator wake turn caused by the approval mail before the
    // timeout fires; the later worker_done mail triggers a second wake turn
    // that coordinator_reply waits for before prompting.
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    wait_approvals(&mut host, |list| list.len() == 1);

    // Deterministic PH10 deadline: wait until the approval is pending, then
    // fire the worker's wall-clock timeout through the debug-only seam.
    let expired = host.request(
        "debug/expire_worker_timeout",
        json!({ "dispatch_id": dispatch_id }),
    );
    assert!(expired.get("error").is_none(), "{expired}");

    let detail = wait_run_terminal(&mut host, &run_id);
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "failed", "{detail}");
    assert!(
        dispatch["summary"]
            .as_str()
            .unwrap_or("")
            .contains("timeout: per-run timeout 600s exceeded"),
        "{detail}"
    );
    assert!(
        approvals(&mut host).is_empty(),
        "approval must be cancelled"
    );
    assert!(permission_audits(&profile).is_empty());
    assert_eq!(mock_worker.requests().len(), 1);
    assert!(repo.path().join("old.txt").exists());

    // A late coordinator answer gets answer_conflict.
    coordinator_reply(
        &mut host,
        &coord,
        &mock_coord,
        &message_id,
        "allow",
        "too late",
    );
    let coordinator_after = last_request(&mock_coord);
    assert!(
        coordinator_after.contains("answer_conflict"),
        "{coordinator_after}"
    );
    assert!(permission_audits(&profile).is_empty());
    assert_eq!(host.shutdown().code(), Some(0));
}

/// Plans one task, starts a `code` worker on it and returns the run id.
fn start_bash_worker(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    isolation: &str,
) -> String {
    let (run_id, task_ids) = plan_tasks(
        host,
        coord,
        mock_coord,
        json!([{ "key": "a", "title": "Task A", "spec": "Run commands." }]),
    );
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": task_ids[0],
                    "agent": "internal",
                    "kind": "code",
                    "model_ref": "mock-worker/mock-worker",
                    "isolation": isolation
                }),
            )]),
            MockStep::Text("started".to_string()),
        ],
    );
    host.prompt(coord, "start");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    run_id
}

fn shell(command: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool("run_command", json!({ "command": command }))])
}

fn decide(host: &mut HostProcess, entry: &Value, decision: &str) {
    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": entry["run_id"],
            "action_key": entry["action_key"],
            "dispatch_id": entry["dispatch_id"],
            "decision": decision,
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
}

#[test]
fn one_human_approval_covers_plain_git_bash_for_the_dispatch() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![
        shell("echo one"),
        shell("echo one"),
        shell("echo two"),
        shell("rm keep.txt"),
        shell("echo three"),
        done_call("Ran the commands.", &[]),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let repo = git_repo(&[("keep.txt", "keep\n")]);
    let (mut host, coord) = spawn_setup(&profile, repo.path(), json!({}));
    let run_id = start_bash_worker(&mut host, &coord, &mock_coord, "worktree");

    let first = wait_approvals(&mut host, |list| !list.is_empty()).remove(0);
    assert_eq!(first["category"], "bash_job_only", "{first}");
    let reason = first["reason"].as_str().expect("reason");
    assert!(reason.contains("lần giao việc này"), "{reason}");
    // Only a person can give the grant.
    let mail = wait_for_approval_message(&mut host, &run_id);
    let mail_id = mail["id"].as_str().expect("mail id").to_string();
    coordinator_reply(&mut host, &coord, &mock_coord, &mail_id, "allow", "fine");
    assert!(
        last_request(&mock_coord).contains("policy_denied"),
        "{}",
        last_request(&mock_coord)
    );
    decide(&mut host, &first, "allow");

    // `echo two` runs without a card; deleting still asks.
    let second = wait_approvals(&mut host, |list| {
        list.iter()
            .any(|entry| entry["category"] != "bash_job_only")
    });
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(second[0]["category"], "delete", "{second:?}");
    decide(&mut host, &second[0], "deny");

    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    assert!(repo.path().join("keep.txt").is_file());
    let requests: String = mock_worker
        .requests()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(requests.contains("three"), "{requests}");
    let cards = messages(&mut host, &run_id)
        .iter()
        .filter(|message| message["kind"] == "approval" && message["from"] == "system")
        .count();
    assert_eq!(cards, 2);
    let audits = permission_audits(&profile);
    let grants: Vec<_> = audits
        .iter()
        .filter(|record| record.to_string().contains("human_grant"))
        .collect();
    assert_eq!(grants.len(), 2, "{audits:?}");
    assert!(host.shutdown().success());
}

#[test]
fn shared_code_worker_still_asks_for_every_git_bash_command() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![
        shell("echo one"),
        shell("echo one"),
        shell("echo two"),
        done_call("Stopped.", &[]),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_setup(&profile, workspace.path(), json!({}));
    let run_id = start_bash_worker(&mut host, &coord, &mock_coord, "shared");

    let first = wait_approvals(&mut host, |list| !list.is_empty()).remove(0);
    let first_key = first["action_key"].clone();
    decide(&mut host, &first, "allow");
    let second = wait_approvals(&mut host, |list| {
        list.iter().any(|entry| entry["action_key"] != first_key)
    });
    assert_eq!(second[0]["category"], "bash_job_only", "{second:?}");
    decide(&mut host, &second[0], "deny");
    wait_run_terminal(&mut host, &run_id);
    assert!(host.shutdown().success());
}

#[test]
fn git_bash_approval_covers_the_runs_of_a_solution_check() {
    let check = "solution_check --run \"cat {file}\" --examples ex.json answer.txt";
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker =
        MockProvider::start(vec![shell(check), shell(check), done_call("Checked.", &[])]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let repo = git_repo(&[
        ("answer.txt", "42\n"),
        ("ex.json", r#"[{"input":"1","expected":"42"}]"#),
    ]);
    let (mut host, coord) = spawn_setup(&profile, repo.path(), json!({}));
    let run_id = start_bash_worker(&mut host, &coord, &mock_coord, "worktree");

    let first = wait_approvals(&mut host, |list| !list.is_empty()).remove(0);
    assert_eq!(first["category"], "bash_job_only", "{first}");
    decide(&mut host, &first, "allow");
    let detail = wait_run_terminal(&mut host, &run_id);
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    let cards = messages(&mut host, &run_id)
        .iter()
        .filter(|message| message["kind"] == "approval" && message["from"] == "system")
        .count();
    assert_eq!(cards, 1);
    let last = last_request(&mock_worker);
    assert!(last.contains("[check "), "{last}");
    assert!(host.shutdown().success());
}
