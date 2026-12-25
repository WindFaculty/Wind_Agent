//! F10 (TASK-ORCH-010): shared parallel cap (global FIFO between background
//! runs and orchestration workers), per-worker caps/budget, disk gate, worker
//! target dir and shared workspace lock — through the real host with mock
//! providers.

use crate::common;

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, ToolCallSpec, tool};
use serde_json::{Value, json};
use windagent_disk::ProfileRoot;
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope};
use windagent_orchestration_api::OrchWorkerState;
use windagent_runtime_host::orchestration::limits::set_test_free_disk_bytes;
use windagent_runtime_host::work::WorkStore;
use windagent_setting_api::{BackgroundSettings, HostSettings, OrchestrationSettings};
use windagent_testkit::git_repo;
use windagent_testkit::wait_until;
use windagent_types::OrchDispatchId;

fn write_settings(profile: &ProfileFixture, mutate: impl FnOnce(&mut HostSettings)) {
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        circuit_breaker_failures: 3,
        max_depth: 2,
        max_parallel_workers: windagent_types::SafeU64::new(6),
        min_free_disk_gb: windagent_types::SafeU64::new(0),
        coordinator_can_approve: true,
        triggers: Default::default(),
        external_workers_enabled: true,
        worker_desktop: false,
    });
    mutate(&mut settings);
    let config = profile.root().join("config");
    fs::create_dir_all(&config).expect("config dir");
    fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings.json");
}

