//! F10 (TASK-ORCH-010): shared parallel cap (global FIFO between background
//! runs and orchestration workers), per-worker caps/budget, disk gate, worker
//! target dir and shared workspace lock — through the real host with mock
//! providers.

mod common;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, ToolCallSpec, tool};
use serde_json::{Value, json};
use windagent_protocol::v3::{
    BackgroundSettings, Budget, BudgetPeriod, BudgetScope, HostSettings, OrchestrationSettings,
};

fn write_settings(profile: &ProfileFixture, mutate: impl FnOnce(&mut HostSettings)) {
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        circuit_breaker_failures: 3,
        max_depth: 2,
        max_parallel_workers: windagent_protocol::v3::SafeU64::new(6),
        min_free_disk_gb: windagent_protocol::v3::SafeU64::new(0),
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

fn settings_update(host: &mut HostProcess, mutate: impl FnOnce(&mut Value)) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    mutate(&mut settings);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn set_credentials(host: &mut HostProcess, providers: &[&str]) {
    for provider in providers {
        let res = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(res.get("error").is_none(), "{provider}: {res}");
    }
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

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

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

fn spawn_orch(
    profile: &ProfileFixture,
    workspace: &Path,
    providers: &[&str],
) -> (HostProcess, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    set_credentials(&mut host, providers);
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

fn single_run_id(host: &mut HostProcess) -> String {
    let runs = host.request("orch/run.list", json!({}));
    assert!(runs.get("error").is_none(), "{runs}");
    let runs = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["id"].as_str().expect("run id").to_string()
}

fn plan_turn(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    tasks: Value,
) -> String {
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
    host.prompt(coord, "plan");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    single_run_id(host)
}

fn task_ids_by_title(
    host: &mut HostProcess,
    run_id: &str,
) -> std::collections::HashMap<String, String> {
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    detail["result"]["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| {
            (
                task["title"].as_str().expect("title").to_string(),
                task["id"].as_str().expect("task id").to_string(),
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
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn run_state(host: &mut HostProcess, run_id: &str) -> String {
    let res = host.request("run/get", json!({ "run_id": run_id }));
    res["result"]["run"]["state"]
        .as_str()
        .unwrap_or("?")
        .to_string()
}

fn upsert_and_run(
    host: &mut HostProcess,
    workspace_id: &str,
    name: &str,
    model_ref: &str,
) -> String {
    let (provider, model) = model_ref.split_once('/').expect("provider/model");
    let upsert = host.request(
        "schedule/upsert",
        json!({
            "schedule": {
                "name": name,
                "enabled": true,
                "paused": false,
                "trigger": { "type": "every", "every_seconds": 3600 },
                "prompt": "run the background task",
                "model_ref": { "provider_id": provider, "model_id": model },
                "isolation": "worktree",
                "workspace_id": workspace_id,
            }
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");
    let schedule_id = upsert["result"]["schedule"]["id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    let run_now = host.request("schedule/run_now", json!({ "schedule_id": schedule_id }));
    assert!(run_now.get("error").is_none(), "{run_now}");
    run_now["result"]["run_id"]
        .as_str()
        .expect("run id")
        .to_string()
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
                .max_parallel_workers = windagent_protocol::v3::SafeU64::new(6);
            settings.background = Some(BackgroundSettings::default());
        });
        let repo = git_repo(&[("README.md", "hello\n")]);
        let mut providers: Vec<String> = vec!["mock-coord".to_string()];
        providers.extend((0..7).map(|index| format!("mock-w{index}")));
        let provider_refs: Vec<&str> = providers.iter().map(String::as_str).collect();
        let (mut host, coord) = spawn_orch(&profile, repo.path(), &provider_refs);

        let tasks: Vec<Value> = (1..=7)
            .map(|index| json!({ "key": format!("t{index}"), "title": format!("Task {index}"), "spec": "Wait." }))
            .collect();
        let run_id = plan_turn(&mut host, &coord, &mock_coord, Value::Array(tasks));
        let ids = task_ids_by_title(&mut host, &run_id);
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
        host.prompt(&coord, "start all");
        host.wait_for_turn_completed(&coord, Duration::from_secs(30));

        // Six workers reach the model (blocked in WaitFor), the seventh stays
        // pending; the dispatched count never exceeds 6 while polling.
        let mut max_dispatched = 0usize;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
            let dispatches = detail["result"]["dispatches"]
                .as_array()
                .expect("dispatches");
            let dispatched = dispatches
                .iter()
                .filter(|dispatch| dispatch["state"] == "dispatched")
                .count();
            max_dispatched = max_dispatched.max(dispatched);
            let pending = dispatches
                .iter()
                .filter(|dispatch| dispatch["state"] == "pending")
                .count();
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
        let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
        let pending_dispatch = detail["result"]["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|dispatch| dispatch["state"] == "pending")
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
        let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
        let pending_after = detail["result"]["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|dispatch| dispatch["state"] == "pending")
            .count();
        assert_eq!(pending_after, 0, "{detail}");
        // Releasing the rest lets every worker finish (exit without done).
        for flag in &flags[1..] {
            flag.store(true, Ordering::SeqCst);
        }
        wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
            detail["dispatches"].as_array().is_some_and(|dispatches| {
                dispatches.iter().all(|dispatch| {
                    dispatch["state"] != "pending" && dispatch["state"] != "dispatched"
                })
            })
        });
        assert_eq!(host.shutdown().code(), Some(0));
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
            max_parallel_runs: windagent_protocol::v3::SafeU64::new(6),
            ..Default::default()
        });
    });
    let repo = git_repo(&[("README.md", "hello\n")]);
    let mut providers: Vec<String> = vec!["mock-coord".to_string()];
    providers.extend((0..5).map(|index| format!("mock-b{index}")));
    providers.extend((0..2).map(|index| format!("mock-w{index}")));
    let provider_refs: Vec<&str> = providers.iter().map(String::as_str).collect();
    let (mut host, coord) = spawn_orch(&profile, repo.path(), &provider_refs);

    let workspace_id =
        host.request("workspace/list", json!({}))["result"]["workspaces"][0]["workspace_id"]
            .as_str()
            .expect("workspace id")
            .to_string();
    let mut run_ids = Vec::new();
    for index in 0..5 {
        run_ids.push(upsert_and_run(
            &mut host,
            &workspace_id,
            &format!("bg-{index}"),
            &format!("mock-b{index}/mock-b{index}"),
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
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "w1", "title": "Worker 1", "spec": "Wait." },
            { "key": "w2", "title": "Worker 2", "spec": "Wait." }
        ]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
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
    host.prompt(&coord, "start workers");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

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
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let dispatched = detail["result"]["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|dispatch| dispatch["state"] == "dispatched")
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
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let dispatched = detail["result"]["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|dispatch| dispatch["state"] == "dispatched")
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
    let _ = host.shutdown_with_timeout(Duration::from_secs(10));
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
            max_parallel_runs: windagent_protocol::v3::SafeU64::new(1),
            ..Default::default()
        });
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = windagent_protocol::v3::SafeU64::new(1);
    });
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_orch(
        &profile,
        repo.path(),
        &["mock-coord", "mock-r1", "mock-w1", "mock-r2"],
    );
    let workspace_id =
        host.request("workspace/list", json!({}))["result"]["workspaces"][0]["workspace_id"]
            .as_str()
            .expect("workspace id")
            .to_string();
    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "w", "title": "Task W", "spec": "Wait." }]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);

    let bg1 = upsert_and_run(&mut host, &workspace_id, "r1", "mock-r1/mock-r1");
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
    host.prompt(&coord, "start W1");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    std::thread::sleep(Duration::from_millis(40));
    let bg2 = upsert_and_run(&mut host, &workspace_id, "r2", "mock-r2/mock-r2");
    std::thread::sleep(Duration::from_millis(200));
    assert!(w1.requests().is_empty(), "W1 must wait for the single slot");
    assert!(r2.requests().is_empty(), "R2 must wait for the single slot");
    assert_eq!(run_state(&mut host, &bg2), "queued");

    // Releasing R1: W1 (T2) goes before R2 (T3).
    flags[0].store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !w1.requests().is_empty()),
        "W1 did not start after R1 finished"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(r2.requests().is_empty(), "R2 must stay queued behind W1");
    assert_eq!(run_state(&mut host, &bg2), "queued");
    // Releasing W1 lets R2 run.
    flags[1].store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !r2.requests().is_empty()),
        "R2 did not start after W1 finished"
    );
    flags[2].store(true, Ordering::SeqCst);
    let _ = bg1;
    let _ = host.shutdown_with_timeout(Duration::from_secs(10));
}

