//! F09 (TASK-ORCH-009): event-driven wake-up of coordinator/worker mailboxes,
//! queued mail while busy, host restart reconciliation and `orchestration.worker.abandon`
//! through the real host with mock providers.

use crate::common;

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};
use windagent_disk::ProfileRoot;
use windagent_orchestration::store::{new_orch_run_id, new_orch_task_id};
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchMessageKind, OrchRun, OrchTask,
    OrchTaskState, OrchWorker, OrchWorkerState,
};
use windagent_runtime_host::orchestration::mailbox::{
    SendMessage, SendOptions, ack_batch, receive_batch, run_mailbox, send_message,
};
use windagent_runtime_host::work::WorkStore;
use windagent_testkit::git_repo;
use windagent_testkit::wait_until;
use windagent_types::{OrchDispatchId, OrchRunId, OrchTaskId, SafeU64};

fn f09_iterations() -> usize {
    std::env::var("WINDAGENT_F09_ITERATIONS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(3)
}

fn f09_iterations_4() -> usize {
    std::env::var("WINDAGENT_F09_ITERATIONS_4")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .or_else(|| {
            std::env::var("WINDAGENT_F09_ITERATIONS")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|value| *value > 0)
        })
        .unwrap_or(3)
}

/// Removes the bearer requirement from the test catalog, so a worker relaunched
/// during boot can call the mock provider before the test sets any key.
fn make_catalog_public(profile: &ProfileFixture) {
    let path = profile.root().join("catalog").join("models.user.json");
    let mut catalog: Value =
        serde_json::from_slice(&fs::read(&path).expect("catalog")).expect("catalog json");
    for provider in catalog["providers"].as_array_mut().into_iter().flatten() {
        provider["auth"] = json!("none");
    }
    fs::write(
        &path,
        serde_json::to_vec_pretty(&catalog).expect("encode catalog"),
    )
    .expect("write catalog");
}

fn enable_orchestration(client: &mut Client) {
    let mut orch = client.call("setting.get", json!({}))["setting"]["orchestration"].clone();
    orch["enabled"] = json!(true);
    orch["min_free_disk_gb"] = json!(0);
    client.call("setting.update", json!({ "orchestration": orch }));
}

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn spawn_and_setup(profile: &ProfileFixture, workspace: &Path) -> (Client, String, String) {
    let (mut client, _) = Client::open(profile);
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

fn prompt_and_wait(client: &mut Client, session_id: &str, text: &str) {
    let turn_id = client.prompt(session_id, text);
    client.wait_for_turn_end(session_id, &turn_id, Duration::from_secs(30));
}

fn workers(detail: &Value) -> Vec<&Value> {
    detail["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|task| task["workers"].as_array().into_iter().flatten())
        .collect()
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

fn task_ids_by_title(
    client: &mut Client,
    run_id: &str,
) -> std::collections::HashMap<String, String> {
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    detail["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| {
            (
                task["title"].as_str().expect("title").to_string(),
                task["task_id"].as_str().expect("task id").to_string(),
            )
        })
        .collect()
}

fn list_messages(client: &mut Client, run_id: &str) -> Vec<Value> {
    client.call("orchestration.message.list", json!({ "run_id": run_id }))["items"]
        .as_array()
        .expect("messages")
        .clone()
}

fn unread_count(profile: &ProfileFixture, run_id: &str) -> usize {
    open_seed_store(profile)
        .list_orch_messages(&OrchRunId::from(run_id), true)
        .expect("unread messages")
        .len()
}

fn message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => message.to_string(),
    }
}

fn last_user_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .rev()
                .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        })
        .map(message_text)
        .unwrap_or_default()
}

/// User messages of a coordinator request that carry an orchestration mail
/// batch, in order.
fn batch_user_messages(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
                .map(message_text)
                .filter(|text| text.contains("[Orchestration mail"))
                .collect()
        })
        .unwrap_or_default()
}

fn done_tool() -> common::ToolCallSpec {
    tool(
        "orch_done",
        json!({
            "outcome": "succeeded",
            "summary": "Task finished. All checks passed. Nothing is left.",
            "files_modified": []
        }),
    )
}

