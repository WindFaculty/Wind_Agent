//! API v4 orchestration over a real host: snapshot, events, worker controls
//! (pause, resume, reassign), worker logs, errors and a restart.

mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, tool};
use serde_json::{Value, json};
use windagent_protocol::v3::{OrchestrationSettings, SafeU64, SessionExecution};
use windagent_runtime_host::base::settings::default_settings;

const COORD: &str = "mock-coord";
const WORKER: &str = "mock-worker";

/// A small git repository, needed by worktree-isolated workers.
fn git_workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("workspace temp");
    fs::write(dir.path().join("README.md"), "demo\n").expect("write README");
    let run = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        command
            .args(args)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        let output = command.output().expect("run git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    run(&["init", "-q"]);
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    dir
}

fn profile_with_orchestration(coord_port: u16, worker_port: u16) -> ProfileFixture {
    let profile = ProfileFixture::new();
    let provider = |id: &str, port: u16| {
        json!({
            "id": id,
            "name": format!("Mock {id}"),
            "protocol": "openai_chat",
            "base_url": format!("http://127.0.0.1:{port}/v1"),
            "auth": "none",
            "include_usage": false,
        })
    };
    let model = |provider_id: &str, model_id: &str| {
        json!({
            "provider_id": provider_id,
            "model_id": model_id,
            "display_name": model_id,
            "context_window": 128_000,
            "max_output_tokens": 4096,
            "supports_tools": true,
            "supports_reasoning": false,
        })
    };
    let catalog = json!({
        "providers": [provider(COORD, coord_port), provider(WORKER, worker_port)],
        "models": [
            model(COORD, COORD),
            model(WORKER, "mock-worker"),
            model(WORKER, "other-model"),
        ],
    });
    fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec_pretty(&catalog).expect("catalog"),
    )
    .expect("write catalog");
    let mut settings = default_settings();
    settings.default_execution = Some(SessionExecution::Host);
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        circuit_breaker_failures: 3,
        max_depth: 2,
        max_parallel_workers: SafeU64::new(4),
        min_free_disk_gb: SafeU64::new(0),
        coordinator_can_approve: true,
        triggers: Default::default(),
        external_workers_enabled: false,
        worker_desktop: false,
    });
    fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("settings"),
    )
    .expect("write settings");
    profile
}

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn task_completed(client: &mut Client, session_id: &str) -> bool {
    let whole = client.call("session.get", json!({ "session_id": session_id }));
    whole["turns"]
        .as_array()
        .and_then(|turns| turns.last())
        .is_some_and(|turn| turn["state"] == "completed")
}

fn wait_event(
    client: &mut Client,
    topic: &str,
    kind: &str,
    check: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "no matching {kind} on {topic}");
        let data = client.event(topic, kind);
        if check(&data) {
            return data;
        }
    }
}

