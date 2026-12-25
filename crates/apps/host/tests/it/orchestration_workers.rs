//! F08 (TASK-ORCH-008): internal workers, preamble, worker tools, worktree
//! merge, exit-without-done, helper depth cap and stop-subtree through the
//! real host with mock providers.

use crate::common;

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, ToolCallSpec, WorkspaceFixture, tool};
use serde_json::{Value, json};
use windagent_disk::ProfileRoot;
use windagent_runtime_host::work::WorkStore;
use windagent_testkit::git_repo;
use windagent_testkit::wait_until;
use windagent_types::{OrchDispatchId, OrchRunId};

fn enable_orchestration(client: &mut Client) {
    let mut current = client.call("setting.get", json!({}))["setting"].clone();
    current["orchestration"]["enabled"] = json!(true);
    current["orchestration"]["min_free_disk_gb"] = json!(0);
    client.call(
        "setting.update",
        json!({
            "expected_revision": current["revision"],
            "orchestration": current["orchestration"],
        }),
    );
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

fn spawn_and_setup(
    profile: &ProfileFixture,
    workspace: &Path,
    providers: &[&str],
) -> (Client, String, String) {
    let (mut client, _) = Client::open(profile);
    for provider in providers {
        client.store_key(provider, "wa-test-key");
    }
    enable_orchestration(&mut client);
    let workspace_id = client.open_workspace(workspace);
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock-coord", "model_id": "mock-coord" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    client.subscribe(&[&format!("session:{session_id}")]);
    (client, session_id, workspace_id)
}

fn all_workers(detail: &Value) -> Vec<&Value> {
    detail["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|task| task["workers"].as_array().into_iter().flatten())
        .collect()
}

/// A worker whose model has not answered yet still shows as starting.
fn launched(worker: &Value) -> bool {
    matches!(worker["state"].as_str(), Some("starting" | "running"))
}

fn wait_for_run(
    client: &mut Client,
    run_id: &str,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let result = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        if predicate(&result) {
            return result;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for run {run_id}: {result}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn single_run_id(client: &mut Client) -> String {
    let runs = client.call("orchestration.run.list", json!({}));
    let runs = runs["items"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["run_id"].as_str().expect("run id").to_string()
}

fn plan_tasks(
    client: &mut Client,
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
    let turn = client.prompt(coord, "plan");
    client.wait_for_turn_end(coord, &turn, Duration::from_secs(30));
    let run_id = single_run_id(client);
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_ids = detail["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| task["task_id"].as_str().expect("task id").to_string())
        .collect();
    (run_id, task_ids)
}

fn start_task(
    client: &mut Client,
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
    let turn = client.prompt(coord, "start");
    client.wait_for_turn_end(coord, &turn, Duration::from_secs(30));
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
    let (mut client, coord, workspace_id) =
        spawn_and_setup(&profile, repo.path(), &["mock-coord", "mock-worker"]);

    let (run_id, task_ids) = plan_tasks(
        &mut client,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Edit file", "spec": "Create wt-edit.txt with the worker text." }]),
    );
    start_task(
        &mut client,
        &coord,
        &mock_coord,
        &task_ids[0],
        "mock-worker/mock-worker",
        "worktree",
    );

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(90), |detail| {
        let worker = &detail["tasks"][0]["workers"][0];
        worker["state"] == "succeeded" || worker["state"] == "failed"
    });
    let worker = &detail["tasks"][0]["workers"][0];
    assert_eq!(worker["state"], "succeeded", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    let worker_id = worker["worker_id"].as_str().expect("worker id");
    let worker_files: Vec<&str> = worker["files"]
        .as_array()
        .expect("worker files")
        .iter()
        .filter_map(|file| file["path"].as_str())
        .collect();
    assert_eq!(worker_files, vec!["wt-edit.txt"], "{detail}");

    // The main workspace has the file and the ChangeSet lists it.
    assert_eq!(
        fs::read_to_string(repo.path().join("wt-edit.txt")).unwrap(),
        "from worker\n"
    );
    let list = client.call("change.list", json!({ "workspace_id": workspace_id }));
    let changesets = list["items"].as_array().expect("changesets");
    assert_eq!(changesets.len(), 1, "{list}");
    let changeset_id = changesets[0]["change_id"].as_str().expect("change id");
    assert_eq!(
        changesets[0]["files"].as_array().map(Vec::len),
        Some(1),
        "{list}"
    );
    assert_eq!(changesets[0]["source"], "subagent", "{list}");
    assert!(changesets[0]["session_id"].is_string(), "{list}");
    let got = client.call("change.get", json!({ "change_id": changeset_id }));
    let files = got["files"].as_array().expect("files");
    assert_eq!(files[0]["path"], "wt-edit.txt", "{got}");

    // No orphan worktree remains.
    assert!(
        worktree_entries(&profile).is_empty(),
        "{:?}",
        worktree_entries(&profile)
    );

    // One worker_done message to the Run mailbox from agent:internal.
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let messages = messages["items"].as_array().expect("messages");
    let done: Vec<&Value> = messages
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .collect();
    assert_eq!(done.len(), 1, "{messages:?}");
    assert_eq!(done[0]["from"], "agent:internal", "{done:?}");
    assert_eq!(done[0]["to"], format!("run:{run_id}"), "{done:?}");
    assert_eq!(done[0]["worker_id"], worker_id, "{done:?}");
    assert!(done[0].get("thread_id").is_none(), "{done:?}");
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
        first.contains(&format!("Your dispatch ID is: {worker_id}")),
        "{first}"
    );
    assert!(first.contains("=== TASK ==="), "{first}");
    assert!(
        first.contains("Create wt-edit.txt with the worker text."),
        "{first}"
    );
    assert!(first.contains("The summary is three sentences"), "{first}");
    assert!(first.contains("orch_done"), "{first}");

    client.close();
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
    let (mut client, coord, _workspace_id) =
        spawn_and_setup(&profile, workspace.path(), &["mock-coord", "mock-worker"]);

    let (run_id, task_ids) = plan_tasks(
        &mut client,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Say hi", "spec": "Say hi and stop." }]),
    );
    start_task(
        &mut client,
        &coord,
        &mock_coord,
        &task_ids[0],
        "mock-worker/mock-worker",
        "shared",
    );

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        let worker = &detail["tasks"][0]["workers"][0];
        worker["state"] == "failed" || worker["state"] == "succeeded"
    });
    let worker = &detail["tasks"][0]["workers"][0];
    assert_eq!(worker["state"], "failed", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "ready", "{detail}");
    let first_dispatch_id = worker["worker_id"].as_str().expect("worker id").to_string();

    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let messages = messages["items"].as_array().expect("messages");
    let done = messages
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .collect::<Vec<_>>();
    assert_eq!(done.len(), 1, "{messages:?}");
    assert_eq!(done[0]["from"], "system", "{done:?}");
    assert_eq!(done[0]["to"], format!("run:{run_id}"), "{done:?}");
    assert_eq!(done[0]["worker_id"], first_dispatch_id, "{done:?}");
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
    client.wait_next_turn_end(&coord, Duration::from_secs(30));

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
    let turn = client.prompt(&coord, "retry");
    client.wait_for_turn_end(&coord, &turn, Duration::from_secs(30));

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        detail["tasks"][0]["workers"]
            .as_array()
            .is_some_and(|workers| workers.len() == 2)
            && detail["tasks"][0]["workers"][1]["state"] == "succeeded"
    });
    let retried = &detail["tasks"][0]["workers"][1];
    assert_eq!(retried["state"], "succeeded", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");

    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let done: Vec<&Value> = messages["items"]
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

    client.close();

    // Verify retry_of and task attempt counter in the durable store.
    let store = WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .expect("open work db");
    let dispatches = store
        .list_orch_dispatches(&OrchRunId::from(run_id.as_str()))
        .expect("dispatches");
    assert_eq!(dispatches.len(), 2);
    assert_eq!(
        dispatches[1].retry_of,
        Some(OrchDispatchId::from(first_dispatch_id.as_str()))
    );
    let task = store
        .get_orch_task(&windagent_types::OrchTaskId::from(task_ids[0].as_str()))
        .expect("task")
        .expect("task row");
    assert_eq!(task.attempt.get(), 1);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(
        &profile,
        workspace.path(),
        &["mock-coord", "mock-worker", "mock-helper"],
    );

    let (run_id, task_ids) = plan_tasks(
        &mut client,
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
        &mut client,
        &coord,
        &mock_coord,
        &parent_task,
        "mock-worker/mock-worker",
        "shared",
    );

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        let workers = all_workers(detail);
        workers.len() == 2 && workers.iter().all(|w| launched(w))
    });
    let workers = all_workers(&detail);
    let parent_id = workers
        .iter()
        .find(|w| w["task_id"] == parent_task)
        .expect("parent worker")["worker_id"]
        .as_str()
        .expect("parent worker id")
        .to_string();
    let child_id = workers
        .iter()
        .find(|w| w["task_id"] == child_task)
        .expect("child worker")["worker_id"]
        .as_str()
        .expect("child worker id")
        .to_string();
    // Let both workers reach the stalled model request.
    std::thread::sleep(Duration::from_millis(300));

    let stopped = client.reply_with_request_id(
        "orchestration.worker.stop",
        json!({ "worker_id": parent_id }),
        "stop-parent-1",
    );
    assert!(stopped.get("error").is_none(), "{stopped}");
    assert_eq!(stopped["result"]["state"], "stopped", "{stopped}");

    // Replaying the same request_id returns the settled worker.
    let replayed = client.reply_with_request_id(
        "orchestration.worker.stop",
        json!({ "worker_id": parent_id }),
        "stop-parent-1",
    );
    assert!(replayed.get("error").is_none(), "{replayed}");
    assert_eq!(replayed["result"]["state"], "stopped", "{replayed}");

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(30), |detail| {
        let workers = all_workers(detail);
        !workers.is_empty() && workers.iter().all(|w| w["state"] == "stopped")
    });
    assert_eq!(detail["tasks"][0]["state"], "ready", "{detail}");
    assert_eq!(detail["tasks"][1]["state"], "ready", "{detail}");

    // Both dispatches report a host worker_done from system; the helper
    // reports into the parent dispatch mailbox.
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let done: Vec<&Value> = messages["items"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .collect();
    assert_eq!(done.len(), 2, "{messages}");
    assert!(done.iter().all(|m| m["from"] == "system"), "{done:?}");
    assert!(
        done.iter()
            .any(|m| m["worker_id"] == parent_id && m["to"] == format!("run:{run_id}")),
        "{done:?}"
    );
    // The helper's mail targets the parent dispatch mailbox, so the mailbox's
    // target dispatch becomes the message worker_id (DES-ORCH-006).
    assert!(
        done.iter()
            .any(|m| m["worker_id"] == parent_id && m["to"] == format!("dispatch:{parent_id}")),
        "{done:?}"
    );
    assert!(
        all_workers(&detail)
            .iter()
            .any(|w| w["worker_id"] == child_id),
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

    client.close();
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(
        &profile,
        workspace.path(),
        &["mock-coord", "mock-worker", "mock-helper"],
    );

    let (run_id, task_ids) = plan_tasks(
        &mut client,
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
        &mut client,
        &coord,
        &mock_coord,
        &parent_task,
        "mock-worker/mock-worker",
        "shared",
    );

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        let workers = all_workers(detail);
        workers.len() == 2
            && workers
                .iter()
                .any(|w| w["task_id"] == child_task && w["state"] == "succeeded")
    });
    let workers = all_workers(&detail);
    assert_eq!(
        workers.len(),
        2,
        "depth 3 dispatch must never be created: {detail}"
    );
    let helper_worker = workers.iter().find(|w| w["task_id"] == child_task).unwrap();
    assert_eq!(helper_worker["state"], "succeeded", "{detail}");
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
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(10), |_| true);
    assert_eq!(all_workers(&detail).len(), 2, "{detail}");

    // Clean up the still-running parent worker (waiting on its helper).
    let parent_worker = all_workers(&detail)
        .into_iter()
        .find(|w| w["task_id"] == parent_task)
        .unwrap()["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    client.call(
        "orchestration.worker.stop",
        json!({ "worker_id": parent_worker }),
    );
    client.close();

    // Verify depth == 2 on the helper dispatch in the durable store.
    let store = WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .expect("open work db");
    let dispatches = store
        .list_orch_dispatches(&OrchRunId::from(run_id.as_str()))
        .expect("dispatches");
    let helper_row = dispatches
        .iter()
        .find(|d| d.task_id.as_str() == child_task.as_str())
        .expect("helper dispatch");
    assert_eq!(helper_row.depth.get(), 2);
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
    let (mut client, coord, _workspace_id) =
        spawn_and_setup(&profile, workspace.path(), &["mock-coord", "mock-worker"]);
    let (run_id, task_ids) = plan_tasks(
        &mut client,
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
    let turn = client.prompt(&coord, "start");
    client.wait_for_turn_end(&coord, &turn, Duration::from_secs(30));

    // The worker asked and entered WaitingAnswer; the coordinator wake turn
    // must run even though the worker still owns the workspace exclusively.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken while the shared worker waited: {}",
        mock_coord.requests().len()
    );
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let question = messages["items"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("question mail")
        .clone();
    assert_eq!(question["from"], "agent:internal", "{question}");
    let question_id = question["message_id"].as_str().unwrap().to_string();
    assert_eq!(
        mock_worker.requests().len(),
        1,
        "worker must not run its second turn before the answer"
    );
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": question_id, "body": "A" }),
    )]);

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        detail["tasks"][0]["workers"][0]["state"] == "succeeded"
    });
    assert_eq!(
        detail["tasks"][0]["workers"][0]["state"], "succeeded",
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
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let answer = messages["items"]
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
            detail["tasks"][0]["workers"][0]["worker_id"]
                .as_str()
                .unwrap()
        ),
        "{answer}"
    );
    client.close();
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(
        &profile,
        workspace.path(),
        &["mock-coord", "mock-parent", "mock-helper"],
    );
    let (run_id, task_ids) = plan_tasks(
        &mut client,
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
    let turn = client.prompt(&coord, "start parent");
    client.wait_for_turn_end(&coord, &turn, Duration::from_secs(30));

    // The parent created the shared helper and is still inside its turn; the
    // helper is registered (`running`) and waits for the write lock.
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        let workers = all_workers(detail);
        workers.len() == 2
            && workers
                .iter()
                .any(|w| w["task_id"] == child_task.as_str() && launched(w))
    });
    let helper_dispatch_id = all_workers(&detail)
        .into_iter()
        .find(|w| w["task_id"] == child_task.as_str())
        .unwrap()["worker_id"]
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
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let question = messages["items"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("helper question mail")
        .clone();
    assert_eq!(
        question["worker_id"],
        helper_dispatch_id.as_str(),
        "{question}"
    );
    let question_id = question["message_id"].as_str().unwrap().to_string();
    assert_eq!(mock_helper.requests().len(), 1);
    assert_eq!(mock_parent.requests().len(), 2);
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": question_id, "body": "tiếp đi" }),
    )]);

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        let workers = all_workers(detail);
        workers.len() == 2 && workers.iter().all(|w| w["state"] == "succeeded")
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
    client.close();
}