fn plan_turn(client: &mut Client, coord: &str, mock_coord: &MockProvider, tasks: Value) -> String {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "objective": "F09 wake test", "tasks": tasks }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    prompt_and_wait(client, coord, "plan");
    single_run_id(client)
}

fn start_calls(ids: &[String], model_ref: &str) -> Vec<MockStep> {
    vec![
        MockStep::ToolCalls(
            ids.iter()
                .map(|id| {
                    tool(
                        "orch_start",
                        json!({
                            "task_id": id,
                            "agent": "internal",
                            "model_ref": model_ref,
                            "isolation": "shared"
                        }),
                    )
                })
                .collect(),
        ),
        MockStep::Text("started".to_string()),
    ]
}

#[test]
fn f09_1_dag_three_tasks_coordinator_wakes_exactly_three_times() {
    let iterations = f09_iterations();
    for iteration in 1..=iterations {
        eprintln!("f09_1 iteration {iteration}/{iterations}");
        let mock_coord = MockProvider::start(vec![]);
        let mock_worker = MockProvider::start(vec![MockStep::ToolCalls(vec![done_tool()])]);
        let profile = ProfileFixture::new();
        profile.write_catalog_no_auth(&[
            ("mock-coord".to_string(), mock_coord.port),
            ("mock-worker".to_string(), mock_worker.port),
        ]);
        let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
        let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());

        let run_id = plan_turn(
            &mut client,
            &coord,
            &mock_coord,
            json!([
                { "key": "a", "title": "Task A", "spec": "Do A." },
                { "key": "b", "title": "Task B", "spec": "Do B.", "deps": ["a"] },
                { "key": "c", "title": "Task C", "spec": "Do C.", "deps": ["a"] }
            ]),
        );
        let ids = task_ids_by_title(&mut client, &run_id);
        let task_a = ids["Task A"].clone();
        let task_b = ids["Task B"].clone();
        let task_c = ids["Task C"].clone();

        // Start A, then let the three worker_done mails wake the coordinator
        // to start B, then C, then finish.
        script_from(
            &mock_coord,
            vec![
                start_calls(std::slice::from_ref(&task_a), "mock-worker/mock-worker"),
                start_calls(std::slice::from_ref(&task_b), "mock-worker/mock-worker"),
                start_calls(std::slice::from_ref(&task_c), "mock-worker/mock-worker"),
                vec![MockStep::Text("all done".to_string())],
            ]
            .into_iter()
            .flatten()
            .collect(),
        );
        prompt_and_wait(&mut client, &coord, "start A");

        // Plan turn (2 calls) + start turn (2 calls) + wake1 (2) + wake2 (2)
        // + wake3 (1) = 9 model requests; no extra wake-ups.
        assert!(
            wait_until(Duration::from_secs(60), || mock_coord.requests().len() >= 9),
            "coordinator requests: {}",
            mock_coord.requests().len()
        );
        let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(30), |detail| {
            detail["tasks"]
                .as_array()
                .is_some_and(|tasks| tasks.iter().all(|task| task["state"] == "completed"))
        });
        let worker_list = workers(&detail);
        assert!(
            worker_list.len() == 3 && worker_list.iter().all(|w| w["state"] == "succeeded"),
            "{detail}"
        );
        std::thread::sleep(Duration::from_millis(350));
        let requests = mock_coord.requests();
        assert_eq!(
            requests.len(),
            9,
            "unexpected extra wake requests: {requests:?}"
        );
        assert_eq!(mock_worker.requests().len(), 3);

        let last = requests.last().expect("last request");
        let batches = batch_user_messages(last);
        assert_eq!(batches.len(), 3, "expected three wake batches: {batches:?}");
        assert!(
            batches[0].contains(&task_a),
            "wake1 batch A: {}",
            batches[0]
        );
        assert!(!batches[0].contains(&task_b) && !batches[0].contains(&task_c));
        assert!(
            batches[1].contains(&task_b),
            "wake2 batch B: {}",
            batches[1]
        );
        assert!(!batches[1].contains(&task_c));
        assert!(
            batches[2].contains(&task_c),
            "wake3 batch C: {}",
            batches[2]
        );
        for batch in &batches {
            assert!(batch.contains("kind=worker_done"), "{batch}");
            assert!(batch.contains("from=agent:internal (untrusted)"), "{batch}");
            assert!(
                batch.contains("<untrusted source=\"agent:internal\">"),
                "{batch}"
            );
            assert_eq!(batch.matches("kind=worker_done").count(), 1, "{batch}");
        }
        // Every worker_done mail is acknowledged (no unread mail left).
        assert_eq!(unread_count(&profile, &run_id), 0);
        let all = list_messages(&mut client, &run_id);
        let done_count = all.iter().filter(|m| m["kind"] == "worker_done").count();
        assert_eq!(done_count, 3, "{all:?}");
        client.close();
    }
}