fn set_credentials(client: &mut Client, providers: &[&str]) {
    for provider in providers {
        client.store_key(provider, "wa-test-key");
    }
}

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn spawn_orch(profile: &ProfileFixture, workspace: &Path, providers: &[&str]) -> (Client, String) {
    let (mut client, _) = Client::open(profile);
    set_credentials(&mut client, providers);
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
    let coord = created["session"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    client.subscribe(&[&format!("session:{coord}")]);
    (client, coord)
}

fn prompt_and_wait(client: &mut Client, session_id: &str, text: &str) {
    let turn_id = client.prompt(session_id, text);
    client.wait_for_turn_end(session_id, &turn_id, Duration::from_secs(30));
}

fn all_workers(detail: &Value) -> Vec<&Value> {
    detail["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|task| task["workers"].as_array().into_iter().flatten())
        .collect()
}

fn single_run_id(client: &mut Client) -> String {
    let runs = client.call("orchestration.run.list", json!({}));
    let runs = runs["items"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["run_id"].as_str().expect("run id").to_string()
}

fn plan_turn(client: &mut Client, coord: &str, mock_coord: &MockProvider, tasks: Value) -> String {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "objective": "F10 parallel test", "tasks": tasks }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    prompt_and_wait(client, coord, "plan");
    single_run_id(client)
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

fn orch_start_tool(task_id: &str, model_ref: &str, isolation: &str) -> ToolCallSpec {
    tool(
        "orch_start",
        json!({
            "task_id": task_id,
            "agent": "internal",
            "model_ref": model_ref,
            "isolation": isolation
        }),
    )
}

fn done_tool(summary: &str) -> ToolCallSpec {
    tool(
        "orch_done",
        json!({ "outcome": "succeeded", "summary": summary, "files_modified": [] }),
    )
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
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn run_state(client: &mut Client, run_id: &str) -> String {
    let res = client.call("run.get", json!({ "run_id": run_id }));
    res["run"]["state"].as_str().unwrap_or("?").to_string()
}

fn upsert_and_run(
    client: &mut Client,
    workspace_id: &str,
    name: &str,
    model_ref: &str,
    isolation: &str,
) -> String {
    let (provider, model) = model_ref.split_once('/').expect("provider/model");
    let upsert = client.call(
        "schedule.upsert",
        json!({
            "schedule": {
                "name": name,
                "enabled": true,
                "trigger": { "type": "every", "every_ms": 3_600_000 },
                "prompt": "run the background task",
                "model_ref": { "provider_id": provider, "model_id": model },
                "isolation": isolation,
                "workspace_id": workspace_id,
                "delegate_agents": [],
                "mcp_servers": [],
            }
        }),
    );
    let schedule_id = upsert["schedule_id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    let run_now = client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
    run_now["run_id"].as_str().expect("run id").to_string()
}

fn close_with_timeout(mut client: Client, timeout: Duration) {
    let _ = client.reply_within("system.shutdown", json!({}), timeout);
    if client.host.wait_for_exit(timeout).is_none() {
        client.host.kill();
    }
}

#[test]
fn f10_1_seven_workers_never_exceed_six_and_seventh_runs_fifo() {
    let iterations = 5;
    for iteration in 1..=iterations {
        eprintln!("f10_1 iteration {iteration}/{iterations}");
        let mock_coord = MockProvider::start(vec![]);
        let flags: Vec<Arc<AtomicBool>> =
            (0..7).map(|_| Arc::new(AtomicBool::new(false))).collect();
        let workers: Vec<MockProvider> = flags
            .iter()
            .map(|flag| {
                MockProvider::start(vec![MockStep::WaitFor(
                    Arc::clone(flag),
                    "xong".to_string(),
                )])
            })
            .collect();
        let profile = ProfileFixture::new();
        let mut catalog = vec![("mock-coord".to_string(), mock_coord.port)];
        for (index, worker) in workers.iter().enumerate() {
            catalog.push((format!("mock-w{index}"), worker.port));
        }
        profile.write_catalog(&catalog);
        write_settings(&profile, |settings| {
            settings
                .orchestration
                .as_mut()
                .unwrap()
                .max_parallel_workers = windagent_types::SafeU64::new(6);
            settings.background = Some(BackgroundSettings::default());
        });
        let repo = git_repo(&[("README.md", "hello\n")]);
        let mut providers: Vec<String> = vec!["mock-coord".to_string()];
        providers.extend((0..7).map(|index| format!("mock-w{index}")));
        let provider_refs: Vec<&str> = providers.iter().map(String::as_str).collect();
        let (mut client, coord) = spawn_orch(&profile, repo.path(), &provider_refs);

        let tasks: Vec<Value> = (1..=7)
            .map(|index| json!({ "key": format!("t{index}"), "title": format!("Task {index}"), "spec": "Wait." }))
            .collect();
        let run_id = plan_turn(&mut client, &coord, &mock_coord, Value::Array(tasks));
        let ids = task_ids_by_title(&mut client, &run_id);
        let start_calls: Vec<ToolCallSpec> = (1..=7)
            .map(|index| {
                orch_start_tool(
                    &ids[&format!("Task {index}")],
                    &format!("mock-w{}/mock-w{}", index - 1, index - 1),
                    "worktree",
                )
            })
            .collect();
        script_from(
            &mock_coord,
            vec![
                MockStep::ToolCalls(start_calls),
                MockStep::Text("started seven".to_string()),
            ],
        );
        prompt_and_wait(&mut client, &coord, "start all");

        // Six workers reach the model (blocked in WaitFor), the seventh stays
        // queued; the active count never exceeds 6 while polling.
        let mut max_dispatched = 0usize;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
            let list = all_workers(&detail);
            let dispatched = list
                .iter()
                .filter(|w| matches!(w["state"].as_str(), Some("starting" | "running")))
                .count();
            max_dispatched = max_dispatched.max(dispatched);
            let pending = list.iter().filter(|w| w["state"] == "queued").count();
            let started = workers
                .iter()
                .filter(|worker| !worker.requests().is_empty())
                .count();
            if dispatched == 6 && pending == 1 && started == 6 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "workers did not start as expected: dispatched={dispatched} pending={pending} started={started} detail={detail}"
            );
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(
            max_dispatched <= 6,
            "never more than six concurrent workers"
        );
        let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let pending_dispatch = all_workers(&detail)
            .into_iter()
            .find(|w| w["state"] == "queued")
            .expect("pending dispatch");
        let pending_task = pending_dispatch["task_id"].as_str().unwrap().to_string();
        assert_eq!(
            pending_task, ids["Task 7"],
            "the seventh start stays queued FIFO: {detail}"
        );

        // Releasing one worker frees its slot and starts the seventh.
        flags[0].store(true, Ordering::SeqCst);
        assert!(
            wait_until(Duration::from_secs(60), || !workers[6]
                .requests()
                .is_empty()),
            "seventh worker never started after a slot was freed"
        );
        let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let pending_after = all_workers(&detail)
            .into_iter()
            .filter(|w| w["state"] == "queued")
            .count();
        assert_eq!(pending_after, 0, "{detail}");
        // Releasing the rest lets every worker finish (exit without done).
        for flag in &flags[1..] {
            flag.store(true, Ordering::SeqCst);
        }
        wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
            let list = all_workers(detail);
            list.len() == 7
                && list.iter().all(|w| {
                    !matches!(w["state"].as_str(), Some("queued" | "starting" | "running"))
                })
        });
        client.close();
    }
}

#[test]
fn f10_1b_shared_cap_between_five_background_runs_and_workers() {
    let flags: Vec<Arc<AtomicBool>> = (0..5).map(|_| Arc::new(AtomicBool::new(false))).collect();
    let backgrounds: Vec<MockProvider> = flags
        .iter()
        .map(|flag| {
            MockProvider::start(vec![MockStep::WaitFor(
                Arc::clone(flag),
                "done".to_string(),
            )])
        })
        .collect();
    let worker_flags: Vec<Arc<AtomicBool>> =
        (0..2).map(|_| Arc::new(AtomicBool::new(false))).collect();
    let workers: Vec<MockProvider> = worker_flags
        .iter()
        .map(|flag| {
            MockProvider::start(vec![MockStep::WaitFor(
                Arc::clone(flag),
                "xong".to_string(),
            )])
        })
        .collect();
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    let mut catalog = vec![("mock-coord".to_string(), mock_coord.port)];
    for (index, background) in backgrounds.iter().enumerate() {
        catalog.push((format!("mock-b{index}"), background.port));
    }
    for (index, worker) in workers.iter().enumerate() {
        catalog.push((format!("mock-w{index}"), worker.port));
    }
    profile.write_catalog(&catalog);
    write_settings(&profile, |settings| {
        settings.background = Some(BackgroundSettings {
            max_parallel_runs: windagent_types::SafeU64::new(6),
            ..Default::default()
        });
    });
    let repo = git_repo(&[("README.md", "hello\n")]);
    let mut providers: Vec<String> = vec!["mock-coord".to_string()];
    providers.extend((0..5).map(|index| format!("mock-b{index}")));
    providers.extend((0..2).map(|index| format!("mock-w{index}")));
    let provider_refs: Vec<&str> = providers.iter().map(String::as_str).collect();
    let (mut client, coord) = spawn_orch(&profile, repo.path(), &provider_refs);

    let workspace_id = client.call("workspace.list", json!({}))["items"][0]["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let mut run_ids = Vec::new();
    for index in 0..5 {
        run_ids.push(upsert_and_run(
            &mut client,
            &workspace_id,
            &format!("bg-{index}"),
            &format!("mock-b{index}/mock-b{index}"),
            "worktree",
        ));
    }
    assert!(
        wait_until(Duration::from_secs(60), || {
            backgrounds
                .iter()
                .all(|background| !background.requests().is_empty())
        }),
        "five background runs did not start"
    );

    let run_id = plan_turn(
        &mut client,
        &coord,
        &mock_coord,
        json!([
            { "key": "w1", "title": "Worker 1", "spec": "Wait." },
            { "key": "w2", "title": "Worker 2", "spec": "Wait." }
        ]),
    );
    let ids = task_ids_by_title(&mut client, &run_id);
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![
                orch_start_tool(&ids["Worker 1"], "mock-w0/mock-w0", "worktree"),
                orch_start_tool(&ids["Worker 2"], "mock-w1/mock-w1", "worktree"),
            ]),
            MockStep::Text("started two".to_string()),
        ],
    );
    prompt_and_wait(&mut client, &coord, "start workers");

    // Five background runs hold five slots; only one of the two workers fits.
    assert!(
        wait_until(Duration::from_secs(60), || {
            workers.iter().filter(|w| !w.requests().is_empty()).count() == 1
        }),
        "exactly one worker should start: {:?}",
        workers
            .iter()
            .map(|w| w.requests().len())
            .collect::<Vec<_>>()
    );
    std::thread::sleep(Duration::from_millis(300));
    let started = workers
        .iter()
        .filter(|worker| !worker.requests().is_empty())
        .count();
    assert_eq!(started, 1, "shared cap 6 must hold");
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let dispatched = all_workers(&detail)
        .into_iter()
        .filter(|w| matches!(w["state"].as_str(), Some("starting" | "running")))
        .count();
    assert_eq!(dispatched, 1, "{detail}");

    // Finishing one background run frees a slot for the second worker.
    flags[0].store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || {
            workers.iter().all(|worker| !worker.requests().is_empty())
        }),
        "second worker never started after a background run ended"
    );
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let dispatched = all_workers(&detail)
        .into_iter()
        .filter(|w| matches!(w["state"].as_str(), Some("starting" | "running")))
        .count();
    assert_eq!(dispatched, 2, "{detail}");
    // Cleanup: release everything.
    for flag in &flags[1..] {
        flag.store(true, Ordering::SeqCst);
    }
    for flag in &worker_flags {
        flag.store(true, Ordering::SeqCst);
    }
    let _ = run_ids;
    close_with_timeout(client, Duration::from_secs(10));
}