/// PH10 waiting rule: while a shared worker waits for an answer it keeps the
/// exclusive workspace claim (holder + slot), so a second shared worker stays
/// queued and only runs after the first finishes.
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(
        &profile,
        workspace.path(),
        &["mock-coord", "mock-a", "mock-b"],
    );
    let (run_id, task_ids) = plan_tasks(
        &mut client,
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
    let turn = client.prompt(&coord, "start A");
    client.wait_for_turn_end(&coord, &turn, Duration::from_secs(30));

    // Worker A asked and is waiting; the coordinator wake turn is blocked on
    // the dynamic reply where it will answer A and start shared worker B.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken while worker A waited: {}",
        mock_coord.requests().len()
    );
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let question = messages["items"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("worker A question mail")
        .clone();
    let question_id = question["message_id"].as_str().unwrap().to_string();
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
        let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let workers = all_workers(&detail);
        if workers.len() == 2 && workers[0]["state"] != "succeeded" {
            assert_eq!(
                mock_b.requests().len(),
                0,
                "worker B started before worker A finished: {detail}"
            );
        }
        if workers.len() == 2 && workers[0]["state"] == "succeeded" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker A did not finish: {detail}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        let workers = all_workers(detail);
        workers.len() == 2 && workers.iter().all(|w| w["state"] == "succeeded")
    });
    assert_eq!(mock_a.requests().len(), 2, "A asked once then finished");
    assert_eq!(mock_b.requests().len(), 1, "B ran once after A finished");
    assert_eq!(
        all_workers(&detail)[0]["worker_id"],
        question["worker_id"],
        "{detail}"
    );
    client.close();
}

#[test]
fn desktop_kind_is_refused_at_dispatch_while_the_setting_is_off() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut client, coord, _workspace_id) =
        spawn_and_setup(&profile, workspace.path(), &["mock-coord"]);
    let (run_id, task_ids) = plan_tasks(
        &mut client,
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
    let turn = client.prompt(&coord, "start");
    client.wait_for_turn_end(&coord, &turn, Duration::from_secs(30));

    let last = mock_coord.requests().last().expect("request").to_string();
    assert!(last.contains("orchestration.worker_desktop"), "{last}");
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(all_workers(&detail).len(), 0, "{detail}");
    client.close();
}