#[test]
fn f09_2_mail_queued_while_coordinator_busy_is_delivered_once() {
    let iterations = f09_iterations();
    for iteration in 1..=iterations {
        eprintln!("f09_2 iteration {iteration}/{iterations}");
        let released = Arc::new(AtomicBool::new(false));
        let release_y = Arc::new(AtomicBool::new(false));
        let mock_coord = MockProvider::start(vec![]);
        let mock_wx = MockProvider::start(vec![MockStep::ToolCalls(vec![done_tool()])]);
        let mock_wy = MockProvider::start(vec![MockStep::WaitFor(
            Arc::clone(&release_y),
            "xong".to_string(),
        )]);
        let profile = ProfileFixture::new();
        profile.write_catalog_no_auth(&[
            ("mock-coord".to_string(), mock_coord.port),
            ("mock-wx".to_string(), mock_wx.port),
            ("mock-wy".to_string(), mock_wy.port),
        ]);
        let workspace = git_repo(&[("README.md", "hello\n")]);
        let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());

        let run_id = plan_turn(
            &mut client,
            &coord,
            &mock_coord,
            json!([
                { "key": "x", "title": "Task X", "spec": "Do X." },
                { "key": "y", "title": "Task Y", "spec": "Do Y." }
            ]),
        );
        let ids = task_ids_by_title(&mut client, &run_id);
        let task_x = ids["Task X"].clone();
        let task_y = ids["Task Y"].clone();

        // Plan (2 calls) + start both in one turn (2 calls) + wake1 blocked
        // on WaitFor (1) + wake2 text (1).
        let start_both = vec![
            tool(
                "orch_start",
                json!({
                    "task_id": task_x,
                    "agent": "internal",
                    "model_ref": "mock-wx/mock-wx",
                    "isolation": "worktree"
                }),
            ),
            tool(
                "orch_start",
                json!({
                    "task_id": task_y,
                    "agent": "internal",
                    "model_ref": "mock-wy/mock-wy",
                    "isolation": "worktree"
                }),
            ),
        ];
        script_from(
            &mock_coord,
            vec![
                MockStep::ToolCalls(start_both),
                MockStep::Text("started both".to_string()),
                MockStep::WaitFor(Arc::clone(&released), "processed X".to_string()),
                MockStep::Text("processed rest".to_string()),
            ],
        );
        prompt_and_wait(&mut client, &coord, "start both");

        // Worker X finishes first and opens wake 1; the coordinator's model
        // call for that wake is held open by WaitFor.
        assert!(
            wait_until(Duration::from_secs(60), || mock_coord.requests().len() >= 5),
            "coordinator requests: {}",
            mock_coord.requests().len()
        );
        let messages = list_messages(&mut client, &run_id);
        let done: Vec<&Value> = messages
            .iter()
            .filter(|m| m["kind"] == "worker_done")
            .collect();
        assert_eq!(
            done.len(),
            1,
            "only worker X should be done yet: {messages:?}"
        );
        let x_msg_id = done[0]["message_id"].as_str().unwrap().to_string();

        // Let worker Y finish while the coordinator turn is still busy.
        release_y.store(true, Ordering::SeqCst);
        assert!(
            wait_until(Duration::from_secs(60), || {
                list_messages(&mut client, &run_id)
                    .iter()
                    .filter(|m| m["kind"] == "worker_done")
                    .count()
                    == 2
            }),
            "worker Y never reported"
        );
        let messages = list_messages(&mut client, &run_id);
        let done: Vec<&Value> = messages
            .iter()
            .filter(|m| m["kind"] == "worker_done")
            .collect();
        let y_msg_id = done
            .iter()
            .map(|m| m["message_id"].as_str().unwrap().to_string())
            .find(|id| id != &x_msg_id)
            .expect("worker Y mail id");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            mock_coord.requests().len(),
            5,
            "no new coordinator turn while busy"
        );

        // Release wake 1: it finishes, then wake 2 opens with Y's mail only.
        released.store(true, Ordering::SeqCst);
        assert!(
            wait_until(Duration::from_secs(60), || mock_coord.requests().len() >= 6),
            "coordinator requests: {}",
            mock_coord.requests().len()
        );
        std::thread::sleep(Duration::from_millis(300));
        let requests = mock_coord.requests();
        assert_eq!(requests.len(), 6, "exactly two wake turns: {requests:?}");
        let wake1 = last_user_text(&requests[4]);
        assert!(wake1.contains(&x_msg_id), "wake1 must carry X: {wake1}");
        assert!(
            !wake1.contains(&y_msg_id),
            "wake1 must not carry Y: {wake1}"
        );
        let wake2 = last_user_text(&requests[5]);
        assert!(wake2.contains(&y_msg_id), "wake2 must carry Y: {wake2}");
        assert!(
            !wake2.contains(&x_msg_id),
            "wake2 must not repeat X: {wake2}"
        );
        // Across the whole session history each worker_done id appears in
        // exactly one orchestration batch user message.
        let batches = batch_user_messages(requests.last().unwrap());
        assert_eq!(batches.len(), 2, "{batches:?}");
        assert_eq!(
            batches.iter().filter(|b| b.contains(&x_msg_id)).count(),
            1,
            "{batches:?}"
        );
        assert_eq!(
            batches.iter().filter(|b| b.contains(&y_msg_id)).count(),
            1,
            "{batches:?}"
        );
        assert_eq!(mock_wx.requests().len(), 1);
        assert_eq!(mock_wy.requests().len(), 1);
        assert_eq!(unread_count(&profile, &run_id), 0);
        client.close();
    }
}