#[test]
fn f10_1c_global_fifo_between_background_run_and_worker() {
    // (i) run R1 (T1) runs; worker W1 (T2) and run R2 (T3) queue; after R1
    // finishes the earlier W1 starts before R2.
    let flags: Vec<Arc<AtomicBool>> = (0..3).map(|_| Arc::new(AtomicBool::new(false))).collect();
    let r1 = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&flags[0]),
        "done".to_string(),
    )]);
    let w1 = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&flags[1]),
        "xong".to_string(),
    )]);
    let r2 = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&flags[2]),
        "done".to_string(),
    )]);
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-r1".to_string(), r1.port),
        ("mock-w1".to_string(), w1.port),
        ("mock-r2".to_string(), r2.port),
    ]);
    write_settings(&profile, |settings| {
        settings.background = Some(BackgroundSettings {
            max_parallel_runs: windagent_types::SafeU64::new(1),
            ..Default::default()
        });
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = windagent_types::SafeU64::new(1);
    });
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut client, coord) = spawn_orch(
        &profile,
        repo.path(),
        &["mock-coord", "mock-r1", "mock-w1", "mock-r2"],
    );
    let workspace_id = client.call("workspace.list", json!({}))["items"][0]["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let run_id = plan_turn(
        &mut client,
        &coord,
        &mock_coord,
        json!([{ "key": "w", "title": "Task W", "spec": "Wait." }]),
    );
    let ids = task_ids_by_title(&mut client, &run_id);

    let bg1 = upsert_and_run(
        &mut client,
        &workspace_id,
        "r1",
        "mock-r1/mock-r1",
        "worktree",
    );
    assert!(
        wait_until(Duration::from_secs(60), || !r1.requests().is_empty()),
        "R1 did not start"
    );
    std::thread::sleep(Duration::from_millis(40));
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![orch_start_tool(
                &ids["Task W"],
                "mock-w1/mock-w1",
                "worktree",
            )]),
            MockStep::Text("started W1".to_string()),
        ],
    );
    prompt_and_wait(&mut client, &coord, "start W1");
    std::thread::sleep(Duration::from_millis(40));
    let bg2 = upsert_and_run(
        &mut client,
        &workspace_id,
        "r2",
        "mock-r2/mock-r2",
        "worktree",
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(w1.requests().is_empty(), "W1 must wait for the single slot");
    assert!(r2.requests().is_empty(), "R2 must wait for the single slot");
    assert_eq!(run_state(&mut client, &bg2), "queued");

    // Releasing R1: W1 (T2) goes before R2 (T3).
    flags[0].store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !w1.requests().is_empty()),
        "W1 did not start after R1 finished"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(r2.requests().is_empty(), "R2 must stay queued behind W1");
    assert_eq!(run_state(&mut client, &bg2), "queued");
    // Releasing W1 lets R2 run.
    flags[1].store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !r2.requests().is_empty()),
        "R2 did not start after W1 finished"
    );
    flags[2].store(true, Ordering::SeqCst);
    let _ = bg1;
    close_with_timeout(client, Duration::from_secs(10));
}

