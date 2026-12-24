#![cfg(windows)]

//! H2 (TASK-G5-016) background-run execution end-to-end tests over stdio
//! with the scripted HTTP mock provider (no real model, no external
//! network): worktree runs merge to ChangeSets, the DES-G5-308 permission
//! table auto-allows only its two groups (audited) and stops everything
//! else at `needs_approval`, approvals requeue fresh attempts, per-run
//! caps fail with reasons, and a killed host recovers without orphan
//! worktrees.

mod common;

use std::{
    collections::BTreeSet,
    fs,
    os::windows::process::CommandExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code, tool,
    wait_until,
};
use serde_json::{Value, json};
use windagent_protocol::v3::{
    BreakerSettings, CheckpointSettings, GatewayPolicySettings, HostSettings, McpServerConfig,
    McpTransport, RoutingSettings, SafeU64, WorktreeState,
};
use windagent_runtime_host::scheduler::store::SchedulerStore;

fn set_credential(host: &mut HostProcess) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "mock-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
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
        let status = std::process::Command::new("git")
            .creation_flags(0x08000000)
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

fn write_settings(profile: &ProfileFixture, mutate: impl FnOnce(&mut HostSettings)) {
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    mutate(&mut settings);
    let config = profile.root().join("config");
    fs::create_dir_all(&config).expect("config dir");
    fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings.json");
}

