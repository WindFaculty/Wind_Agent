//! F08 (TASK-ORCH-008): internal workers, preamble, worker tools, worktree
//! merge, exit-without-done, helper depth cap and stop-subtree through the
//! real host with mock providers.

mod common;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, ToolCallSpec, WorkspaceFixture, tool,
};
use serde_json::{Value, json};

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    predicate()
}

fn set_mock_credentials(host: &mut HostProcess) {
    for provider in [
        "mock-coord",
        "mock-worker",
        "mock-helper",
        "mock-parent",
        "mock-a",
        "mock-b",
    ] {
        let res = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(res.get("error").is_none(), "{provider}: {res}");
    }
}

fn enable_orchestration(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"] = json!({ "enabled": true, "min_free_disk_gb": 0 });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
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
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

/// Sets the next mock script so that the first step is picked for the next
/// model call even after previous turns (request index == number of previous
/// requests because each response adds one assistant message).
fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn spawn_and_setup(profile: &ProfileFixture, workspace: &Path) -> (HostProcess, String, String) {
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
    (host, session_id, workspace_id)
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
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn single_run_id(host: &mut HostProcess) -> String {
    let runs = host.request("orch/run.list", json!({}));
    assert!(runs.get("error").is_none(), "{runs}");
    let runs = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["id"].as_str().expect("run id").to_string()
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
                json!({ "objective": "F08 worker test", "tasks": tasks }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    host.prompt(coord, "plan");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    let run_id = single_run_id(host);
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

#[test]
fn f08_1_worker_worktree_edit_merges_changeset_and_discards_worktree() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "wt-edit.txt", "content": "from worker\n" }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "orch_done",
            json!({
                "outcome": "succeeded",
                "summary": "Created wt-edit.txt in the worktree. The file contains the expected text. Nothing is left.",
                "files_modified": ["wt-edit.txt"]
            }),
        )]),
        MockStep::Text("should not be reached".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, workspace_id) = spawn_and_setup(&profile, repo.path());

    let (run_id, task_ids) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Edit file", "spec": "Create wt-edit.txt with the worker text." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &task_ids[0],
        "mock-worker/mock-worker",
        "worktree",
    );

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(90), |detail| {
        let dispatch = &detail["dispatches"][0];
        dispatch["state"] == "completed" || dispatch["state"] == "failed"
    });
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "completed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "succeeded", "{detail}");
    assert_eq!(dispatch["outcome"], "succeeded", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    let changeset_id = dispatch["changeset_id"].as_str().expect("changeset id");
    assert!(dispatch["changeset_id"].is_string(), "{detail}");
    assert_eq!(
        dispatch["files_modified"],
        json!(["wt-edit.txt"]),
        "{detail}"
    );

    // The main workspace has the file and the ChangeSet lists it.
    assert_eq!(
        fs::read_to_string(repo.path().join("wt-edit.txt")).unwrap(),
        "from worker\n"
    );
    let list = host.request("changeset/list", json!({ "workspace_id": workspace_id }));
    assert!(list.get("error").is_none(), "{list}");
    let changesets = list["result"]["changesets"].as_array().expect("changesets");
    assert_eq!(changesets.len(), 1, "{list}");
    assert_eq!(changesets[0]["changeset_id"], changeset_id, "{list}");
    assert_eq!(changesets[0]["files"], 1, "{list}");
    assert_eq!(changesets[0]["source"], "subagent", "{list}");
    assert!(changesets[0]["session_id"].is_string(), "{list}");
    let got = host.request("changeset/get", json!({ "changeset_id": changeset_id }));
    let files = got["result"]["files"].as_array().expect("files");
    assert_eq!(files[0]["path"], "wt-edit.txt", "{got}");

    // No orphan worktree remains.
    assert!(
        worktree_entries(&profile).is_empty(),
        "{:?}",
        worktree_entries(&profile)
    );

    // One worker_done message to the Run mailbox from agent:internal.
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let messages = messages["result"]["messages"].as_array().expect("messages");
    let done: Vec<&Value> = messages
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .collect();
    assert_eq!(done.len(), 1, "{messages:?}");
    assert_eq!(done[0]["from"], "agent:internal", "{done:?}");
    assert_eq!(done[0]["to"], format!("run:{run_id}"), "{done:?}");
    assert_eq!(done[0]["dispatch_id"], dispatch["id"], "{done:?}");
    assert_eq!(done[0]["thread_id"], Value::Null, "{done:?}");
    assert!(
        done[0]["body"]
            .as_str()
            .unwrap()
            .contains("outcome: succeeded"),
        "{done:?}"
    );
    assert!(
        done[0]["body"]
            .as_str()
            .unwrap()
            .contains("Created wt-edit.txt"),
        "{done:?}"
    );

    // The first worker request carries the fixed preamble and task spec.
    let requests = mock_worker.requests();
    assert_eq!(
        requests.len(),
        2,
        "worker should stop after orch_done: {requests:?}"
    );
    let first = requests[0].to_string();
    assert!(first.contains("Your task ID is:"), "{first}");
    assert!(
        first.contains(&format!(
            "Your dispatch ID is: {}",
            dispatch["id"].as_str().unwrap()
        )),
        "{first}"
    );
    assert!(first.contains("=== TASK ==="), "{first}");
    assert!(
        first.contains("Create wt-edit.txt with the worker text."),
        "{first}"
    );
    assert!(first.contains("The summary is three sentences"), "{first}");
    assert!(first.contains("orch_done"), "{first}");

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f08_2_exit_without_done_fails_dispatch_and_reports_host_mail_then_retry_succeeds() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![MockStep::Text("xong nhưng quên báo".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());

    let (run_id, task_ids) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Say hi", "spec": "Say hi and stop." }]),
    );
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &task_ids[0],
        "mock-worker/mock-worker",
        "shared",
    );

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        let dispatch = &detail["dispatches"][0];
        dispatch["state"] == "failed"
            || dispatch["state"] == "circuit_broken"
            || dispatch["state"] == "completed"
    });
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "failed", "{detail}");
    assert_eq!(dispatch["outcome"], "failed", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "ready", "{detail}");
    assert_eq!(detail["tasks"][0]["attempt"], 0, "{detail}");
    let first_dispatch_id = dispatch["id"].as_str().expect("dispatch id").to_string();

    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let messages = messages["result"]["messages"].as_array().expect("messages");
    let done = messages
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .collect::<Vec<_>>();
    assert_eq!(done.len(), 1, "{messages:?}");
    assert_eq!(done[0]["from"], "system", "{done:?}");
    assert_eq!(done[0]["to"], format!("run:{run_id}"), "{done:?}");
    assert_eq!(done[0]["dispatch_id"], first_dispatch_id, "{done:?}");
    let body = done[0]["body"].as_str().unwrap();
    assert!(body.contains("outcome: failed"), "{body}");
    assert!(
        body.contains("worker ended turn without orch_done"),
        "{body}"
    );
    assert!(
        messages.iter().all(|m| m["kind"] != "escalation"),
        "default threshold 3 must not trip: {messages:?}"
    );

    // PH09: the host `worker_done` mail wakes the coordinator with the batch;
    // wait for that wake turn to finish before prompting the retry.
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

    // Retry the failed dispatch; the new worker calls orch_done.
    mock_worker.set_steps(vec![MockStep::ToolCalls(vec![tool(
        "orch_done",
        json!({
            "outcome": "succeeded",
            "summary": "Retried the task. It worked this time. Nothing is left.",
            "files_modified": []
        }),
    )])]);
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_retry",
                json!({ "dispatch_id": first_dispatch_id }),
            )]),
            MockStep::Text("retried".to_string()),
        ],
    );
    host.prompt(&coord, "retry");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"]
            .as_array()
            .is_some_and(|dispatches| dispatches.len() == 2)
            && detail["dispatches"][1]["state"] == "completed"
    });
    let retried = &detail["dispatches"][1];
    assert_eq!(retried["state"], "completed", "{detail}");
    assert_eq!(retried["retry_of"], first_dispatch_id, "{detail}");
    assert_eq!(retried["worker"]["state"], "succeeded", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    assert_eq!(detail["tasks"][0]["attempt"], 1, "{detail}");

    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let done: Vec<&Value> = messages["result"]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .collect();
    assert_eq!(done.len(), 2, "{messages}");
    assert!(
        done.iter().any(|m| m["from"] == "agent:internal"
            && m["body"].as_str().unwrap().contains("Retried the task")),
        "{done:?}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f08_3_stop_parent_stops_helper_subtree_without_lingering_requests() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![
        MockStep::ToolCalls(vec![]), // replaced after plan gives child task id
    ]);
    let mock_helper = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
        ("mock-helper".to_string(), mock_helper.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());

    let (run_id, task_ids) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "parent", "title": "Parent", "spec": "Coordinate the helper." },
            { "key": "child", "title": "Child", "spec": "Do the helper work." }
        ]),
    );
    let parent_task = task_ids[0].clone();
    let child_task = task_ids[1].clone();
    mock_worker.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_start",
            json!({
                "task_id": child_task,
                "agent": "internal",
                "model_ref": "mock-helper/mock-helper",
                "isolation": "shared"
            }),
        )]),
        MockStep::Stall,
    ]);
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &parent_task,
        "mock-worker/mock-worker",
        "shared",
    );

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        let dispatches = detail["dispatches"].as_array();
        dispatches.is_some_and(|dispatches| {
            dispatches.len() == 2
                && dispatches.iter().all(|dispatch| {
                    dispatch["state"] == "dispatched" && dispatch["worker"]["state"] == "ready"
                })
        })
    });
    let dispatches = detail["dispatches"].as_array().unwrap();
    let parent_id = dispatches
        .iter()
        .find(|d| d["task_id"] == parent_task)
        .expect("parent dispatch")["id"]
        .as_str()
        .expect("parent dispatch id")
        .to_string();
    let child_id = dispatches
        .iter()
        .find(|d| d["task_id"] == child_task)
        .expect("child dispatch")["id"]
        .as_str()
        .expect("child dispatch id")
        .to_string();
    // Let both workers reach the stalled model request.
    std::thread::sleep(Duration::from_millis(300));

    let stopped = host.request(
        "orch/worker.stop",
        json!({ "dispatch_id": parent_id, "request_id": "stop-parent-1" }),
    );
    assert!(stopped.get("error").is_none(), "{stopped}");
    assert_eq!(
        stopped["result"]["dispatch"]["state"], "failed",
        "{stopped}"
    );
    assert_eq!(
        stopped["result"]["dispatch"]["worker"]["state"], "stopped",
        "{stopped}"
    );

    // Replaying the same request_id returns the settled dispatch.
    let replayed = host.request(
        "orch/worker.stop",
        json!({ "dispatch_id": parent_id, "request_id": "stop-parent-1" }),
    );
    assert!(replayed.get("error").is_none(), "{replayed}");
    assert_eq!(
        replayed["result"]["dispatch"]["state"], "failed",
        "{replayed}"
    );

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(30), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.iter().all(|dispatch| {
                dispatch["state"] == "failed" && dispatch["worker"]["state"] == "stopped"
            })
        })
    });
    assert_eq!(detail["tasks"][0]["state"], "ready", "{detail}");
    assert_eq!(detail["tasks"][1]["state"], "ready", "{detail}");

    // Both dispatches report a host worker_done from system; the helper
    // reports into the parent dispatch mailbox.
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let done: Vec<&Value> = messages["result"]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .collect();
    assert_eq!(done.len(), 2, "{messages}");
    assert!(done.iter().all(|m| m["from"] == "system"), "{done:?}");
    assert!(
        done.iter()
            .any(|m| m["dispatch_id"] == parent_id && m["to"] == format!("run:{run_id}")),
        "{done:?}"
    );
    // The helper's mail targets the parent dispatch mailbox, so the mailbox's
    // target dispatch becomes the message dispatch_id (DES-ORCH-006).
    assert!(
        done.iter()
            .any(|m| m["dispatch_id"] == parent_id && m["to"] == format!("dispatch:{parent_id}")),
        "{done:?}"
    );
    assert!(
        detail["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == child_id),
        "{detail}"
    );

    // No new model request reaches the helper after the stop.
    let helper_requests = mock_helper.requests().len();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        mock_helper.requests().len(),
        helper_requests,
        "helper kept running after stop"
    );
    assert!(worktree_entries(&profile).is_empty());

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f08_4_helper_at_max_depth_cannot_start_another_worker_or_spawn_agent() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![MockStep::ToolCalls(vec![])]);
    let mock_helper = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool(
                "orch_start",
                json!({
                    "task_id": "task_never",
                    "agent": "internal",
                    "model_ref": "mock-helper/mock-helper",
                    "isolation": "shared"
                }),
            ),
            tool(
                "spawn_agent",
                json!({
                    "agent": "internal",
                    "task": "should be blocked at depth 2",
                    "model_ref": "mock-helper/mock-helper"
                }),
            ),
        ]),
        MockStep::ToolCalls(vec![tool(
            "orch_done",
            json!({
                "outcome": "succeeded",
                "summary": "Completed the helper task. Tools at depth 2 were refused. Nothing is left.",
                "files_modified": []
            }),
        )]),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
        ("mock-helper".to_string(), mock_helper.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());

    let (run_id, task_ids) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "parent", "title": "Parent", "spec": "Start a helper." },
            { "key": "child", "title": "Child", "spec": "Work at depth 2." }
        ]),
    );
    let parent_task = task_ids[0].clone();
    let child_task = task_ids[1].clone();
    mock_worker.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_start",
            json!({
                "task_id": child_task,
                "agent": "internal",
                "model_ref": "mock-helper/mock-helper",
                "isolation": "shared"
            }),
        )]),
        // End the turn so the shared parent enters WaitingHelpers and yields
        // the workspace write lock (PH10); the helper then acquires it.
        MockStep::Text("waiting for helper".to_string()),
        MockStep::Stall,
    ]);
    start_task(
        &mut host,
        &coord,
        &mock_coord,
        &parent_task,
        "mock-worker/mock-worker",
        "shared",
    );

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        let dispatches = detail["dispatches"].as_array();
        dispatches.is_some_and(|dispatches| {
            dispatches.len() == 2
                && dispatches
                    .iter()
                    .any(|d| d["task_id"] == child_task && d["state"] == "completed")
        })
    });
    let dispatches = detail["dispatches"].as_array().unwrap();
    assert_eq!(
        dispatches.len(),
        2,
        "depth 3 dispatch must never be created: {detail}"
    );
    let helper_dispatch = dispatches
        .iter()
        .find(|d| d["task_id"] == child_task)
        .unwrap();
    assert_eq!(helper_dispatch["depth"], 2, "{detail}");
    assert_eq!(helper_dispatch["state"], "completed", "{detail}");
    assert_eq!(detail["tasks"][1]["state"], "completed", "{detail}");
    let helper_requests = mock_helper.requests();
    assert_eq!(
        helper_requests.len(),
        2,
        "helper should make two calls then orch_done: {helper_requests:?}"
    );
    let second = helper_requests[1].to_string();
    assert!(
        second.contains("orch_start") || second.contains("not found") || second.contains("không"),
        "{second}"
    );
    // No lingering worker_done task creation: still exactly two dispatches.
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(10), |_| true);
    assert_eq!(
        detail["dispatches"].as_array().map(Vec::len),
        Some(2),
        "{detail}"
    );

    // Clean up the still-running parent worker (waiting on its helper).
    let parent_dispatch = dispatches
        .iter()
        .find(|d| d["task_id"] == parent_task)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let stopped = host.request(
        "orch/worker.stop",
        json!({ "dispatch_id": parent_dispatch, "request_id": "stop-depth-parent" }),
    );
    assert!(stopped.get("error").is_none(), "{stopped}");
    assert_eq!(host.shutdown().code(), Some(0));
}