#[test]
fn a_session_runs_no_more_workers_than_its_own_limit() {
    let flags = [(); 2].map(|()| Arc::new(AtomicBool::new(false)));
    let workers = [0, 1].map(|n: usize| {
        MockProvider::start(vec![MockStep::WaitFor(
            Arc::clone(&flags[n]),
            "xong".to_string(),
        )])
    });
    let mock_coord = MockProvider::start(vec![]);
    let providers = ["mock-coord", "mock-w0", "mock-w1"];
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        (providers[0].to_string(), mock_coord.port),
        (providers[1].to_string(), workers[0].port),
        (providers[2].to_string(), workers[1].port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut client, coord) = spawn_orch(&profile, repo.path(), &providers);
    let run_id = plan_turn(
        &mut client,
        &coord,
        &mock_coord,
        json!([
            { "key": "a", "title": "Task 0", "spec": "Wait." },
            { "key": "b", "title": "Task 1", "spec": "Wait." }
        ]),
    );
    let ids = task_ids_by_title(&mut client, &run_id);
    client.call(
        "session.config.set",
        json!({ "session_id": coord, "max_workers": 1 }),
    );
    close_with_timeout(client, Duration::from_secs(10));

    let (mut client, _) = Client::open(&profile);
    set_credentials(&mut client, &providers);
    client.subscribe(&[&format!("session:{coord}")]);
    let start = |n: usize| {
        orch_start_tool(
            &ids[&format!("Task {n}")],
            &format!("mock-w{n}/mock-w{n}"),
            "worktree",
        )
    };
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![start(0), start(1)]),
            MockStep::Text("started both".to_string()),
        ],
    );
    prompt_and_wait(&mut client, &coord, "start both");
    assert!(
        wait_until(Duration::from_secs(60), || !workers[0]
            .requests()
            .is_empty()),
        "the first worker did not start"
    );
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        workers[1].requests().is_empty(),
        "the second worker must wait although the host has free slots"
    );
    flags[0].store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !workers[1]
            .requests()
            .is_empty()),
        "the second worker did not start after the first ended"
    );
    flags[1].store(true, Ordering::SeqCst);
    close_with_timeout(client, Duration::from_secs(10));
}

#[test]
fn f10_1c_background_run_queued_behind_worker_starts_when_worker_ends() {
    let flag_w = Arc::new(AtomicBool::new(false));
    let flag_r = Arc::new(AtomicBool::new(false));
    let w1 = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&flag_w),
        "xong".to_string(),
    )]);
    let r1 = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&flag_r),
        "done".to_string(),
    )]);
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-w1".to_string(), w1.port),
        ("mock-r1".to_string(), r1.port),
    ]);
    write_settings(&profile, |settings| {
        settings.background = Some(BackgroundSettings {
            max_parallel_runs: windagent_types::SafeU64::new(1),
            ..Default::default()
        });
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = windagent_types::SafeU64::new(1);
    });
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut client, coord) =
        spawn_orch(&profile, repo.path(), &["mock-coord", "mock-w1", "mock-r1"]);
    let workspace_id = client.call("workspace.list", json!({}))["items"][0]["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let run_id = plan_turn(
        &mut client,
        &coord,
        &mock_coord,
        json!([{ "key": "w", "title": "Task W", "spec": "Wait." }]),
    );
    let ids = task_ids_by_title(&mut client, &run_id);
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![orch_start_tool(
                &ids["Task W"],
                "mock-w1/mock-w1",
                "worktree",
            )]),
            MockStep::Text("started W1".to_string()),
        ],
    );
    prompt_and_wait(&mut client, &coord, "start W1");
    assert!(
        wait_until(Duration::from_secs(60), || !w1.requests().is_empty()),
        "W1 did not start"
    );
    std::thread::sleep(Duration::from_millis(40));
    let bg = upsert_and_run(
        &mut client,
        &workspace_id,
        "r1",
        "mock-r1/mock-r1",
        "worktree",
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        r1.requests().is_empty(),
        "background run must wait for the worker"
    );
    assert_eq!(run_state(&mut client, &bg), "queued");
    flag_w.store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !r1.requests().is_empty()),
        "background run did not start after the worker finished"
    );
    flag_r.store(true, Ordering::SeqCst);
    close_with_timeout(client, Duration::from_secs(10));
}