#[test]
fn f09_3_restart_marks_worker_unknown_wakes_coordinator_and_abandon_fences_it() {
    let iterations = f09_iterations();
    for iteration in 1..=iterations {
        eprintln!("f09_3 iteration {iteration}/{iterations}");
        let mock_coord = MockProvider::start(vec![]);
        let mock_worker = MockProvider::start(vec![MockStep::Stall]);
        let profile = ProfileFixture::new();
        profile.write_catalog_no_auth(&[
            ("mock-coord".to_string(), mock_coord.port),
            ("mock-worker".to_string(), mock_worker.port),
        ]);
        let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
        let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, workspace.path());

        let run_id = plan_turn(
            &mut client,
            &coord,
            &mock_coord,
            json!([{ "key": "a", "title": "Task A", "spec": "Do A." }]),
        );
        let ids = task_ids_by_title(&mut client, &run_id);
        let task_a = ids["Task A"].clone();
        script_from(
            &mock_coord,
            start_calls(std::slice::from_ref(&task_a), "mock-worker/mock-worker"),
        );
        prompt_and_wait(&mut client, &coord, "start A");

        let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
            workers(detail)
                .first()
                .is_some_and(|w| w["state"] == "running")
        });
        let dispatch_id = workers(&detail)[0]["worker_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            wait_until(Duration::from_secs(30), || mock_worker.requests().len()
                == 1),
            "worker never called the model"
        );

        // Kill the host mid-turn and restart on the same profile.
        client.host.kill();
        drop(client);
        let (mut client, _) = Client::open(&profile);
        // Wake 1 after restart: the coordinator sees the status mail. Its
        // history has 4 assistant messages (plan + start turns).
        script_from(
            &mock_coord,
            vec![MockStep::Text("noted unknown".to_string())],
        );
        assert!(
            wait_until(Duration::from_secs(60), || mock_coord.requests().len() >= 5),
            "coordinator was not woken after restart: {}",
            mock_coord.requests().len()
        );
        let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(30), |detail| {
            workers(detail)
                .first()
                .is_some_and(|w| w["state"] == "uncertain")
        });
        assert_eq!(detail["tasks"][0]["state"], "running");
        assert_eq!(workers(&detail).len(), 1);
        {
            let store = open_seed_store(&profile);
            let stored_dispatch = store
                .get_orch_dispatch(&OrchDispatchId::from(dispatch_id.as_str()))
                .expect("dispatch")
                .expect("dispatch row");
            assert_eq!(stored_dispatch.state, OrchDispatchState::Dispatched);
            assert_eq!(stored_dispatch.worker.state, OrchWorkerState::StartUnknown);
            let stored_task = store
                .get_orch_task(&OrchTaskId::from(task_a.as_str()))
                .expect("task")
                .expect("task row");
            assert_eq!(stored_task.attempt.get(), 0);
        }
        let wake = last_user_text(mock_coord.requests().last().unwrap());
        assert!(wake.contains("kind=status"), "{wake}");
        assert!(wake.contains("subject=\"worker state unknown\""), "{wake}");
        assert!(wake.contains("from=system"), "{wake}");
        assert!(wake.contains(&dispatch_id), "{wake}");
        // No duplicate worker execution.
        assert_eq!(mock_worker.requests().len(), 1);

        // Second restart with the worker already unknown: no duplicate mail
        // and no extra wake-up.
        client.host.kill();
        drop(client);
        let (mut client, _) = Client::open(&profile);
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(
            mock_coord.requests().len(),
            5,
            "second restart must not send a duplicate status mail"
        );
        let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        assert_eq!(workers(&detail)[0]["state"], "uncertain");

        // Fence the unknown worker through orchestration.worker.abandon.
        let abandon = client.reply_with_request_id(
            "orchestration.worker.abandon",
            json!({ "worker_id": dispatch_id }),
            "abandon-1",
        );
        assert!(abandon.get("error").is_none(), "{abandon}");
        assert_eq!(abandon["result"]["state"], "abandoned");
        {
            let store = open_seed_store(&profile);
            let stored_dispatch = store
                .get_orch_dispatch(&OrchDispatchId::from(dispatch_id.as_str()))
                .expect("dispatch")
                .expect("dispatch row");
            assert_eq!(stored_dispatch.state, OrchDispatchState::Failed);
            assert_eq!(stored_dispatch.worker.state, OrchWorkerState::Abandoned);
        }
        let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        assert_eq!(detail["tasks"][0]["state"], "ready");
        assert_eq!(workers(&detail)[0]["state"], "abandoned");
        // Coordinator woken with the "worker abandoned" status mail.
        assert!(
            wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 6),
            "coordinator was not woken by abandon: {}",
            mock_coord.requests().len()
        );
        let wake = last_user_text(mock_coord.requests().last().unwrap());
        assert!(wake.contains("subject=\"worker abandoned\""), "{wake}");
        assert!(wake.contains("from=system"), "{wake}");
        // Receipt replay returns the same result and sends no extra mail.
        let replay = client.reply_with_request_id(
            "orchestration.worker.abandon",
            json!({ "worker_id": dispatch_id }),
            "abandon-1",
        );
        assert!(replay.get("error").is_none(), "{replay}");
        assert_eq!(replay["result"], abandon["result"]);
        let messages = list_messages(&mut client, &run_id);
        let status_count = messages.iter().filter(|m| m["kind"] == "status").count();
        assert_eq!(status_count, 2, "{messages:?}");
        client.close();
    }
}