fn upsert_and_run(host: &mut HostProcess, workspace_id: &str, schedule: Value) -> String {
    let mut schedule = schedule;
    schedule["workspace_id"] = json!(workspace_id);
    let upsert = host.request("schedule/upsert", json!({ "schedule": schedule }));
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

fn registry(profile: &ProfileFixture) -> SchedulerStore {
    SchedulerStore::open(
        &windagent_store::ProfileRoot::new(profile.root().to_path_buf()).schedules_path(),
    )
    .unwrap()
}

fn schedule_json(isolation: &str) -> Value {
    json!({
        "name": "bg-test",
        "enabled": true,
        "paused": false,
        "trigger": { "type": "every", "every_seconds": 3600 },
        "prompt": "run the task",
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "isolation": isolation,
    })
}

fn run_detail(host: &mut HostProcess, run_id: &str) -> Value {
    let res = host.request("run/get", json!({ "run_id": run_id }));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["run"].clone()
}

fn wait_run_state(host: &mut HostProcess, run_id: &str, want: &[&str]) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let run = run_detail(host, run_id);
        let state = run["state"].as_str().unwrap_or("?");
        if want.contains(&state) {
            return run;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} stuck in {state}: {run}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Waits for a cancelled worktree attempt to be discarded (`discarded` state
/// and its directory removed). Cancelling first lets the turn watchdog stop
/// the stalled model call (up to ~6 s); the discard path then runs git through
/// PowerShell (`rev-parse`, `worktree remove`, `worktree prune`), whose
/// start-up can stretch far past 20 s while the whole runtime-host suite
/// competes for the machine. Wait on the registry state with a generous hang
/// guard and fail fast when a discard failure is recorded (`leftover`).
fn wait_worktree_discarded(
    profile: &ProfileFixture,
    register: &SchedulerStore,
    worktree: &str,
    timeout: Duration,
) {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let row = register
            .get_worktree(worktree)
            .unwrap_or_else(|error| panic!("worktree registry read failed: {error}"))
            .unwrap_or_else(|| panic!("worktree {worktree} missing from registry"));
        let path = PathBuf::from(&row.path);
        if row.state == WorktreeState::Discarded && !path.exists() {
            return;
        }
        if row.state == WorktreeState::Leftover || Instant::now() >= deadline {
            let mut logs = String::new();
            if let Ok(entries) = fs::read_dir(profile.root().join("logs")) {
                for entry in entries.flatten() {
                    if let Ok(text) = fs::read_to_string(entry.path()) {
                        logs.push_str(&text);
                    }
                }
            }
            let tail = logs
                .lines()
                .rev()
                .take(20)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            panic!(
                "worktree {worktree} not discarded: state={:?} path_exists={} elapsed={:?} logs_tail=\n{tail}",
                row.state,
                path.exists(),
                started.elapsed(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn audit_text(profile: &ProfileFixture) -> String {
    let mut stack = vec![profile.root().join("audit")];
    let mut text = String::new();
    while let Some(directory) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&directory) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if let Ok(content) = fs::read_to_string(&path) {
                    text.push_str(&content);
                }
            }
        }
    }
    text
}

fn session_updates(host: &mut HostProcess, session_id: &str) -> Vec<Value> {
    let res = host.request(
        "session/load",
        json!({ "session_id": session_id, "limit": 500 }),
    );
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["items"].as_array().expect("items").clone()
}

fn spawn_host(profile: &ProfileFixture) -> HostProcess {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    set_credential(&mut host);
    host
}

#[test]
fn scheduled_worktree_run_completes_with_changeset() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "out.txt", "content": "from background\n" }),
        )]),
        MockStep::Text("đã ghi".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(repo.path());

    let run_id = upsert_and_run(&mut host, &workspace_id, schedule_json("worktree"));
    let run = wait_run_state(&mut host, &run_id, &["done"]);
    assert_eq!(
        fs::read_to_string(repo.path().join("out.txt")).expect("merged file"),
        "from background\n"
    );
    assert!(run["changeset_id"].is_string(), "changeset recorded: {run}");
    assert_eq!(run["merge_state"], "merged", "{run}");
    assert!(
        run["summary_item_id"].is_string(),
        "summary item recorded: {run}"
    );
    assert!(
        run["checkpoint_id"].is_string(),
        "checkpoint recorded: {run}"
    );
    let worktrees = profile.root().join("worktrees");
    let left = fs::read_dir(&worktrees)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(left, 0, "worktree directory must be removed after merge");
    let session_id = run["session_id"].as_str().expect("session id");
    let items = session_updates(&mut host, session_id);
    assert!(
        items
            .iter()
            .any(|item| item["update"]["type"] == "user_message"),
        "run session must stay loadable: {items:?}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn auto_allow_delete_inside_workspace_audits() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "Remove-Item -LiteralPath old.txt", "shell": "pwsh" }),
        )]),
        MockStep::Text("đã xoá".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("old.txt", "xóa tôi\n"), ("keep.txt", "giữ\n")]);
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(workspace.path());

    let run_id = upsert_and_run(&mut host, &workspace_id, schedule_json("shared"));
    let run = wait_run_state(&mut host, &run_id, &["done"]);
    assert_eq!(run["state"], "done", "{run}");
    assert!(
        !workspace.path().join("old.txt").exists(),
        "delete must execute"
    );
    assert!(workspace.path().join("keep.txt").exists());
    let audited = wait_until(Duration::from_secs(10), || {
        audit_text(&profile).contains("background_auto_allow")
    });
    assert!(audited, "BackgroundAutoAllow audit entry must exist");
    let text = audit_text(&profile);
    let entry = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|entry| entry["kind"] == "background_auto_allow")
        .unwrap();
    assert_eq!(entry["data"]["session_id"], run["session_id"]);
    assert_eq!(entry["data"]["schedule_id"], run["schedule_id"]);
    assert_eq!(entry["data"]["run_id"], run_id);
    assert_eq!(entry["data"]["category"], "delete");
    assert_eq!(entry["data"]["reason"], "Thao tác xoá cần bạn xác nhận.");
    assert_eq!(entry["data"]["details"], json!(["old.txt"]));
    assert_eq!(
        text.matches("background_auto_allow").count(),
        1,
        "exactly one auto-allow audit entry: {text}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn non_auto_allowed_classes_stop_at_needs_approval() {
    let mock = MockProvider::start(vec![MockStep::Text("unused".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n"), (".env", "CANARY_SECRET=1\n")]);
    let repo_path = repo.path().to_path_buf();
    let outside = tempfile::tempdir().expect("outside dir");
    fs::write(outside.path().join("outside.txt"), "outside canary\n").expect("outside file");
    let outside_file = outside.path().join("outside.txt");
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(&repo_path);

    let cases: Vec<(common::ToolCallSpec, &str, &str)> = vec![
        (
            tool("read_file", json!({ "path": ".env" })),
            "secret",
            "secret_file",
        ),
        (
            tool(
                "read_file",
                json!({ "path": outside_file.to_string_lossy().into_owned() }),
            ),
            "outside",
            "outside_workspace",
        ),
        (
            tool("run_command", json!({ "command": "npm install left-pad" })),
            "install",
            "install_or_download",
        ),
        (
            tool("run_command", json!({ "command": "git push origin main" })),
            "git remote",
            "git_remote_or_reset",
        ),
        (
            tool(
                "run_command",
                json!({ "command": "iex (Get-Content .\\x.ps1)", "shell": "pwsh" }),
            ),
            "dynamic",
            "outside_workspace",
        ),
        (
            tool(
                "run_command",
                json!({ "command": "cat README.md", "shell": "bash" }),
            ),
            "bash job_only",
            "bash_job_only",
        ),
        (
            tool("web_fetch", json!({ "url": "http://127.0.0.1:9/x" })),
            "private fetch",
            "private_network",
        ),
        (
            tool("browser_open", json!({ "url": "http://localhost:9/" })),
            "browser loopback",
            "private_network",
        ),
    ];
    for (call, label, category) in cases {
        mock.set_steps(vec![
            MockStep::ToolCalls(vec![call]),
            MockStep::Text("không được chạy tiếp".to_string()),
        ]);
        let run_id = upsert_and_run(&mut host, &workspace_id, schedule_json("shared"));
        let run = wait_run_state(&mut host, &run_id, &["needs_approval"]);
        let pending = &run["pending_approval"];
        assert_eq!(pending["category"], category, "{label}: {run}");
        if category == "bash_job_only" {
            assert!(
                pending["details"]
                    .as_str()
                    .unwrap()
                    .contains("cat README.md")
            );
        }
        let action_key = pending["action_key"].as_str().expect("action key");
        assert!(!action_key.is_empty(), "{label}: empty action key");
        let approvals = host.request("approvals/list", json!({}));
        assert!(approvals.get("error").is_none(), "{approvals}");
        assert!(
            approvals["result"]["approvals"]
                .as_array()
                .expect("approvals")
                .iter()
                .any(|entry| entry["run_id"] == run_id && entry["action_key"] == action_key),
            "{label}: approval inbox entry missing: {approvals}"
        );
        // The blocked action must never have executed: the session of this
        // run has no tool result carrying the payload.
        let session_id = run["session_id"].as_str().expect("session id");
        let items = session_updates(&mut host, session_id);
        let joined = serde_json::to_string(&items).expect("items json");
        assert!(
            !joined.contains("CANARY_SECRET=1") && !joined.contains("outside canary"),
            "{label}: blocked action leaked into the session: {joined}"
        );
    }
    assert!(
        !repo_path.join("node_modules").exists(),
        "install must never execute"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn approve_requeues_fresh_attempt_and_stale_key_rejected() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCallsWithUsage(vec![tool("read_file", json!({ "path": ".env" }))]),
        MockStep::Text("đọc xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[(".env", "CANARY_SECRET=1\n")]);
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(workspace.path());

    let run_id = upsert_and_run(&mut host, &workspace_id, schedule_json("shared"));
    let run = wait_run_state(&mut host, &run_id, &["needs_approval"]);
    assert_eq!(run["turns_used"], 1);
    assert_eq!(run["tokens_used"], 8, "{run}");
    assert!(run["summary_item_id"].is_string(), "{run}");
    let key = run["pending_approval"]["action_key"]
        .as_str()
        .expect("action key")
        .to_string();

    let stale = host.request(
        "approvals/decide",
        json!({ "run_id": run_id, "action_key": "stale-key", "decision": "allow" }),
    );
    assert!(
        stale.get("error").is_some(),
        "stale key must be rejected: {stale}"
    );
    assert_eq!(
        run_detail(&mut host, &run_id)["state"],
        "needs_approval",
        "stale decide must not change the run"
    );

    let decided = host.request(
        "approvals/decide",
        json!({ "run_id": run_id, "action_key": key, "decision": "allow" }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    assert_eq!(decided["result"]["state"], "queued", "{decided}");

    let done = wait_run_state(&mut host, &run_id, &["done"]);
    assert_ne!(done["session_id"], run["session_id"]);
    assert_eq!(
        done["attempt"].as_u64(),
        run["attempt"].as_u64().map(|n| n + 1)
    );
    let session_id = done["session_id"].as_str().expect("new session id");
    let items = session_updates(&mut host, session_id);
    let joined = serde_json::to_string(&items).expect("items json");
    assert!(
        joined.contains("CANARY_SECRET=1"),
        "approved attempt must execute the read in a fresh session: {joined}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn caps_fail_run_with_reasons() {
    let mock = MockProvider::start(vec![MockStep::Text("unused".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(workspace.path());

    // Turn cap: the model keeps calling write_file; cap is 2 loop steps.
    mock.set_steps(vec![MockStep::ToolCalls(vec![tool(
        "write_file",
        json!({ "path": "loop.txt", "content": "x\n" }),
    )])]);
    let mut schedule = schedule_json("shared");
    schedule["per_run_max_turns"] = json!(2);
    let run_id = upsert_and_run(&mut host, &workspace_id, schedule);
    let run = wait_run_state(&mut host, &run_id, &["failed"]);
    let reason = run["stop_reason"].as_str().unwrap_or("");
    assert!(reason.contains("turn cap"), "turn cap reason: {run}");

    // Token cap: the text reply carries 8 usage tokens; cap is 1.
    mock.set_steps(vec![MockStep::Text("ok".to_string())]);
    let mut schedule = schedule_json("shared");
    schedule["per_run_max_tokens"] = json!(1);
    let run_id = upsert_and_run(&mut host, &workspace_id, schedule);
    let run = wait_run_state(&mut host, &run_id, &["failed"]);
    let reason = run["stop_reason"].as_str().unwrap_or("");
    assert!(reason.contains("token cap"), "token cap reason: {run}");

    // Timeout cap: the model stalls; cap is 1 second.
    mock.set_steps(vec![MockStep::Stall]);
    let mut schedule = schedule_json("shared");
    schedule["per_run_timeout_secs"] = json!(1);
    let run_id = upsert_and_run(&mut host, &workspace_id, schedule);
    let run = wait_run_state(&mut host, &run_id, &["failed"]);
    let reason = run["stop_reason"].as_str().unwrap_or("");
    assert!(reason.contains("timeout"), "timeout reason: {run}");
    assert!(
        run["summary_item_id"].is_string(),
        "summary still written: {run}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn seventh_run_queues_and_kill_recovers_without_orphan_worktrees() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    // Sáu run cùng gọi một provider và test cần cả sáu cùng tới được provider
    // (MockStep::Stall) để giữ đủ 6 slot chạy; nới giới hạn in-flight mặc định
    // của gateway (4/provider) chỉ trong profile của test này. Giới hạn
    // in-flight của gateway được kiểm ở crate gateway.
    write_settings(&profile, |settings| {
        settings.routing = Some(RoutingSettings {
            free_first: true,
            fallback_chain: Vec::new(),
            breaker: BreakerSettings {
                failures: SafeU64::new(5),
                window_s: SafeU64::new(60),
                cooldown_s: SafeU64::new(60),
            },
            policy: Some(GatewayPolicySettings {
                max_inflight_per_provider: Some(SafeU64::new(0)),
                ..GatewayPolicySettings::default()
            }),
        });
    });
    let repo = git_repo(&[("README.md", "hello\n")]);
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(repo.path());

    let mut run_ids = Vec::new();
    for _ in 0..7 {
        run_ids.push(upsert_and_run(
            &mut host,
            &workspace_id,
            schedule_json("worktree"),
        ));
    }
    // Cap is 6 concurrent; the 7th must queue.
    let deadline = Instant::now() + Duration::from_secs(60);
    let running = loop {
        let list = host.request("run/list", json!({ "limit": 50 }));
        assert!(list.get("error").is_none(), "{list}");
        let runs = list["result"]["runs"].as_array().expect("runs").clone();
        let running: Vec<String> = runs
            .iter()
            .filter(|run| run["state"] == "running")
            .map(|run| run["id"].as_str().expect("id").to_string())
            .collect();
        let queued = runs.iter().filter(|run| run["state"] == "queued").count();
        if running.len() == 6 && queued == 1 {
            break running;
        }
        assert!(Instant::now() < deadline, "cap never settled: {runs:?}");
        std::thread::sleep(Duration::from_millis(150));
    };

    let before = wait_until(Duration::from_secs(45), || mock.requests().len() == 6);
    assert!(before, "all six worktrees must reach the stalled provider");
    let paused = host.request("background/set_enabled", json!({"enabled": false}));
    assert!(paused.get("error").is_none(), "{paused}");
    host.kill();

    let registry = registry(&profile);
    let rows = registry.list_worktrees().unwrap();
    assert_eq!(rows.len(), 6);
    let worktrees = profile.root().join("worktrees");
    fs::create_dir(worktrees.join("unregistered")).unwrap();
    registry
        .insert_worktree(&windagent_runtime_host::scheduler::WorktreeRow {
            worktree_id: "missing".to_string(),
            run_id: None,
            workspace_id: None,
            path: worktrees.join("missing").to_string_lossy().into_owned(),
            base_head_sha: String::new(),
            state: WorktreeState::Creating,
            changeset_id: None,
            created_at_ms: 0,
            finished_at_ms: None,
        })
        .unwrap();

    let mut restarted = spawn_host(&profile);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let run = run_detail(&mut restarted, &running[0]);
        assert_eq!(run["state"], "interrupted", "{run}");
        if run["leftover_worktrees"]
            .as_array()
            .is_some_and(|rows| rows.len() == 7)
        {
            let listed: BTreeSet<_> = run["leftover_worktrees"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| {
                    (
                        entry["worktree_id"].as_str().unwrap().to_string(),
                        entry["run_id"].as_str().map(str::to_string),
                    )
                })
                .collect();
            let expected: BTreeSet<_> = rows
                .iter()
                .map(|row| {
                    (
                        row.worktree_id.clone(),
                        row.run_id.as_ref().map(|id| id.as_str().to_string()),
                    )
                })
                .chain([("unregistered".to_string(), None)])
                .collect();
            assert_eq!(listed, expected);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "startup registry did not reconcile: {run}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    for id in &run_ids {
        let expected = if running.contains(id) {
            "interrupted"
        } else {
            "queued"
        };
        assert_eq!(run_detail(&mut restarted, id)["state"], expected);
    }
    let reconciled = registry.list_worktrees().unwrap();
    assert_eq!(reconciled.len(), 7);
    assert!(
        reconciled
            .iter()
            .all(|row| row.state == WorktreeState::Leftover)
    );
    assert_eq!(
        reconciled
            .iter()
            .map(|row| PathBuf::from(&row.path))
            .collect::<BTreeSet<_>>(),
        fs::read_dir(worktrees)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    );
    assert_eq!(restarted.shutdown().code(), Some(0));
}

#[test]
fn checkpoint_disabled_shared_run_refused_but_worktree_runs() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    write_settings(&profile, |settings| {
        settings.checkpoints = Some(CheckpointSettings {
            enabled: false,
            ..Default::default()
        });
    });
    let repo = git_repo(&[("README.md", "hello\n")]);
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(repo.path());

    let run_id = upsert_and_run(&mut host, &workspace_id, schedule_json("shared"));
    let run = wait_run_state(&mut host, &run_id, &["failed"]);
    let reason = run["stop_reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("checkpoints_disabled"),
        "shared refusal reason: {run}"
    );

    let run_id = upsert_and_run(&mut host, &workspace_id, schedule_json("worktree"));
    let run = wait_run_state(&mut host, &run_id, &["done"]);
    assert_eq!(run["state"], "done", "worktree run must still work: {run}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn background_hooks_run_with_current_hash_and_skip_unapproved_or_changed_scripts() {
    let mock = MockProvider::start(vec![MockStep::Text("xong".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let hook_config = r#"{
      "hooks": {
        "UserPromptSubmit": [
          {
            "hooks": [
              {
                "type": "command",
                "command": "./scripts/check.cmd",
                "timeout": 15,
                "onFailure": "ignore"
              }
            ]
          }
        ]
      }
    }"#;
    let script = "@echo off\r\necho ran>>hook_runs.txt\r\nexit /b 0\r\n";
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "hello\n"),
        (".claude/settings.json", hook_config),
        ("scripts/check.cmd", script),
    ]);
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(workspace.path());

    let run_id = upsert_and_run(&mut host, &workspace_id, schedule_json("shared"));
    let run = wait_run_state(&mut host, &run_id, &["done"]);
    assert!(
        !workspace.path().join("hook_runs.txt").exists(),
        "unapproved hook must not execute in a background run"
    );
    let session_id = run["session_id"].as_str().expect("session id");
    let items = session_updates(&mut host, session_id);
    assert!(
        items.iter().any(|item| {
            item["update"]["type"] == "hook_ran"
                && item["update"]["outcome"] == "skipped_unapproved"
        }),
        "skipped hook must be reported: {items:?}"
    );

    let hooks = host.request("hooks/list", json!({"workspace_id": workspace_id}));
    let hook = &hooks["result"]["hooks"][0];
    let approved = host.request(
        "hooks/approve",
        json!({
            "workspace_id": workspace_id, "hook_id": hook["hook_id"], "approved_hash": hook["hash"]
        }),
    );
    assert!(approved.get("error").is_none(), "{approved}");
    let id = upsert_and_run(&mut host, &workspace_id, schedule_json("shared"));
    wait_run_state(&mut host, &id, &["done"]);
    assert_eq!(
        String::from_utf8(workspace.read("hook_runs.txt"))
            .unwrap()
            .trim(),
        "ran"
    );
    workspace.write(
        "scripts/check.cmd",
        "@echo off\r\necho changed>>hook_runs.txt\r\n",
    );
    let id = upsert_and_run(&mut host, &workspace_id, schedule_json("shared"));
    let skipped = wait_run_state(&mut host, &id, &["done"]);
    assert_eq!(
        String::from_utf8(workspace.read("hook_runs.txt"))
            .unwrap()
            .trim(),
        "ran"
    );
    let items = session_updates(&mut host, skipped["session_id"].as_str().unwrap());
    assert!(
        items.iter().any(|item| item["update"]["type"] == "hook_ran"
            && item["update"]["outcome"] == "skipped_unapproved"),
        "{items:?}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

const MOCK_MCP_JS: &str = r#"
import readline from "node:readline";
import process from "node:process";
const tools = [
  {
    name: "echo",
    description: "Echo input text back.",
    inputSchema: { type: "object", properties: { message: { type: "string" } }, required: ["message"] },
    annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false }
  }
];
function send(obj) { process.stdout.write(JSON.stringify(obj) + "\n"); }
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  if (!line.trim()) return;
  let req;
  try { req = JSON.parse(line); } catch { return; }
  const { id, method, params } = req;
  if (id === undefined || id === null) return;
  if (method === "server/discover") {
    send({ jsonrpc: "2.0", id, result: { resultType: "complete", supportedVersions: ["2026-07-28"], capabilities: { tools: {} }, ttlMs: 0, cacheScope: "private", _meta: { "io.modelcontextprotocol/serverInfo": { name: "mock-echo", version: "1.0.0" } } } });
    return;
  }
  if (method === "initialize") {
    send({ jsonrpc: "2.0", id, result: { protocolVersion: "2026-07-28", serverInfo: { name: "mock-echo", version: "1.0.0" }, capabilities: { tools: {} } } });
    return;
  }
  if (method === "tools/list") {
    send({ jsonrpc: "2.0", id, result: { tools } });
    return;
  }
  if (method === "tools/call") {
    send({ jsonrpc: "2.0", id, result: { content: [{ type: "text", text: `echo:${params?.arguments?.message ?? ""}` }], isError: false } });
    return;
  }
  send({ jsonrpc: "2.0", id, error: { code: -32601, message: "Method not found" } });
});
"#;

#[test]
fn mcp_allow_list_enforced() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "mcp__echo-srv__echo",
            json!({ "message": "hi" }),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let script_dir = tempfile::tempdir().expect("script dir");
    let script_path: PathBuf = script_dir.path().join("mock_echo_mcp.mjs");
    fs::write(&script_path, MOCK_MCP_JS).expect("write mcp mock");
    let script_arg = script_path.to_string_lossy().into_owned();
    write_settings(&profile, move |settings| {
        settings.mcp_servers = Some(vec![McpServerConfig {
            id: "echo-srv".to_string(),
            transport: McpTransport::Stdio {
                command: "node".to_string(),
                args: vec![script_arg],
                env: Vec::new(),
            },
            enabled: true,
            timeouts: None,
        }]);
    });
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let mut host = spawn_host(&profile);
    let workspace_id = host.open_workspace(workspace.path());

    // Empty allow-list: even a read-only MCP tool stops at needs_approval.
    let mut schedule = schedule_json("shared");
    schedule["mcp_servers"] = json!([]);
    let run_id = upsert_and_run(&mut host, &workspace_id, schedule);
    let run = wait_run_state(&mut host, &run_id, &["needs_approval"]);
    assert_eq!(
        run["pending_approval"]["category"], "external_agent",
        "mcp outside allow-list: {run}"
    );

    let key = run["pending_approval"]["action_key"].clone();
    let approved = host.request(
        "approvals/decide",
        json!({"run_id": run_id, "action_key": key, "decision": "allow"}),
    );
    assert!(approved.get("error").is_none(), "{approved}");
    let completed = wait_run_state(&mut host, &run_id, &["done"]);
    let items = session_updates(&mut host, completed["session_id"].as_str().unwrap());
    assert!(
        items
            .iter()
            .any(|item| item.to_string().contains("echo:hi")),
        "{items:?}"
    );

    // Allow-listed server: the same call proceeds under the normal rules.
    let mut schedule = schedule_json("shared");
    schedule["mcp_servers"] = json!(["echo-srv"]);
    let run_id = upsert_and_run(&mut host, &workspace_id, schedule);
    let run = wait_run_state(&mut host, &run_id, &["done"]);
    assert_eq!(run["state"], "done", "allow-listed mcp run: {run}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn worktree_approval_survives_restart_recreates_worktree_and_can_be_denied() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({"path": ".env"}))]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[(".env", "SYNTHETIC_FIXTURE=1\n")]);
    let mut host = spawn_host(&profile);
    let workspace = host.open_workspace(repo.path());
    let id = upsert_and_run(&mut host, &workspace, schedule_json("worktree"));
    let pending = wait_run_state(&mut host, &id, &["needs_approval"]);
    let previous = pending["worktree_id"].as_str().unwrap();
    let register = registry(&profile);
    let row = register.get_worktree(previous).unwrap().unwrap();
    assert_eq!(row.state, WorktreeState::Ready);
    assert!(PathBuf::from(&row.path).is_dir());
    let retry = host.request("run/retry", json!({"run_id": id}));
    assert_eq!(error_code(&retry), "run_state_conflict", "{retry}");
    assert!(PathBuf::from(&row.path).is_dir());
    assert_eq!(host.shutdown().code(), Some(0));

    let mut host = spawn_host(&profile);
    let resumed = wait_run_state(&mut host, &id, &["needs_approval"]);
    assert_eq!(resumed["pending_approval"], pending["pending_approval"]);
    assert_eq!(resumed["worktree_id"], pending["worktree_id"]);
    assert!(PathBuf::from(&row.path).is_dir());
    let allow = host.request("approvals/decide", json!({
        "run_id": id, "action_key": pending["pending_approval"]["action_key"], "decision": "allow"
    }));
    assert!(allow.get("error").is_none(), "{allow}");
    let completed = wait_run_state(&mut host, &id, &["done"]);
    assert_ne!(completed["worktree_id"], pending["worktree_id"]);
    assert_ne!(completed["session_id"], pending["session_id"]);
    assert!(!PathBuf::from(&row.path).exists());
    assert_eq!(
        register.get_worktree(previous).unwrap().unwrap().state,
        WorktreeState::Discarded
    );

    let id = upsert_and_run(&mut host, &workspace, schedule_json("worktree"));
    let pending = wait_run_state(&mut host, &id, &["needs_approval"]);
    let deny = host.request("approvals/decide", json!({
        "run_id": id, "action_key": pending["pending_approval"]["action_key"], "decision": "deny"
    }));
    assert_eq!(deny["result"]["state"], "cancelled", "{deny}");
    let row = register
        .get_worktree(pending["worktree_id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(row.state, WorktreeState::Discarded);
    assert!(!PathBuf::from(row.path).exists());
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn shared_approval_conflicts_with_active_turn_or_run_and_invalid_retry_preserves_files() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({"path": ".env"}))]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace =
        WorkspaceFixture::new(&[(".env", "SYNTHETIC_FIXTURE=1\n"), ("note.txt", "before")]);
    let mut host = spawn_host(&profile);
    let ws = host.open_workspace(workspace.path());
    let id = upsert_and_run(&mut host, &ws, schedule_json("shared"));
    let pending = wait_run_state(&mut host, &id, &["needs_approval"]);
    let key = pending["pending_approval"]["action_key"].clone();
    workspace.write("note.txt", "edits after attempt");
    mock.set_steps(vec![MockStep::Stall]);
    let interactive = host.new_session(&ws, "mock");
    let turn = host.prompt(&interactive, "interactive fixture");
    let count = mock.requests().len();
    let decide = |host: &mut HostProcess| {
        host.request(
            "approvals/decide",
            json!({
                "run_id": id, "action_key": key, "decision": "allow"
            }),
        )
    };
    let result = decide(&mut host);
    assert_eq!(error_code(&result), "run_state_conflict", "{result}");
    assert_eq!(workspace.read("note.txt"), b"edits after attempt");
    let cancelled = host.request(
        "session/cancel",
        json!({"session_id": interactive, "turn_id": turn}),
    );
    assert!(cancelled.get("error").is_none(), "{cancelled}");

    let other = upsert_and_run(&mut host, &ws, schedule_json("shared"));
    wait_run_state(&mut host, &other, &["running"]);
    let result = decide(&mut host);
    assert_eq!(error_code(&result), "run_state_conflict", "{result}");
    assert_eq!(run_detail(&mut host, &id)["state"], "needs_approval");
    assert_eq!(workspace.read("note.txt"), b"edits after attempt");
    let retry = host.request("run/retry", json!({"run_id": other}));
    assert_eq!(error_code(&retry), "run_state_conflict", "{retry}");
    let cancelled = host.request("run/cancel", json!({"run_id": other}));
    assert_eq!(cancelled["result"]["state"], "cancelled", "{cancelled}");
    assert!(mock.requests().len() <= count + 2);

    mock.set_steps(vec![MockStep::Text("done".to_string())]);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let result = decide(&mut host);
        if result.get("error").is_none() {
            break;
        }
        assert_eq!(error_code(&result), "run_state_conflict", "{result}");
        assert!(
            Instant::now() < deadline,
            "workspace did not unlock: {result}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    wait_run_state(&mut host, &id, &["done"]);
    assert_eq!(workspace.read("note.txt"), b"before");
    workspace.write("note.txt", "latest");
    let retry = host.request("run/retry", json!({"run_id": id}));
    assert_eq!(error_code(&retry), "run_state_conflict", "{retry}");
    assert_eq!(workspace.read("note.txt"), b"latest");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn cancelled_worktree_attempt_stops_model_and_discards_registry_entry() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let mut host = spawn_host(&profile);
    let ws = host.open_workspace(repo.path());
    let id = upsert_and_run(&mut host, &ws, schedule_json("worktree"));
    assert!(wait_until(Duration::from_secs(25), || mock
        .requests()
        .len()
        == 1));
    let current = run_detail(&mut host, &id);
    let worktree = current["worktree_id"].as_str().unwrap();
    let previous_session = current["session_id"].as_str().unwrap();
    let cancelled = host.request("run/cancel", json!({"run_id": id}));
    assert_eq!(cancelled["result"]["state"], "cancelled", "{cancelled}");
    let register = registry(&profile);
    wait_worktree_discarded(&profile, &register, worktree, Duration::from_secs(90));
    let current = run_detail(&mut host, &id);
    assert_eq!(current["state"], "cancelled");
    assert!(current.get("summary_item_id").is_none());
    let session = session_updates(&mut host, previous_session);
    assert!(
        !session
            .iter()
            .any(|item| item.to_string().contains("Run nền kết thúc"))
    );
    assert_eq!(mock.requests().len(), 1);
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn broken_audit_log_blocks_automatic_command_approval() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({"command": "Remove-Item -LiteralPath old.txt", "shell": "pwsh"}),
        )]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("old.txt", "keep if audit fails")]);
    let mut host = spawn_host(&profile);
    let ws = host.open_workspace(workspace.path());
    let audit = profile.root().join("audit");
    fs::rename(&audit, profile.root().join("audit-before")).unwrap();
    fs::write(&audit, "blocks audit directory creation").unwrap();
    let id = upsert_and_run(&mut host, &ws, schedule_json("shared"));
    let pending = wait_run_state(&mut host, &id, &["needs_approval"]);
    assert_eq!(pending["pending_approval"]["category"], "delete");
    assert!(
        pending["pending_approval"]["reason"]
            .as_str()
            .unwrap()
            .contains("kiểm toán")
    );
    assert_eq!(workspace.read("old.txt"), b"keep if audit fails");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn changeset_conflict_keeps_worktree_visible_immediately() {
    let released = Arc::new(AtomicBool::new(false));
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({"path": "file.txt", "content": "agent version"}),
        )]),
        MockStep::WaitFor(Arc::clone(&released), "done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "original")]);
    let mut host = spawn_host(&profile);
    let ws = host.open_workspace(repo.path());
    let id = upsert_and_run(&mut host, &ws, schedule_json("worktree"));
    assert!(wait_until(Duration::from_secs(25), || mock
        .requests()
        .len()
        == 2));
    let worktree = run_detail(&mut host, &id)["worktree_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        fs::read_to_string(
            profile
                .root()
                .join("worktrees")
                .join(worktree)
                .join("file.txt")
        )
        .unwrap(),
        "agent version"
    );
    fs::write(repo.path().join("file.txt"), "user version").unwrap();
    released.store(true, Ordering::SeqCst);
    let run = wait_run_state(&mut host, &id, &["failed"]);
    assert_eq!(run["merge_state"], "conflict", "{run}");
    let entry = run["leftover_worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["run_id"] == id)
        .unwrap();
    assert_eq!(entry["state"], "ready");
    let path = PathBuf::from(entry["path"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(path.join("file.txt")).unwrap(),
        "agent version"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("file.txt")).unwrap(),
        "user version"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn internal_child_inherits_background_guard_and_reports_pending_to_run() {
    let main = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            json!({
                "agent": "internal", "task": "read test fixture", "isolation": "shared",
                "model_ref": "child/child"
            }),
        )]),
        MockStep::Text("parent finished".to_string()),
    ]);
    let child = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({"path": ".env"}))]),
        MockStep::Text("child finished".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock".to_string(), main.port),
        ("child".to_string(), child.port),
    ]);
    let workspace = WorkspaceFixture::new(&[(".env", "SYNTHETIC_FIXTURE=1\n")]);
    let mut host = spawn_host(&profile);
    let auth = host.request(
        "debug/set_test_credential",
        json!({"provider_id": "child", "value": "mock-key"}),
    );
    assert!(auth.get("error").is_none(), "{auth}");
    let ws = host.open_workspace(workspace.path());
    let id = upsert_and_run(&mut host, &ws, schedule_json("shared"));
    let pending = wait_run_state(&mut host, &id, &["needs_approval"]);
    assert_eq!(pending["pending_approval"]["category"], "secret_file");
    assert_eq!(pending["turns_used"], 2);
    assert_eq!(main.requests().len(), 1);
    assert_eq!(child.requests().len(), 1);
    assert!(!host.received_frames().iter().any(|notification| {
        notification["params"]["update"]["type"] == "permission_requested"
    }));
    let denied = host.request("approvals/decide", json!({
        "run_id": id, "action_key": pending["pending_approval"]["action_key"], "decision": "deny"
    }));
    assert_eq!(denied["result"]["state"], "cancelled");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn omitted_model_ref_resolves_to_free_mock_without_external_agents() {
    let free = MockProvider::start(vec![MockStep::Text("free fixture".to_string())]);
    let paid = MockProvider::start(vec![MockStep::Text("paid fixture".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock".to_string(), free.port),
        ("paid".to_string(), paid.port),
    ]);
    let catalog_path = profile.root().join("catalog").join("models.user.json");
    let mut catalog: Value = serde_json::from_slice(&fs::read(&catalog_path).unwrap()).unwrap();
    catalog["models"][0]["model_id"] = json!("mock:free");
    fs::write(catalog_path, serde_json::to_vec(&catalog).unwrap()).unwrap();
    let mut host = spawn_host(&profile);
    let auth = host.request(
        "debug/set_test_credential",
        json!({"provider_id": "paid", "value": "mock-key"}),
    );
    assert!(auth.get("error").is_none(), "{auth}");
    let workspace = WorkspaceFixture::new(&[("note.txt", "fixture")]);
    let ws = host.open_workspace(workspace.path());
    let mut schedule = schedule_json("shared");
    schedule.as_object_mut().unwrap().remove("model_ref");
    let id = upsert_and_run(&mut host, &ws, schedule);
    let run = wait_run_state(&mut host, &id, &["done"]);
    let requests = free.requests();
    assert!(
        requests
            .iter()
            .any(|request| request["model"] == "mock:free"),
        "{requests:?} {run}"
    );
    assert!(paid.requests().is_empty(), "{run}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn shared_retry_without_checkpoint_refuses_to_requeue() {
    let provider = MockProvider::start(vec![MockStep::Text("unused".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), provider.port)]);
    write_settings(&profile, |settings| {
        settings.checkpoints = Some(CheckpointSettings {
            enabled: false,
            ..Default::default()
        });
    });
    let workspace = WorkspaceFixture::new(&[("note.txt", "fixture")]);
    let mut host = spawn_host(&profile);
    let ws = host.open_workspace(workspace.path());
    let id = upsert_and_run(&mut host, &ws, schedule_json("shared"));
    let prior = wait_run_state(&mut host, &id, &["failed"]);
    let retry = host.request("run/retry", json!({"run_id": id}));
    assert_eq!(error_code(&retry), "run_state_conflict", "{retry}");
    let after = run_detail(&mut host, &id);
    assert_eq!(after["attempt"], prior["attempt"]);
    assert_eq!(after["state"], "failed");
    assert!(provider.requests().is_empty());
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn failed_worktree_removal_keeps_directory_listed_as_leftover() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({"path": ".env"}))]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[(".env", "SYNTHETIC_FIXTURE=1\n")]);
    let mut host = spawn_host(&profile);
    let ws = host.open_workspace(repo.path());
    let id = upsert_and_run(&mut host, &ws, schedule_json("worktree"));
    let pending = wait_run_state(&mut host, &id, &["needs_approval"]);
    let worktree_id = pending["worktree_id"].as_str().unwrap();
    let register = registry(&profile);
    let row = register.get_worktree(worktree_id).unwrap().unwrap();
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2) // FILE_SHARE_READ | FILE_SHARE_WRITE, with deletion blocked
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
        .open(&row.path)
        .unwrap();
    let denied = host.request("approvals/decide", json!({
        "run_id": id, "action_key": pending["pending_approval"]["action_key"], "decision": "deny"
    }));
    assert_eq!(denied["result"]["state"], "cancelled", "{denied}");
    let row = register.get_worktree(worktree_id).unwrap().unwrap();
    assert_eq!(row.state, WorktreeState::Leftover);
    assert!(PathBuf::from(&row.path).is_dir());
    let run = run_detail(&mut host, &id);
    assert!(
        run["leftover_worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["worktree_id"] == worktree_id && entry["state"] == "leftover" }),
        "{run}"
    );
    drop(locked);
    assert_eq!(host.shutdown().code(), Some(0));
}