fn run_cap_case(
    settings_mutate: impl FnOnce(&mut HostSettings),
    worker_steps: Vec<MockStep>,
    expected_reason: &str,
    expect_provider_hit: bool,
) {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(worker_steps);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    write_settings(&profile, settings_mutate);
    let workspace = common::WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut client, coord) =
        spawn_orch(&profile, workspace.path(), &["mock-coord", "mock-worker"]);
    let run_id = plan_turn(
        &mut client,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Task A", "spec": "Do A." }]),
    );
    let ids = task_ids_by_title(&mut client, &run_id);
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![orch_start_tool(
                &ids["Task A"],
                "mock-worker/mock-worker",
                "shared",
            )]),
            MockStep::Text("started".to_string()),
        ],
    );
    prompt_and_wait(&mut client, &coord, "start");
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        // The host writes the worker's `last_error` just after the state.
        let Some(worker) = all_workers(detail).into_iter().next() else {
            return false;
        };
        if worker["state"] != "failed" {
            return false;
        }
        let Some(worker_id) = worker["worker_id"].as_str() else {
            return false;
        };
        WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
            .ok()
            .and_then(|store| {
                store
                    .get_orch_dispatch(&OrchDispatchId::from(worker_id))
                    .ok()
                    .flatten()
            })
            .is_some_and(|dispatch| dispatch.worker.last_error.is_some())
    });
    let worker = all_workers(&detail)[0];
    let dispatch_id = worker["worker_id"].as_str().expect("worker id").to_string();
    assert_eq!(worker["state"], "failed", "{detail}");
    let stored = WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .expect("open work store")
        .get_orch_dispatch(&OrchDispatchId::from(dispatch_id.as_str()))
        .expect("dispatch")
        .expect("dispatch row");
    let summary = stored.summary.as_deref().unwrap_or_default();
    assert!(summary.contains(expected_reason), "summary: {summary}");
    assert_eq!(stored.worker.state, OrchWorkerState::Failed, "{stored:?}");
    let last_error = stored.worker.last_error.as_deref().unwrap_or_default();
    assert!(
        last_error.contains(expected_reason),
        "last_error: {last_error}"
    );
    if expect_provider_hit {
        assert!(!mock_worker.requests().is_empty());
    } else {
        assert!(
            mock_worker.requests().is_empty(),
            "provider must not be called"
        );
    }
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let done = messages["items"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["kind"] == "worker_done")
        .expect("worker_done mail");
    assert_eq!(done["from"], "system");
    assert_eq!(done["worker_id"], dispatch_id);
    assert!(
        done["body"]
            .as_str()
            .unwrap_or_default()
            .contains(expected_reason),
        "{done}"
    );
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken: {}",
        mock_coord.requests().len()
    );
    client.close();
}

#[test]
fn f10_2_worker_caps_and_background_budget_fail_with_reason() {
    run_cap_case(
        |settings| {
            let background = settings
                .background
                .get_or_insert_with(BackgroundSettings::default);
            background.per_run_max_tokens = windagent_types::SafeU64::new(8);
        },
        vec![
            MockStep::ToolCallsWithUsage(vec![tool("orch_note", json!({ "note": "a" }))]),
            MockStep::ToolCallsWithUsage(vec![tool("orch_note", json!({ "note": "b" }))]),
        ],
        "token cap: per-run token cap 8 exceeded",
        true,
    );
    run_cap_case(
        |settings| {
            let background = settings
                .background
                .get_or_insert_with(BackgroundSettings::default);
            background.per_run_max_turns = windagent_types::SafeU64::new(1);
        },
        vec![MockStep::ToolCallsWithUsage(vec![tool(
            "orch_note",
            json!({ "note": "a" }),
        )])],
        "turn cap: per-run turn cap 1 exceeded",
        true,
    );
    run_cap_case(
        |settings| {
            let background = settings
                .background
                .get_or_insert_with(BackgroundSettings::default);
            background.per_run_timeout_secs = windagent_types::SafeU64::new(1);
        },
        vec![MockStep::Stall],
        "timeout: per-run timeout 1s exceeded",
        true,
    );
    run_cap_case(
        |settings| {
            settings.budgets = vec![Budget {
                id: "bg".to_string(),
                scope: BudgetScope::Background,
                provider_id: None,
                scope_id: None,
                period: BudgetPeriod::Day,
                limit_usd: "0".to_string(),
            }];
        },
        vec![MockStep::Text("never reached".to_string())],
        "budget_exhausted:",
        false,
    );
}

