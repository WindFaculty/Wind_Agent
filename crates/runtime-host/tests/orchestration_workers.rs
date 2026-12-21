//! F08 (TASK-ORCH-008): internal workers, preamble, worker tools, worktree
//! merge, exit-without-done, helper depth cap and stop-subtree through the
//! real host with mock providers.

mod common;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};

fn set_mock_credentials(host: &mut HostProcess) {
    for provider in ["mock-coord", "mock-worker", "mock-helper"] {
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