/// Sets the worker limit of a session over API v4, in a host run of its own.
fn limit_workers(profile: &ProfileFixture, session_id: &str, max_workers: u32) {
    let mut host = HostProcess::spawn(profile);
    let calls = [
        (
            "system.handshake",
            json!({ "api_version": 4, "client": { "name": "test", "version": "1" } }),
        ),
        (
            "session.config.set",
            json!({ "session_id": session_id, "max_workers": max_workers }),
        ),
        ("system.shutdown", json!({})),
    ];
    for (id, (method, params)) in calls.into_iter().enumerate() {
        host.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
            "request_id": format!("r{id}"),
        }));
        let reply = host
            .wait_for(Duration::from_secs(60), |message| message["id"] == id)
            .unwrap_or_else(|| panic!("no reply to {method}"));
        assert!(reply.get("error").is_none(), "{method}: {reply}");
    }
    host.wait_for_exit(Duration::from_secs(10))
        .expect("host stops");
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
    let (mut host, coord) = spawn_orch(&profile, repo.path(), &providers);
    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "a", "title": "Task 0", "spec": "Wait." },
            { "key": "b", "title": "Task 1", "spec": "Wait." }
        ]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
    let _ = host.shutdown_with_timeout(Duration::from_secs(10));
    limit_workers(&profile, &coord, 1);

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credentials(&mut host, &providers);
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
    host.prompt(&coord, "start both");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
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
    let _ = host.shutdown_with_timeout(Duration::from_secs(10));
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
            max_parallel_runs: windagent_protocol::v3::SafeU64::new(1),
            ..Default::default()
        });
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = windagent_protocol::v3::SafeU64::new(1);
    });
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) =
        spawn_orch(&profile, repo.path(), &["mock-coord", "mock-w1", "mock-r1"]);
    let workspace_id =
        host.request("workspace/list", json!({}))["result"]["workspaces"][0]["workspace_id"]
            .as_str()
            .expect("workspace id")
            .to_string();
    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "w", "title": "Task W", "spec": "Wait." }]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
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
    host.prompt(&coord, "start W1");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    assert!(
        wait_until(Duration::from_secs(60), || !w1.requests().is_empty()),
        "W1 did not start"
    );
    std::thread::sleep(Duration::from_millis(40));
    let bg = upsert_and_run(&mut host, &workspace_id, "r1", "mock-r1/mock-r1");
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        r1.requests().is_empty(),
        "background run must wait for the worker"
    );
    assert_eq!(run_state(&mut host, &bg), "queued");
    flag_w.store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !r1.requests().is_empty()),
        "background run did not start after the worker finished"
    );
    flag_r.store(true, Ordering::SeqCst);
    let _ = host.shutdown_with_timeout(Duration::from_secs(10));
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
    let (mut host, coord) = spawn_orch(&profile, workspace.path(), &["mock-coord", "mock-worker"]);
    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([{ "key": "a", "title": "Task A", "spec": "Do A." }]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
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
    host.prompt(&coord, "start");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        // The host writes the worker's `last_error` just after the state.
        let dispatch = &detail["dispatches"][0];
        (dispatch["state"] == "failed" || dispatch["state"] == "circuit_broken")
            && dispatch["worker"]["last_error"].is_string()
    });
    let dispatch = &detail["dispatches"][0];
    let summary = dispatch["summary"].as_str().unwrap_or_default().to_string();
    assert!(summary.contains(expected_reason), "summary: {summary}");
    assert_eq!(dispatch["worker"]["state"], "failed", "{detail}");
    let last_error = dispatch["worker"]["last_error"]
        .as_str()
        .unwrap_or_default();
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
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let done = messages["result"]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["kind"] == "worker_done")
        .expect("worker_done mail");
    assert_eq!(done["from"], "system");
    assert_eq!(done["dispatch_id"], dispatch["id"]);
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
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f10_2_worker_caps_and_background_budget_fail_with_reason() {
    run_cap_case(
        |settings| {
            let background = settings
                .background
                .get_or_insert_with(BackgroundSettings::default);
            background.per_run_max_tokens = windagent_protocol::v3::SafeU64::new(8);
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
            background.per_run_max_turns = windagent_protocol::v3::SafeU64::new(1);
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
            background.per_run_timeout_secs = windagent_protocol::v3::SafeU64::new(1);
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
            windagent_protocol::v3::SafeU64::new(10);
    });
    let workspace = common::WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_orch(&profile, workspace.path(), &["mock-coord", "mock-worker"]);
    let set_free = |host: &mut HostProcess, bytes: Option<u64>| {
        let res = host.request("debug/set_test_free_disk_bytes", json!({ "bytes": bytes }));
        assert!(res.get("error").is_none(), "{res}");
    };
    set_free(&mut host, Some(0));

    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "a", "title": "Task A", "spec": "Do A." },
            { "key": "b", "title": "Task B", "spec": "Do B." }
        ]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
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
    host.prompt(&coord, "start A");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    // The disk status mail wakes the coordinator; wait for that turn too.
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let dispatch_a = detail["result"]["dispatches"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(detail["result"]["dispatches"][0]["state"], "pending");
    assert!(
        wait_until(Duration::from_secs(30), || {
            let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
            messages["result"]["messages"]
                .as_array()
                .is_some_and(|list| list.iter().filter(|m| m["kind"] == "status").count() == 1)
        }),
        "missing disk status mail"
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let status = messages["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "status")
        .unwrap()
        .clone();
    assert_eq!(status["from"], "system");
    assert_eq!(status["dispatch_id"], dispatch_a);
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
    host.prompt(&coord, "start B");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    assert!(wait_until(Duration::from_secs(30), || {
        let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
        messages["result"]["messages"]
            .as_array()
            .is_some_and(|list| list.iter().filter(|m| m["kind"] == "status").count() == 2)
    }));
    settings_update(&mut host, |_| {});
    std::thread::sleep(Duration::from_millis(250));
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    assert_eq!(
        messages["result"]["messages"]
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
    set_free(&mut host, Some(5 * 1024 * 1024 * 1024));
    settings_update(&mut host, |_| {});
    std::thread::sleep(Duration::from_millis(250));
    assert!(mock_worker.requests().is_empty(), "5 GiB must stay blocked");
    set_free(&mut host, Some(20 * 1024 * 1024 * 1024));
    settings_update(&mut host, |_| {});
    wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"]
            .as_array()
            .is_some_and(|list| list.len() == 2 && list.iter().all(|d| d["state"] == "completed"))
    });
    assert_eq!(mock_worker.requests().len(), 2);
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    assert_eq!(
        messages["result"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == "status")
            .count(),
        2,
        "no new waiting mail after disk becomes available"
    );
    set_free(&mut host, None);
    assert_eq!(host.shutdown().code(), Some(0));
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
        let (mut host, coord) =
            spawn_orch(&profile, workspace.path(), &["mock-coord", "mock-worker"]);
        let run_id = plan_turn(
            &mut host,
            &coord,
            &mock_coord,
            json!([{ "key": "a", "title": "Task A", "spec": "Build." }]),
        );
        let ids = task_ids_by_title(&mut host, &run_id);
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
        host.prompt(&coord, "start");
        host.wait_for_turn_completed(&coord, Duration::from_secs(30));
        let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
            detail["dispatches"][0]["id"].is_string()
        });
        let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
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
        wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
            detail["dispatches"][0]["state"] == "completed"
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
        assert_eq!(host.shutdown().code(), Some(0));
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
        let (mut host, coord) = spawn_orch(&profile, repo.path(), &["mock-coord", "mock-worker"]);
        let run_id = plan_turn(
            &mut host,
            &coord,
            &mock_coord,
            json!([{ "key": "a", "title": "Task A", "spec": "Build." }]),
        );
        let ids = task_ids_by_title(&mut host, &run_id);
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
        host.prompt(&coord, "start");
        host.wait_for_turn_completed(&coord, Duration::from_secs(30));
        let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
            detail["dispatches"][0]["id"].is_string()
        });
        let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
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
        let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
            detail["dispatches"][0]["state"] == "completed"
        });
        assert!(
            !target.exists(),
            "target dir must be removed after completion"
        );
        let files = detail["dispatches"][0]["files_modified"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            files
                .iter()
                .all(|file| !file.as_str().unwrap_or("").contains("target")),
            "target must not leak into ChangeSet: {files:?}"
        );
        // The worker session log records the TARGET=... output.
        let worker_session = detail["dispatches"][0]["worker"]["session_id"]
            .as_str()
            .expect("worker session id")
            .to_string();
        let items = host.request(
            "session/load",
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
        assert_eq!(host.shutdown().code(), Some(0));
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
    let (mut host, coord) = spawn_orch(
        &profile,
        repo.path(),
        &["mock-coord", "mock-w1", "mock-w2", "mock-w3", "mock-bg"],
    );
    let workspace_id =
        host.request("workspace/list", json!({}))["result"]["workspaces"][0]["workspace_id"]
            .as_str()
            .expect("workspace id")
            .to_string();
    let run_id = plan_turn(
        &mut host,
        &coord,
        &mock_coord,
        json!([
            { "key": "a", "title": "Shared 1", "spec": "Wait." },
            { "key": "b", "title": "Shared 2", "spec": "Wait." },
            { "key": "c", "title": "Worktree 3", "spec": "Do." }
        ]),
    );
    let ids = task_ids_by_title(&mut host, &run_id);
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
    host.prompt(&coord, "start all");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    assert!(
        wait_until(Duration::from_secs(60), || !mock_w1.requests().is_empty()),
        "shared worker 1 did not start"
    );
    // The worktree worker is not blocked by the shared workspace lock.
    wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][2]["state"] == "completed"
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        mock_w2.requests().is_empty(),
        "shared worker 2 must wait for the workspace lock"
    );
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(
        detail["result"]["dispatches"][1]["state"], "pending",
        "{detail}"
    );

    // A shared background run on the same workspace stays queued while the
    // shared worker holds the lock.
    let upsert = host.request(
        "schedule/upsert",
        json!({
            "schedule": {
                "name": "shared-bg",
                "enabled": true,
                "paused": false,
                "trigger": { "type": "every", "every_seconds": 3600 },
                "prompt": "run shared",
                "model_ref": { "provider_id": "mock-bg", "model_id": "mock-bg" },
                "isolation": "shared",
                "workspace_id": workspace_id,
            }
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");
    let schedule_id = upsert["result"]["schedule"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let run_now = host.request("schedule/run_now", json!({ "schedule_id": schedule_id }));
    assert!(run_now.get("error").is_none(), "{run_now}");
    let bg_run = run_now["result"]["run_id"].as_str().unwrap().to_string();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(run_state(&mut host, &bg_run), "queued");
    assert!(mock_bg.requests().is_empty());

    // Releasing worker 1 starts shared worker 2; the background run still waits.
    flag1.store(true, Ordering::SeqCst);
    assert!(
        wait_until(Duration::from_secs(60), || !mock_w2.requests().is_empty()),
        "shared worker 2 did not start after worker 1 ended"
    );
    assert_eq!(run_state(&mut host, &bg_run), "queued");
    assert!(mock_bg.requests().is_empty());
    let _ = host.shutdown_with_timeout(Duration::from_secs(10));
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