#[test]
fn f10_3_disk_gate_keeps_worker_pending_with_one_status_mail() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![MockStep::ToolCalls(vec![done_tool(
        "Task finished. Disk is fine. Done.",
    )])]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    write_settings(&profile, |settings| {
        settings.orchestration.as_mut().unwrap().min_free_disk_gb =
            windagent_types::SafeU64::new(10);
    });
    let workspace = common::WorkspaceFixture::new(&[("README.md", "hello\n")]);
    set_test_free_disk_bytes(Some(0));
    let mut client = Client::in_process(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let coord = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock-coord", "model_id": "mock-coord" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    )["session"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    client.subscribe(&[&format!("session:{coord}")]);

    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({
                    "objective": "F10 parallel test",
                    "tasks": [
                        { "key": "a", "title": "Task A", "spec": "Do A." },
                        { "key": "b", "title": "Task B", "spec": "Do B." }
                    ]
                }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    let turn_id = client.prompt(&coord, "plan");
    client.wait_for_turn_end(&coord, &turn_id, Duration::from_secs(30));
    let runs = client.call("orchestration.run.list", json!({}));
    let run_id = runs["items"][0]["run_id"]
        .as_str()
        .expect("run id")
        .to_string();
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let ids: std::collections::HashMap<String, String> = detail["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| {
            (
                task["title"].as_str().expect("title").to_string(),
                task["task_id"].as_str().expect("task id").to_string(),
            )
        })
        .collect();

    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![orch_start_tool(
                &ids["Task A"],
                "mock-worker/mock-worker",
                "shared",
            )]),
            MockStep::Text("started A".to_string()),
        ],
    );
    let turn_id = client.prompt(&coord, "start A");
    client.wait_for_turn_end(&coord, &turn_id, Duration::from_secs(30));
    // The disk status mail wakes the coordinator; wait for that turn too.
    client.wait_next_turn_end(&coord, Duration::from_secs(30));
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let dispatch_a = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(all_workers(&detail)[0]["state"], "queued");
    assert!(
        wait_until(Duration::from_secs(30), || {
            let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
            messages["items"]
                .as_array()
                .is_some_and(|list| list.iter().filter(|m| m["kind"] == "status").count() == 1)
        }),
        "missing disk status mail"
    );
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let status = messages["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "status")
        .unwrap()
        .clone();
    assert_eq!(status["from"], "system");
    assert_eq!(status["worker_id"], dispatch_a);
    assert_eq!(status["subject"], "worker waiting for free disk");
    let body = status["body"].as_str().unwrap_or_default();
    assert!(body.contains("threshold 10 GB"), "{body}");
    assert!(body.contains(&dispatch_a), "{body}");
    assert!(mock_worker.requests().is_empty());

    // A second start gets its own mail; repeated events do not duplicate.
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![orch_start_tool(
                &ids["Task B"],
                "mock-worker/mock-worker",
                "shared",
            )]),
            MockStep::Text("started B".to_string()),
        ],
    );
    let turn_id = client.prompt(&coord, "start B");
    client.wait_for_turn_end(&coord, &turn_id, Duration::from_secs(30));
    client.wait_next_turn_end(&coord, Duration::from_secs(30));
    assert!(wait_until(Duration::from_secs(30), || {
        let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
        messages["items"]
            .as_array()
            .is_some_and(|list| list.iter().filter(|m| m["kind"] == "status").count() == 2)
    }));
    client.call("setting.update", json!({}));
    std::thread::sleep(Duration::from_millis(250));
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    assert_eq!(
        messages["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == "status")
            .count(),
        2,
        "no duplicate disk mail for the same blocked episode: {messages}"
    );
    assert!(mock_worker.requests().is_empty());

    // 5 GiB is still below the 10 GB threshold; 20 GiB passes and starts both.
    set_test_free_disk_bytes(Some(5 * 1024 * 1024 * 1024));
    client.call("setting.update", json!({}));
    std::thread::sleep(Duration::from_millis(250));
    assert!(mock_worker.requests().is_empty(), "5 GiB must stay blocked");
    set_test_free_disk_bytes(Some(20 * 1024 * 1024 * 1024));
    client.call("setting.update", json!({}));
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let list = all_workers(&detail);
        if list.len() == 2 && list.iter().all(|w| w["state"] == "succeeded") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for run {run_id}: {detail}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(mock_worker.requests().len(), 2);
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    assert_eq!(
        messages["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == "status")
            .count(),
        2,
        "no new waiting mail after disk becomes available"
    );
    set_test_free_disk_bytes(None);
    client.close();
}

fn target_script() -> String {
    "New-Item -ItemType Directory -Force $env:CARGO_TARGET_DIR | Out-Null; \
     Set-Content (Join-Path $env:CARGO_TARGET_DIR 'marker.txt') x; \
     Write-Output \"TARGET=$env:CARGO_TARGET_DIR\"; \
     $release = Join-Path $env:CARGO_TARGET_DIR 'release'; \
     while (-not (Test-Path $release)) { Start-Sleep -Milliseconds 50 }"
        .to_string()
}

#[test]
fn f10_4_worker_target_is_host_owned_and_removed_after_completion() {
    // Shared isolation worker.
    {
        let mock_coord = MockProvider::start(vec![]);
        let mock_worker = MockProvider::start(vec![
            MockStep::ToolCalls(vec![tool(
                "run_command",
                json!({ "command": target_script(), "shell": "pwsh" }),
            )]),
            MockStep::ToolCalls(vec![done_tool("Target written. Done. Bye.")]),
        ]);
        let profile = ProfileFixture::new();
        profile.write_catalog(&[
            ("mock-coord".to_string(), mock_coord.port),
            ("mock-worker".to_string(), mock_worker.port),
        ]);
        write_settings(&profile, |_| {});
        let workspace = common::WorkspaceFixture::new(&[
            ("README.md", "hello\n"),
            ("target/sentinel.txt", "keep\n"),
        ]);
        let (mut client, coord) =
            spawn_orch(&profile, workspace.path(), &["mock-coord", "mock-worker"]);
        let run_id = plan_turn(
            &mut client,
            &coord,
            &mock_coord,
            json!([{ "key": "a", "title": "Task A", "spec": "Build." }]),
        );
        let ids = task_ids_by_title(&mut client, &run_id);
        script_from(
            &mock_coord,
            vec![
                MockStep::ToolCalls(vec![orch_start_tool(
                    &ids["Task A"],
                    "mock-worker/mock-worker",
                    "shared",
                )]),
                MockStep::Text("started".to_string()),
            ],
        );
        prompt_and_wait(&mut client, &coord, "start");
        let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
            all_workers(detail)
                .first()
                .is_some_and(|w| w["worker_id"].is_string())
        });
        let dispatch_id = all_workers(&detail)[0]["worker_id"]
            .as_str()
            .unwrap()
            .to_string();
        let target = profile
            .root()
            .join("orchestration")
            .join("targets")
            .join(&dispatch_id);
        assert!(
            wait_until(Duration::from_secs(60), || target
                .join("marker.txt")
                .is_file()),
            "worker did not build into its host-owned target dir {}",
            target.display()
        );
        assert!(
            !workspace.path().join("target").join("marker.txt").exists(),
            "worker must not write into the workspace target/"
        );
        fs::write(target.join("release"), "go").expect("release");
        wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
            all_workers(detail)
                .first()
                .is_some_and(|w| w["state"] == "succeeded")
        });
        assert!(
            !target.exists(),
            "target dir must be removed when the worker ends"
        );
        assert_eq!(
            fs::read_to_string(workspace.path().join("target").join("sentinel.txt")).unwrap(),
            "keep\n",
            "workspace target/sentinel must be untouched"
        );
        client.close();
    }
    // Worktree isolation worker: target is still under the profile, never in
    // the worktree, and the tool output reports it.
    {
        let mock_coord = MockProvider::start(vec![]);
        let mock_worker = MockProvider::start(vec![
            MockStep::ToolCalls(vec![tool(
                "run_command",
                json!({ "command": target_script(), "shell": "pwsh" }),
            )]),
            MockStep::ToolCalls(vec![done_tool("Target written. Done. Bye.")]),
        ]);
        let profile = ProfileFixture::new();
        profile.write_catalog(&[
            ("mock-coord".to_string(), mock_coord.port),
            ("mock-worker".to_string(), mock_worker.port),
        ]);
        write_settings(&profile, |_| {});
        let repo = git_repo(&[("README.md", "hello\n"), ("target/sentinel.txt", "keep\n")]);
        let (mut client, coord) = spawn_orch(&profile, repo.path(), &["mock-coord", "mock-worker"]);
        let run_id = plan_turn(
            &mut client,
            &coord,
            &mock_coord,
            json!([{ "key": "a", "title": "Task A", "spec": "Build." }]),
        );
        let ids = task_ids_by_title(&mut client, &run_id);
        script_from(
            &mock_coord,
            vec![
                MockStep::ToolCalls(vec![orch_start_tool(
                    &ids["Task A"],
                    "mock-worker/mock-worker",
                    "worktree",
                )]),
                MockStep::Text("started".to_string()),
            ],
        );
        prompt_and_wait(&mut client, &coord, "start");
        let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
            all_workers(detail)
                .first()
                .is_some_and(|w| w["worker_id"].is_string())
        });
        let dispatch_id = all_workers(&detail)[0]["worker_id"]
            .as_str()
            .unwrap()
            .to_string();
        let target = profile
            .root()
            .join("orchestration")
            .join("targets")
            .join(&dispatch_id);
        assert!(
            wait_until(Duration::from_secs(60), || target
                .join("marker.txt")
                .is_file()),
            "worktree worker did not build into its host-owned target dir"
        );
        fs::write(target.join("release"), "go").expect("release");
        let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
            all_workers(detail)
                .first()
                .is_some_and(|w| w["state"] == "succeeded")
        });
        assert!(
            !target.exists(),
            "target dir must be removed after completion"
        );
        let worker = all_workers(&detail)[0];
        let files = worker["files"].as_array().cloned().unwrap_or_default();
        assert!(
            files
                .iter()
                .all(|file| !file["path"].as_str().unwrap_or("").contains("target")),
            "target must not leak into ChangeSet: {files:?}"
        );
        // The worker session log records the TARGET=... output.
        let worker_session = worker["session_id"]
            .as_str()
            .expect("worker session id")
            .to_string();
        let items = client.call(
            "session.get",
            json!({ "session_id": worker_session, "limit": 200 }),
        );
        let joined = serde_json::to_string(&items).expect("items json");
        let expected = format!("TARGET={}", target.display());
        assert!(
            joined.contains(&expected.replace('\\', "\\\\"))
                || joined.contains(&expected.replace('\\', "/")),
            "tool output should report {expected}: {joined}"
        );
        assert!(
            !repo.path().join("target").join("marker.txt").exists(),
            "no target/ inside the main workspace"
        );
        client.close();
    }
}