fn open_seed_store(profile: &ProfileFixture) -> WorkStore {
    WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .expect("open scheduler store")
}

fn seed_run(store: &WorkStore, coordinator_session: &str, objective: &str) -> OrchRun {
    let run = OrchRun {
        id: new_orch_run_id(),
        objective: objective.to_string(),
        coordinator_session_id: coordinator_session.into(),
        created_ms: SafeU64::new(1_000),
        updated_ms: SafeU64::new(1_000),
    };
    store.insert_orch_run(&run).unwrap();
    run
}

fn seed_task(store: &WorkStore, run: &OrchRun, title: &str, state: OrchTaskState) -> OrchTask {
    let task = OrchTask {
        id: new_orch_task_id(),
        run_id: run.id.clone(),
        kind: Default::default(),
        parent_id: None,
        title: title.to_string(),
        spec: format!("Spec {title}"),
        deps: Vec::new(),
        state,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(100),
        updated_ms: SafeU64::new(100),
    };
    store.insert_orch_task(&task).unwrap();
    task
}

fn seed_pending_dispatch(
    store: &WorkStore,
    run: &OrchRun,
    task: &OrchTask,
    created_ms: u64,
) -> OrchDispatch {
    let dispatch = OrchDispatch {
        id: windagent_orchestration::store::new_orch_dispatch_id(),
        run_id: run.id.clone(),
        task_id: task.id.clone(),
        retry_of: None,
        state: OrchDispatchState::Pending,
        worker: OrchWorker {
            agent: "internal".to_string(),
            model_ref: Some(windagent_types::ModelRef {
                provider_id: windagent_types::ProviderId::from("mock-worker"),
                model_id: windagent_types::ModelId::from("mock-worker"),
            }),
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
            session_id: None,
            state: OrchWorkerState::Starting,
            last_error: None,
        },
        depth: SafeU64::new(1),
        outcome: None,
        summary: None,
        files_modified: Vec::new(),
        changeset_id: None,
        created_ms: SafeU64::new(created_ms),
        updated_ms: SafeU64::new(created_ms),
    };
    store.insert_orch_dispatch(&dispatch).unwrap();
    dispatch
}