fn worker_of(run: &Value, worker_id: &str) -> Value {
    run["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|task| task["workers"].as_array().cloned().unwrap_or_default())
        .find(|worker| worker["worker_id"] == worker_id)
        .unwrap_or(Value::Null)
}

#[test]
fn orchestration_controls_events_logs_and_restart_over_v4() {
    let mock_coord = MockProvider::start(vec![]);
    let release_worker = Arc::new(AtomicBool::new(false));
    let mock_worker = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("orch_note", json!({ "note": "đang làm" }))]),
        MockStep::WaitFor(Arc::clone(&release_worker), "xong".to_string()),
    ]);
    let profile = profile_with_orchestration(mock_coord.port, mock_worker.port);
    let workspace = git_workspace();

    let (mut client, hello) = Client::open(&profile);
    assert_eq!(hello["api_version"], 4);
    let runners = client.call("orchestration.runner.list", json!({}));
    assert_eq!(runners["items"][0]["runner"], "internal", "{runners}");
    assert_eq!(runners["items"][0]["available"], true, "{runners}");

    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    let workspace_id = opened["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": COORD, "model_id": COORD },
            "permission": "auto",
            "mode": "orchestrate",
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("session")
        .to_string();

    // Plan a run with two tasks, both assigned to a worker.
    mock_coord.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_plan",
            json!({
                "objective": "Hai worker cho màn Quản lý",
                "tasks": [
                    { "key": "a", "title": "Việc A", "spec": "Làm việc A" },
                    { "key": "b", "title": "Việc B", "spec": "Làm việc B" },
                ],
            }),
        )]),
        MockStep::Text("planned".to_string()),
    ]);
    client.call(
        "turn.start",
        json!({ "session_id": session_id, "content": [{ "type": "text", "text": "lập kế hoạch" }] }),
    );
    wait_until(Duration::from_secs(10), || {
        task_completed(&mut client, &session_id)
    });
    let runs = client.call(
        "orchestration.run.list",
        json!({ "workspace_id": workspace_id }),
    );
    let run_id = runs["items"][0]["run_id"]
        .as_str()
        .expect("run id")
        .to_string();
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_ids: Vec<String> = snapshot["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|task| task["task_id"].as_str().expect("task id").to_string())
        .collect();
    assert_eq!(task_ids.len(), 2, "{snapshot}");

    mock_coord.set_steps(vec![
        MockStep::Text("unused".to_string()),
        MockStep::Text("unused".to_string()),
        MockStep::ToolCalls(vec![
            tool("orch_start", json!({ "task_id": task_ids[0], "agent": "internal", "model_ref": format!("{WORKER}/mock-worker"), "isolation": "worktree" })),
            tool("orch_start", json!({ "task_id": task_ids[1], "agent": "internal", "model_ref": format!("{WORKER}/mock-worker"), "isolation": "worktree" })),
        ]),
        MockStep::Text("started".to_string()),
    ]);
    client.call(
        "turn.start",
        json!({ "session_id": session_id, "content": [{ "type": "text", "text": "bắt đầu" }] }),
    );
    wait_until(Duration::from_secs(10), || {
        task_completed(&mut client, &session_id)
    });
    wait_until(Duration::from_secs(30), || {
        let snap = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let workers: Vec<Value> = snap["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|task| task["workers"].as_array().cloned().unwrap_or_default())
            .collect();
        workers.len() == 2 && workers.iter().all(|w| w["state"] == "running")
    });
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let workers: Vec<Value> = snapshot["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .flat_map(|task| task["workers"].as_array().cloned().unwrap_or_default())
        .collect();
    let worker_a = workers[0]["worker_id"]
        .as_str()
        .expect("worker a")
        .to_string();
    let worker_b = workers[1]["worker_id"]
        .as_str()
        .expect("worker b")
        .to_string();
    assert_eq!(snapshot["run"]["state"], "running", "{snapshot}");
    let overview = client.call("overview.get", json!({}));
    let entry = overview["overview"]["orchestrations"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["orchestration_run_id"] == run_id.as_str())
        })
        .expect("run in overview");
    assert_eq!(entry["workers_running"], 2, "{overview}");
    assert_eq!(entry["workers_waiting"], 0, "{overview}");
    assert_eq!(entry["session_id"], session_id.as_str(), "{overview}");
    assert_eq!(entry["workspace_id"], workspace_id.as_str(), "{overview}");
    assert_eq!(entry["title"], "Hai worker cho màn Quản lý", "{overview}");

    let topic = format!("orchestration:{run_id}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": topic, "since": snapshot["watermark"] }] }),
    );

    // Pause: event + log + invalid second pause.
    let paused = client.call(
        "orchestration.worker.pause",
        json!({ "worker_id": worker_a }),
    );
    assert_eq!(paused["state"], "paused", "{paused}");
    assert_eq!(
        paused["activity"], "Tạm dừng theo yêu cầu của bạn",
        "{paused}"
    );
    let updated = wait_event(&mut client, &topic, "worker.updated", |data| {
        data["worker_id"] == worker_a.as_str() && data["state"] == "paused"
    });
    assert_eq!(
        updated["task_id"], snapshot["tasks"][0]["task_id"],
        "{updated}"
    );
    let logged = wait_event(&mut client, &topic, "worker.logged", |data| {
        data["worker_id"] == worker_a.as_str() && data["entry"]["text"] == "Bạn tạm dừng"
    });
    assert!(logged["entry"]["at_ms"].is_number(), "{logged}");
    let refused = client.error(
        "orchestration.worker.pause",
        json!({ "worker_id": worker_a }),
    );
    assert_eq!(refused["code"], "invalid_state", "{refused}");

    // Resume while the turn is still in flight: the worker keeps running.
    let resumed = client.call(
        "orchestration.worker.resume",
        json!({ "worker_id": worker_a }),
    );
    assert_ne!(resumed["state"], "paused", "{resumed}");
    wait_event(&mut client, &topic, "worker.updated", |data| {
        data["worker_id"] == worker_a.as_str() && data["state"] != "paused"
    });
    wait_event(&mut client, &topic, "worker.logged", |data| {
        data["worker_id"] == worker_a.as_str() && data["entry"]["text"] == "Bạn cho tiếp tục"
    });
    let refused = client.error(
        "orchestration.worker.resume",
        json!({ "worker_id": worker_a }),
    );
    assert_eq!(refused["code"], "invalid_state", "{refused}");

    // Worker log pages from newest to oldest without gaps.
    let page1 = client.call(
        "orchestration.worker.log.list",
        json!({ "worker_id": worker_a, "limit": 1 }),
    );
    assert_eq!(page1["items"].as_array().map(Vec::len), Some(1), "{page1}");
    assert_eq!(page1["items"][0]["text"], "Bạn cho tiếp tục", "{page1}");
    let cursor = page1["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_string();
    let page2 = client.call(
        "orchestration.worker.log.list",
        json!({ "worker_id": worker_a, "cursor": cursor, "limit": 5 }),
    );
    let texts: Vec<&str> = page2["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|entry| entry["text"].as_str().expect("text"))
        .collect();
    assert!(texts.contains(&"Bạn tạm dừng"), "{texts:?}");
    assert!(texts.contains(&"Bắt đầu làm việc"), "{texts:?}");
    let bad = client.error(
        "orchestration.worker.log.list",
        json!({ "worker_id": worker_a, "cursor": "xấu" }),
    );
    assert_eq!(bad["code"], "invalid_params", "{bad}");

    // Reassign the second worker to another model: a new worker appears, the
    // old one is stopped and keeps its history.
    let reassigned = client.call(
        "orchestration.worker.reassign",
        json!({
            "worker_id": worker_b,
            "model_ref": { "provider_id": WORKER, "model_id": "other-model" },
        }),
    );
    let new_worker = reassigned["worker_id"]
        .as_str()
        .expect("new worker")
        .to_string();
    assert_ne!(new_worker, worker_b);
    assert_eq!(reassigned["runner"], "internal", "{reassigned}");
    assert_eq!(
        reassigned["model_ref"]["model_id"], "other-model",
        "{reassigned}"
    );
    assert_eq!(
        reassigned["task_id"], snapshot["tasks"][1]["task_id"],
        "{reassigned}"
    );
    wait_until(Duration::from_secs(30), || {
        let snap = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let old = worker_of(&snap, &worker_b);
        let new = worker_of(&snap, &new_worker);
        old["state"] == "stopped" && new["state"] != "queued"
    });
    let snap = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let old = worker_of(&snap, &worker_b);
    assert_eq!(old["state"], "stopped", "{old}");
    assert_eq!(old["activity"], "Đã giao lại cho worker khác", "{old}");
    assert_eq!(old["task_id"], snapshot["tasks"][1]["task_id"], "{old}");
    let old_log = client.call(
        "orchestration.worker.log.list",
        json!({ "worker_id": worker_b }),
    );
    assert!(
        old_log["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|entry| entry["text"] == "Giao lại cho worker khác"),
        "{old_log}"
    );

    // Unknown run and unknown worker are not found.
    let missing = client.error("orchestration.run.get", json!({ "run_id": "run_không_có" }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    let missing = client.error(
        "orchestration.worker.pause",
        json!({ "worker_id": "wrk_không_có" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");

    // Pause the first worker, let its turn end so it parks, restart the host:
    // the view and the log are still there and the worker is still paused.
    client.call(
        "orchestration.worker.pause",
        json!({ "worker_id": worker_a }),
    );
    release_worker.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(500));
    client.close();

    let (mut client, _) = Client::open(&profile);
    let snap = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let parked = worker_of(&snap, &worker_a);
    assert_eq!(parked["state"], "paused", "{parked}");
    assert!(parked["started_ms"].is_number(), "{parked}");
    assert!(
        parked["calls"].as_u64().is_some_and(|calls| calls >= 1),
        "{parked}"
    );
    let log = client.call(
        "orchestration.worker.log.list",
        json!({ "worker_id": worker_a }),
    );
    assert!(
        log["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|entry| entry["text"] == "Bạn tạm dừng"),
        "{log}"
    );
    let tasks = client.call("orchestration.task.list", json!({ "run_id": run_id }));
    assert_eq!(tasks["items"].as_array().map(Vec::len), Some(2), "{tasks}");
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    assert!(messages["items"].is_array(), "{messages}");
    client.close();
}