#[test]
fn f10_5_shared_workspace_lock_serializes_shared_workers_and_gates_background_runs() {
    let mock_coord = MockProvider::start(vec![]);
    let flag1 = Arc::new(AtomicBool::new(false));
    let mock_w1 = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&flag1),
        "xong".to_string(),
    )]);
    let mock_w2 = MockProvider::start(vec![MockStep::WaitFor(
        Arc::new(AtomicBool::new(false)),
        "xong".to_string(),
    )]);
    let mock_w3 = MockProvider::start(vec![MockStep::ToolCalls(vec![done_tool(
        "Worktree worker done. Fine. Bye.",
    )])]);
    let flag_bg = Arc::new(AtomicBool::new(false));
    let mock_bg = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&flag_bg),
        "done".to_string(),
    )]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-w1".to_string(), mock_w1.port),
        ("mock-w2".to_string(), mock_w2.port),
        ("mock-w3".to_string(), mock_w3.port),
        ("mock-bg".to_string(), mock_bg.port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut client, coord) = spawn_orch(
        &profile,
        repo.path(),
        &["mock-coord", "mock-w1", "mock-w2", "mock-w3", "mock-bg"],
    );
    let workspace_id = client.call("workspace.list", json!({}))["items"][0]["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let run_id = plan_turn(
        &mut client,
        &coord,
        &mock_coord,
        json!([
            { "key": "a", "title": "Shared 1", "spec": "Wait." },
            { "key": "b", "title": "Shared 2", "spec": "Wait." },
            { "key": "c", "title": "Worktree 3", "spec": "Do." }
        ]),
    );
    let ids = task_ids_by_title(&mut client, &run_id);
    // Start both shared workers and the worktree worker in one coordinator
    // turn: a later coordinator turn would wait for the shared workspace lock
    // (begin_turn takes the read side) while a shared worker holds it.
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![
                orch_start_tool(&ids["Shared 1"], "mock-w1/mock-w1", "shared"),
                orch_start_tool(&ids["Shared 2"], "mock-w2/mock-w2", "shared"),
                orch_start_tool(&ids["Worktree 3"], "mock-w3/mock-w3", "worktree"),
            ]),
            MockStep::Text("started all".to_string()),
        ],
    );
    prompt_and_wait(&mut client, &coord, "start all");
    assert!(
        wait_until(Duration::from_secs(60), || !mock_w1.requests().is_empty()),
        "shared worker 1 did not start"
    );
    // The worktree worker is not blocked by the shared workspace lock.
    wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .get(2)
            .is_some_and(|w| w["state"] == "succeeded")
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        mock_w2.requests().is_empty(),
        "shared worker 2 must wait for the workspace lock"
    );
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(all_workers(&detail)[1]["state"], "queued", "{detail}");

    // A shared background run on the same workspace stays queued while the
    // shared worker holds the lock.
    let bg_run = upsert_and_run(
        &mut client,
        &workspace_id,
        "shared-bg",
        "mock-bg/mock-bg",
        "shared",
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(run_state(&mut client, &bg_run), "queued");
    assert!(mock_bg.requests().is_empty());

    // Releasing worker 1 starts shared worker 2; the background run still waits.
    flag1.store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !mock_w2.requests().is_empty()),
        "shared worker 2 did not start after worker 1 ended"
    );
    assert_eq!(run_state(&mut client, &bg_run), "queued");
    assert!(mock_bg.requests().is_empty());
    close_with_timeout(client, Duration::from_secs(10));
}

#[test]
fn provider_failure_is_recorded_in_the_worker_last_error() {
    run_cap_case(
        |_| {},
        vec![MockStep::Error("server_error".to_string()); 40],
        "Provider trả lỗi",
        true,
    );
}