/// First boot creates the coordinator session(s) so the index/log exist, then
/// shuts down cleanly; the caller seeds the scheduler DB before the second boot.
fn create_coordinator_sessions(
    profile: &ProfileFixture,
    workspace: &Path,
    count: usize,
) -> Vec<String> {
    let (mut client, _) = Client::open(profile);
    enable_orchestration(&mut client);
    let workspace_id = client.open_workspace(workspace);
    let mut sessions = Vec::new();
    for _ in 0..count {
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
            .expect("session id")
            .to_string();
        client.subscribe(&[&format!("session:{session_id}")]);
        // One turn persists the session log + index row so a later host can
        // reload it with `ensure_session`.
        prompt_and_wait(&mut client, &session_id, "hello");
        sessions.push(session_id);
    }
    client.close();
    sessions
}

#[test]
fn f09_4_pending_dispatches_relaunch_and_unacked_batch_is_redelivered() {
    let iterations = f09_iterations_4();
    for iteration in 1..=iterations {
        eprintln!("f09_4a iteration {iteration}/{iterations}");
        let mock_coord = MockProvider::start(vec![]);
        let mock_worker = MockProvider::start(vec![MockStep::ToolCalls(vec![done_tool()])]);
        let profile = ProfileFixture::new();
        profile.write_catalog_no_auth(&[
            ("mock-coord".to_string(), mock_coord.port),
            ("mock-worker".to_string(), mock_worker.port),
        ]);
        make_catalog_public(&profile);
        let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
        let coord = create_coordinator_sessions(&profile, workspace.path(), 1)
            .pop()
            .expect("coordinator session");

        let store = open_seed_store(&profile);
        let run = seed_run(&store, &coord, "seeded pending");
        let task1 = seed_task(&store, &run, "Task 1", OrchTaskState::Dispatched);
        let task2 = seed_task(&store, &run, "Task 2", OrchTaskState::Dispatched);
        let d1 = seed_pending_dispatch(&store, &run, &task1, 1_000);
        let d2 = seed_pending_dispatch(&store, &run, &task2, 2_000);
        drop(store);

        let (mut client, _) = Client::open(&profile);
        let detail = wait_for_run(
            &mut client,
            run.id.as_str(),
            Duration::from_secs(60),
            |detail| {
                let list = workers(detail);
                list.len() == 2 && list.iter().all(|w| w["state"] == "succeeded")
            },
        );
        let ids: Vec<&str> = workers(&detail)
            .into_iter()
            .map(|w| w["worker_id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&d1.id.as_str()) && ids.contains(&d2.id.as_str()));
        assert!(
            detail["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|task| task["state"] == "completed")
        );
        assert_eq!(mock_worker.requests().len(), 2);
        client.close();
    }

    for iteration in 1..=iterations {
        eprintln!("f09_4b iteration {iteration}/{iterations}");
        let mock_coord = MockProvider::start(vec![]);
        let profile = ProfileFixture::new();
        profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
        make_catalog_public(&profile);
        let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
        let sessions = create_coordinator_sessions(&profile, workspace.path(), 2);
        let (coord_unacked, coord_acked) = (sessions[0].clone(), sessions[1].clone());
        let base_requests = mock_coord.requests().len();

        let store = open_seed_store(&profile);
        let run_unacked = seed_run(&store, &coord_unacked, "unacked batch");
        let run_acked = seed_run(&store, &coord_acked, "acked batch");
        let make_mail = |run: &OrchRun, subject: &str| {
            send_message(
                &store,
                &SendMessage {
                    run_id: run.id.clone(),
                    from: "human".to_string(),
                    sender_dispatch_id: None,
                    to: run_mailbox(&run.id),
                    kind: OrchMessageKind::Status,
                    subject: subject.to_string(),
                    body: format!("body for {subject}"),
                    thread_id: None,
                },
                &SendOptions::default(),
                SafeU64::new(2_000),
            )
            .unwrap()
        };
        let unacked = make_mail(&run_unacked, "queued before restart");
        let acked = make_mail(&run_acked, "already acknowledged");
        let open_batch = receive_batch(
            &store,
            &run_mailbox(&run_unacked.id),
            None,
            SafeU64::new(2_100),
        )
        .unwrap()
        .expect("open batch");
        let acked_batch = receive_batch(
            &store,
            &run_mailbox(&run_acked.id),
            None,
            SafeU64::new(2_100),
        )
        .unwrap()
        .expect("acked batch");
        ack_batch(
            &store,
            &run_mailbox(&run_acked.id),
            &acked_batch.batch_id,
            SafeU64::new(2_200),
        )
        .unwrap();
        drop(store);

        let (mut client, _) = Client::open(&profile);
        assert!(
            wait_until(Duration::from_secs(60), || mock_coord.requests().len()
                > base_requests),
            "coordinator was not woken for the unacked batch"
        );
        // The unacked open batch is redelivered with the same batch id and
        // then acknowledged; the already-acked batch never wakes anyone.
        assert!(
            wait_until(Duration::from_secs(30), || {
                unread_count(&profile, run_unacked.id.as_str()) == 0
            }),
            "unacked batch was not acknowledged after redelivery"
        );
        std::thread::sleep(Duration::from_millis(300));
        let requests = mock_coord.requests();
        assert_eq!(
            requests.len(),
            base_requests + 1,
            "acked batch must not wake: {requests:?}"
        );
        let wake = last_user_text(&requests[base_requests]);
        assert!(wake.contains(unacked.id.as_str()), "{wake}");
        assert!(wake.contains(&open_batch.batch_id), "{wake}");
        assert!(wake.contains("queued before restart"), "{wake}");
        assert!(!wake.contains(acked.id.as_str()), "{wake}");
        let messages = list_messages(&mut client, run_acked.id.as_str());
        assert_eq!(messages.len(), 1, "{messages:?}");
        let stored_acked = open_seed_store(&profile)
            .list_orch_messages(&run_acked.id, false)
            .expect("stored acked messages");
        assert!(
            stored_acked[0].acknowledged_ms.is_some(),
            "{stored_acked:?}"
        );
        client.close();
    }
}