fn done_step(summary: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "orch_done",
        json!({
            "outcome": "succeeded",
            "summary": summary,
            "files_modified": []
        }),
    )])
}

/// PH10 waiting rule: a shared worker in WaitingAnswer yields the workspace
/// write lock (keeping the exclusive claim) so the coordinator wake turn can
/// run and answer its `orch_ask`; the worker then resumes and finishes.
#[test]
fn f10_shared_worker_ask_releases_write_lock_for_coordinator_and_resumes() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_ask",
            json!({ "question": "A hay B?", "options": ["A", "B"] }),
        )]),
        done_step("Chose A. Nothing else to do. Done."),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());
    let (run_id, task_ids) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Ask", "spec": "Ask the coordinator and finish." }]),
    );

    let dynamic: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": task_ids[0],
                    "agent": "internal",
                    "model_ref": "mock-worker/mock-worker",
                    "isolation": "shared"
                }),
            )]),
            MockStep::Text("started".to_string()),
            MockStep::ToolCallsWhen(Arc::clone(&dynamic)),
            MockStep::Text("replied".to_string()),
            MockStep::Text("noted".to_string()),
        ],
    );
    host.prompt(&coord, "start");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

    // The worker asked and entered WaitingAnswer; the coordinator wake turn
    // must run even though the worker still owns the workspace exclusively.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken while the shared worker waited: {}",
        mock_coord.requests().len()
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let question = messages["result"]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("question mail")
        .clone();
    assert_eq!(question["from"], "agent:internal", "{question}");
    let question_id = question["id"].as_str().unwrap().to_string();
    assert_eq!(
        mock_worker.requests().len(),
        1,
        "worker must not run its second turn before the answer"
    );
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": question_id, "body": "A" }),
    )]);

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "completed"
    });
    assert_eq!(
        detail["dispatches"][0]["worker"]["state"], "succeeded",
        "{detail}"
    );
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    assert_eq!(
        mock_worker.requests().len(),
        2,
        "worker must resume exactly once with the answer"
    );
    let resumed = mock_worker.requests()[1].to_string();
    assert!(
        resumed.contains("A"),
        "answer missing from wake turn: {resumed}"
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let answer = messages["result"]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "answer")
        .expect("answer mail")
        .clone();
    assert_eq!(answer["from"], "coordinator", "{answer}");
    assert_eq!(
        answer["to"],
        format!(
            "dispatch:{}",
            detail["dispatches"][0]["id"].as_str().unwrap()
        ),
        "{answer}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

/// PH10 waiting rule: a shared parent in WaitingHelpers yields the write lock
/// so its shared helper can acquire it and run; the helper asks the
/// coordinator (both wait), the answer wakes the helper, and the helper's
/// `worker_done` wakes the parent which re-acquires the lock and finishes.
#[test]
fn f10_shared_parent_and_shared_helper_wait_and_resume_without_deadlock() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_parent = MockProvider::start(vec![]);
    let mock_helper = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-parent".to_string(), mock_parent.port),
        ("mock-helper".to_string(), mock_helper.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());
    let (run_id, task_ids) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "parent", "title": "Parent", "spec": "Coordinate the helper." },
            { "key": "child", "title": "Child", "spec": "Do the helper work." }
        ]),
    );
    let parent_task = task_ids[0].clone();
    let child_task = task_ids[1].clone();
    let parent_gate = Arc::new(AtomicBool::new(false));
    mock_parent.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_start",
            json!({
                "task_id": child_task,
                "agent": "internal",
                "model_ref": "mock-helper/mock-helper",
                "isolation": "shared"
            }),
        )]),
        MockStep::WaitFor(Arc::clone(&parent_gate), "waiting for helper".to_string()),
        done_step("Helper done. Parent done. Nothing left."),
    ]);
    mock_helper.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_ask",
            json!({ "question": "Helper làm tiếp chứ?" }),
        )]),
        done_step("Helper finished. Nothing left. Done."),
    ]);
    let dynamic: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": parent_task,
                    "agent": "internal",
                    "model_ref": "mock-parent/mock-parent",
                    "isolation": "shared"
                }),
            )]),
            MockStep::Text("started parent".to_string()),
            MockStep::ToolCallsWhen(Arc::clone(&dynamic)),
            MockStep::Text("replied helper".to_string()),
            MockStep::Text("noted parent done".to_string()),
            MockStep::Text("extra".to_string()),
        ],
    );
    host.prompt(&coord, "start parent");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

    // The parent created the shared helper and is still inside its turn; the
    // helper is registered (`ready`) and waits for the write lock.
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 2
                && dispatches.iter().any(|dispatch| {
                    dispatch["task_id"] == child_task.as_str()
                        && dispatch["state"] == "dispatched"
                        && dispatch["worker"]["state"] == "ready"
                })
        })
    });
    let helper_dispatch_id = detail["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["task_id"] == child_task.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Let the parent end its turn -> WaitingHelpers yields the write lock ->
    // the helper acquires it, asks, yields it -> coordinator wakes.
    parent_gate.store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken while parent+helper waited: {}",
        mock_coord.requests().len()
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let question = messages["result"]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("helper question mail")
        .clone();
    assert_eq!(
        question["dispatch_id"],
        helper_dispatch_id.as_str(),
        "{question}"
    );
    let question_id = question["id"].as_str().unwrap().to_string();
    assert_eq!(mock_helper.requests().len(), 1);
    assert_eq!(mock_parent.requests().len(), 2);
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": question_id, "body": "tiếp đi" }),
    )]);

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 2
                && dispatches
                    .iter()
                    .all(|dispatch| dispatch["state"] == "completed")
        })
    });
    assert!(
        detail["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["state"] == "completed"),
        "{detail}"
    );
    assert_eq!(
        mock_helper.requests().len(),
        2,
        "helper resumed with answer"
    );
    assert!(
        mock_helper.requests()[1].to_string().contains("tiếp đi"),
        "answer missing from helper wake turn"
    );
    assert_eq!(
        mock_parent.requests().len(),
        3,
        "parent resumed after helper"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

/// PH10 waiting rule: while a shared worker waits for an answer it keeps the
/// exclusive workspace claim (holder + slot), so a second shared worker stays
/// pending and only runs after the first finishes.
#[test]
fn f10_shared_workers_stay_sequential_while_one_waits_for_answer() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_a = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_ask",
            json!({ "question": "Worker A hỏi?" }),
        )]),
        done_step("Worker A done. Nothing left. Done."),
    ]);
    let mock_b = MockProvider::start(vec![done_step("Worker B done. Nothing left. Done.")]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-a".to_string(), mock_a.port),
        ("mock-b".to_string(), mock_b.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());
    let (run_id, task_ids) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "a", "title": "Task A", "spec": "Ask then finish." },
            { "key": "b", "title": "Task B", "spec": "Finish." }
        ]),
    );
    let task_a = task_ids[0].clone();
    let task_b = task_ids[1].clone();
    let dynamic: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": task_a,
                    "agent": "internal",
                    "model_ref": "mock-a/mock-a",
                    "isolation": "shared"
                }),
            )]),
            MockStep::Text("started A".to_string()),
            MockStep::ToolCallsWhen(Arc::clone(&dynamic)),
            MockStep::Text("replied and started B".to_string()),
            MockStep::Text("noted A done".to_string()),
            MockStep::Text("noted B done".to_string()),
            MockStep::Text("extra".to_string()),
        ],
    );
    host.prompt(&coord, "start A");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

    // Worker A asked and is waiting; the coordinator wake turn is blocked on
    // the dynamic reply where it will answer A and start shared worker B.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken while worker A waited: {}",
        mock_coord.requests().len()
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let question = messages["result"]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("worker A question mail")
        .clone();
    let question_id = question["id"].as_str().unwrap().to_string();
    assert_eq!(
        mock_b.requests().len(),
        0,
        "worker B must not start while worker A waits"
    );
    *dynamic.lock().unwrap() = Some(vec![
        tool(
            "orch_reply",
            json!({ "message_id": question_id, "body": "A xong đi" }),
        ),
        tool(
            "orch_start",
            json!({
                "task_id": task_b,
                "agent": "internal",
                "model_ref": "mock-b/mock-b",
                "isolation": "shared"
            }),
        ),
    ]);

    // B is created while A is still waiting/resuming; A keeps the exclusive
    // claim until it finishes, so B must make no model request before then.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
        let dispatches = detail["result"]["dispatches"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if dispatches.len() == 2 && dispatches[0]["state"] != "completed" {
            assert_eq!(
                mock_b.requests().len(),
                0,
                "worker B started before worker A finished: {detail}"
            );
        }
        if dispatches.len() == 2 && dispatches[0]["state"] == "completed" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker A did not finish: {detail}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 2
                && dispatches
                    .iter()
                    .all(|dispatch| dispatch["state"] == "completed")
        })
    });
    assert_eq!(mock_a.requests().len(), 2, "A asked once then finished");
    assert_eq!(mock_b.requests().len(), 1, "B ran once after A finished");
    assert_eq!(
        detail["dispatches"][0]["id"], question["dispatch_id"],
        "{detail}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn desktop_kind_is_refused_at_dispatch_while_the_setting_is_off() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());
    let (run_id, task_ids) = plan_tasks(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "d", "title": "Desktop", "spec": "Read a window." }]),
    );

    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": task_ids[0],
                    "agent": "internal",
                    "kind": "desktop",
                    "isolation": "shared"
                }),
            )]),
            MockStep::Text("refused".to_string()),
        ],
    );
    host.prompt(&coord, "start");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

    let last = mock_coord.requests().last().expect("request").to_string();
    assert!(last.contains("orchestration.worker_desktop"), "{last}");
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(
        detail["result"]["dispatches"].as_array().map(Vec::len),
        Some(0),
        "{detail}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}
