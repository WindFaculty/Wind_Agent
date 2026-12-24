#![allow(dead_code)]

//! Shared setup for the API v4 management tests: a throwaway profile with a
//! coordinator mock and a worker mock, a small git workspace and a few
//! scripted turn helpers.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::common::v4::Client;
use crate::common::{MockProvider, MockStep, ProfileFixture, tool};
use serde_json::{Value, json};
use windagent_protocol::v3::{
    BackgroundSettings, OrchestrationSettings, SafeU64, SessionExecution,
};
use windagent_runtime_host::base::settings::default_settings;

pub const COORD: &str = "mock-coord";
pub const WORKER: &str = "mock-worker";

pub fn profile_with_orchestration(
    coord_port: u16,
    worker_port: u16,
    max_turns: Option<u64>,
) -> ProfileFixture {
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
    if let Some(turns) = max_turns {
        settings.background = Some(BackgroundSettings {
            per_run_max_turns: SafeU64::new(turns),
            ..BackgroundSettings::default()
        });
    }
    fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("settings"),
    )
    .expect("write settings");
    profile
}

fn git_run(cwd: &Path, args: &[&str]) {
    let mut command = std::process::Command::new("git");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
    command
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com");
    let output = command.output().expect("run git");
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

/// A small git repository, needed by worktree-isolated workers.
pub fn git_workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("workspace temp");
    fs::write(dir.path().join("README.md"), "demo\n").expect("write README");
    git_run(dir.path(), &["init", "-q"]);
    git_run(dir.path(), &["add", "-A"]);
    git_run(dir.path(), &["commit", "-q", "-m", "init"]);
    dir
}

/// A repository whose remote is a bare repository beside it, so a worker's
/// `git push origin HEAD` succeeds without touching anything real.
pub fn git_workspace_with_remote() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().expect("workspace root");
    let remote = root.path().join("remote.git");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&remote).expect("remote dir");
    fs::create_dir_all(&workspace).expect("workspace dir");
    git_run(&remote, &["init", "--bare", "--quiet"]);
    fs::write(workspace.join("README.md"), "demo\n").expect("write README");
    git_run(&workspace, &["init", "--quiet", "--initial-branch=main"]);
    git_run(&workspace, &["add", "-A"]);
    git_run(&workspace, &["commit", "--quiet", "-m", "init"]);
    git_run(
        &workspace,
        &["remote", "add", "origin", &remote.to_string_lossy()],
    );
    git_run(&workspace, &["push", "--quiet", "-u", "origin", "main"]);
    (root, workspace.clone(), remote)
}

pub fn remote_refs(remote: &Path) -> String {
    let output = std::process::Command::new("git")
        .args(["ls-remote", &remote.to_string_lossy()])
        .output()
        .expect("ls-remote");
    assert!(output.status.success(), "git ls-remote: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(Duration::from_millis(30));
    }
}

pub fn prompt_turn(client: &mut Client, session_id: &str, text: &str) -> String {
    let started = client.call(
        "turn.start",
        json!({ "session_id": session_id, "content": [{ "type": "text", "text": text }] }),
    );
    started["turn"]["turn_id"]
        .as_str()
        .expect("turn id")
        .to_string()
}

pub fn turn_finished(client: &mut Client, session_id: &str, turn_id: &str) -> bool {
    let whole = client.call("session.get", json!({ "session_id": session_id }));
    whole["turns"].as_array().is_some_and(|turns| {
        turns
            .iter()
            .any(|turn| turn["turn_id"] == turn_id && turn["state"] == "completed")
    })
}

/// Replaces the fake model's script from the point the harness has already
/// reached: steps before index `requests().len()` fail loudly if asked.
pub fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected earlier request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

pub fn open_coordinator(profile: &ProfileFixture, workspace: &Path) -> (Client, String, String) {
    let (mut client, hello) = Client::open(profile);
    assert_eq!(hello["api_version"], 4);
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.to_string_lossy() }),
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
        .expect("coordinator session")
        .to_string();
    (client, workspace_id, session_id)
}

pub fn plan_tasks(
    client: &mut Client,
    coord: &str,
    mock_coord: &MockProvider,
    workspace_id: &str,
    objective: &str,
    tasks: Value,
) -> String {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "objective": objective, "tasks": tasks }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    let turn_id = prompt_turn(client, coord, "lập kế hoạch");
    wait_until(Duration::from_secs(10), || {
        turn_finished(client, coord, &turn_id)
    });
    let runs = client.call(
        "orchestration.run.list",
        json!({ "workspace_id": workspace_id }),
    );
    runs["items"][0]["run_id"]
        .as_str()
        .expect("run id")
        .to_string()
}

pub fn start_worker(
    client: &mut Client,
    coord: &str,
    mock_coord: &MockProvider,
    task_id: &str,
    model_id: &str,
    isolation: &str,
    after: Vec<MockStep>,
) {
    let mut steps = vec![
        MockStep::ToolCalls(vec![tool(
            "orch_start",
            json!({
                "task_id": task_id,
                "agent": "internal",
                "model_ref": format!("{WORKER}/{model_id}"),
                "isolation": isolation,
            }),
        )]),
        MockStep::Text("started".to_string()),
    ];
    steps.extend(after);
    script_from(mock_coord, steps);
    let turn_id = prompt_turn(client, coord, "bắt đầu");
    wait_until(Duration::from_secs(10), || {
        turn_finished(client, coord, &turn_id)
    });
}

pub fn tasks(run: &Value) -> Vec<Value> {
    run["tasks"].as_array().cloned().unwrap_or_default()
}

pub fn task_titled(run: &Value, title: &str) -> Option<Value> {
    tasks(run).into_iter().find(|task| task["title"] == title)
}

pub fn workers(run: &Value) -> Vec<Value> {
    tasks(run)
        .into_iter()
        .flat_map(|task| task["workers"].as_array().cloned().unwrap_or_default())
        .collect()
}

pub fn worker_titled(run: &Value, title: &str) -> Option<Value> {
    workers(run)
        .into_iter()
        .find(|worker| worker["title"] == title)
}

pub fn wait_worker(
    client: &mut Client,
    run_id: &str,
    title: &str,
    check: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snap = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        if let Some(worker) = worker_titled(&snap, title)
            && check(&worker)
        {
            return worker;
        }
        assert!(
            Instant::now() < deadline,
            "worker {title} did not reach state: {snap}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

pub fn wait_tasks(client: &mut Client, run_id: &str, check: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snap = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        if check(&snap) {
            return snap;
        }
        assert!(Instant::now() < deadline, "tasks did not match: {snap}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

pub fn done_step(outcome: &str, summary: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "orch_done",
        json!({ "outcome": outcome, "summary": summary, "files_modified": [] }),
    )])
}

pub fn note_step(note: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool("orch_note", json!({ "note": note }))])
}

pub fn ask_step(question: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool("orch_ask", json!({ "question": question }))])
}

pub fn release_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}
pub fn event_logged_texts(client: &mut Client, worker_id: &str) -> Vec<String> {
    let page = client.call(
        "orchestration.worker.log.list",
        json!({ "worker_id": worker_id, "limit": 200 }),
    );
    page["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["text"].as_str().map(str::to_string))
        .collect()
}
