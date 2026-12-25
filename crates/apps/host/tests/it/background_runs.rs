#![cfg(windows)]

//! H2 (TASK-G5-016) background-run execution end-to-end tests over stdio
//! with the scripted HTTP mock provider (no real model, no external
//! network): worktree runs merge to ChangeSets, the DES-G5-308 permission
//! table auto-allows only its two groups (audited) and stops everything
//! else at `needs_approval`, approvals requeue fresh attempts, per-run
//! caps fail with reasons, and a killed host recovers without orphan
//! worktrees.

use crate::common;

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool, wait_until};
use serde_json::{Value, json};
use windagent_extension_api::{McpServerConfig, McpTransport};
use windagent_gateway_api::{BreakerSettings, GatewayPolicySettings, RoutingSettings};
use windagent_runtime_host::work::WorkStore;
use windagent_scm_api::WorktreeState;
use windagent_session_api::CheckpointSettings;
use windagent_setting_api::HostSettings;
use windagent_testkit::git_repo;
use windagent_types::SafeU64;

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

fn upsert_and_run(client: &mut Client, workspace_id: &str, schedule: Value) -> String {
    let mut schedule = schedule;
    schedule["workspace_id"] = json!(workspace_id);
    let upsert = client.call("schedule.upsert", json!({ "schedule": schedule }));
    let schedule_id = upsert["schedule_id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    let run_now = client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
    run_now["run_id"].as_str().expect("run id").to_string()
}

fn registry(profile: &ProfileFixture) -> WorkStore {
    WorkStore::open(&windagent_disk::ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .unwrap()
}

fn schedule_json(isolation: &str) -> Value {
    json!({
        "name": "bg-test",
        "enabled": true,
        "trigger": { "type": "every", "every_ms": 3_600_000 },
        "prompt": "run the task",
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "isolation": isolation,
        "delegate_agents": [],
        "mcp_servers": [],
    })
}

fn run_detail(client: &mut Client, run_id: &str) -> Value {
    client.call("run.get", json!({ "run_id": run_id }))
}

fn wait_run_state(client: &mut Client, run_id: &str, want: &[&str]) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let detail = run_detail(client, run_id);
        let state = detail["run"]["state"].as_str().unwrap_or("?");
        if want.contains(&state) {
            return detail;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} stuck in {state}: {detail}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn pending_approval_for(client: &mut Client, run_id: &str) -> Value {
    let listed = client.call("approval.list", json!({ "state": "pending" }));
    listed["items"]
        .as_array()
        .expect("approvals")
        .iter()
        .find(|entry| entry["source"]["run_id"] == run_id)
        .cloned()
        .unwrap_or_else(|| panic!("missing pending approval for {run_id}: {listed}"))
}

fn worktree_for_run(client: &mut Client, run_id: &str) -> Value {
    let listed = client.call("worktree.list", json!({}));
    listed["items"]
        .as_array()
        .expect("worktrees")
        .iter()
        .find(|entry| entry["run_id"] == run_id)
        .cloned()
        .unwrap_or_else(|| panic!("missing worktree for {run_id}: {listed}"))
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
    register: &WorkStore,
    worktree: &str,
    timeout: Duration,
) {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let row = register
            .runs()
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
    let mut stack = vec![profile.root().join("data-v4").join("audit")];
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

fn session_items(client: &mut Client, session_id: &str) -> Vec<Value> {
    let res = client.call(
        "session.get",
        json!({ "session_id": session_id, "limit": 200 }),
    );
    res["items"].as_array().expect("items").clone()
}

fn find_session_log(dir: &Path, session_id: &str) -> Option<PathBuf> {
    let file_name = format!("{session_id}.jsonl");
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|name| name.to_str()) == Some(file_name.as_str()) {
                return Some(path);
            }
        }
    }
    None
}

fn session_log_records(profile: &ProfileFixture, session_id: &str) -> Vec<Value> {
    let log_path = find_session_log(&profile.root().join("data-v4").join("sessions"), session_id)
        .unwrap_or_else(|| panic!("session log missing for {session_id}"));
    let raw = fs::read_to_string(&log_path).expect("read session log");
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn spawn_host(profile: &ProfileFixture) -> Client {
    let (mut client, _) = Client::open(profile);
    client.store_key("mock", "mock-key");
    client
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
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(repo.path());

    let run_id = upsert_and_run(&mut client, &workspace_id, schedule_json("worktree"));
    let detail = wait_run_state(&mut client, &run_id, &["done"]);
    let run = &detail["run"];
    assert_eq!(
        fs::read_to_string(repo.path().join("out.txt")).expect("merged file"),
        "from background\n"
    );
    assert!(
        detail["change_id"].is_string(),
        "changeset recorded: {detail}"
    );
    assert_eq!(run["merge_state"], "merged", "{detail}");
    assert!(
        detail["summary_item_id"].is_string(),
        "summary item recorded: {detail}"
    );
    assert!(
        detail["checkpoint_id"].is_string(),
        "checkpoint recorded: {detail}"
    );
    let worktrees = profile.root().join("worktrees");
    let left = fs::read_dir(&worktrees)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(left, 0, "worktree directory must be removed after merge");
    let session_id = run["session_id"].as_str().expect("session id");
    let items = session_items(&mut client, session_id);
    assert!(
        items
            .iter()
            .any(|item| item["body"]["type"] == "user_message"),
        "run session must stay loadable: {items:?}"
    );
    client.close();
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
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    let run_id = upsert_and_run(&mut client, &workspace_id, schedule_json("shared"));
    let detail = wait_run_state(&mut client, &run_id, &["done"]);
    let run = &detail["run"];
    assert_eq!(run["state"], "done", "{detail}");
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
    client.close();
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
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(&repo_path);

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
                json!({ "command": "sed -n 1p README.md", "shell": "bash" }),
            ),
            "bash job_only",
            "command",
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
        let run_id = upsert_and_run(&mut client, &workspace_id, schedule_json("shared"));
        let detail = wait_run_state(&mut client, &run_id, &["needs_approval"]);
        let run = &detail["run"];
        let approval_id = run["approval_id"].as_str().expect("approval id");
        assert!(!approval_id.is_empty(), "{label}: empty approval id");
        let entry = pending_approval_for(&mut client, &run_id);
        assert_eq!(entry["approval_id"], approval_id, "{label}: {entry}");
        assert_eq!(entry["category"], category, "{label}: {entry}");
        if category == "command" {
            assert!(
                entry["command"]
                    .as_str()
                    .unwrap_or("")
                    .contains("sed -n 1p README.md"),
                "{label}: {entry}"
            );
        }
        // The blocked action must never have executed: the session of this
        // run has no tool result carrying the payload.
        let session_id = run["session_id"].as_str().expect("session id");
        let items = session_items(&mut client, session_id);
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
    client.close();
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
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    let run_id = upsert_and_run(&mut client, &workspace_id, schedule_json("shared"));
    let detail = wait_run_state(&mut client, &run_id, &["needs_approval"]);
    let run = &detail["run"];
    assert_eq!(run["turns_used"], 1);
    assert_eq!(run["tokens_used"], 8, "{detail}");
    assert!(detail["summary_item_id"].is_string(), "{detail}");
    let approval = pending_approval_for(&mut client, &run_id);
    let approval_id = approval["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    assert_eq!(run["approval_id"], approval_id);

    let stale = client.error(
        "approval.decide",
        json!({ "approval_id": "stale-key", "decision": "allow" }),
    );
    assert_eq!(stale["code"], "not_found", "{stale}");
    assert_eq!(
        run_detail(&mut client, &run_id)["run"]["state"],
        "needs_approval",
        "stale decide must not change the run"
    );

    client.call(
        "approval.decide",
        json!({ "approval_id": approval_id, "decision": "allow" }),
    );

    let done_detail = wait_run_state(&mut client, &run_id, &["done"]);
    let done = &done_detail["run"];
    assert_ne!(done["session_id"], run["session_id"]);
    assert_eq!(
        done["attempt"].as_u64(),
        run["attempt"].as_u64().map(|n| n + 1)
    );
    let session_id = done["session_id"].as_str().expect("new session id");
    let items = session_items(&mut client, session_id);
    let joined = serde_json::to_string(&items).expect("items json");
    assert!(
        joined.contains("CANARY_SECRET=1"),
        "approved attempt must execute the read in a fresh session: {joined}"
    );
    client.close();
}

#[test]
fn caps_fail_run_with_reasons() {
    let mock = MockProvider::start(vec![MockStep::Text("unused".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    // Turn cap: the model keeps calling write_file; cap is 2 loop steps.
    mock.set_steps(vec![MockStep::ToolCalls(vec![tool(
        "write_file",
        json!({ "path": "loop.txt", "content": "x\n" }),
    )])]);
    let mut schedule = schedule_json("shared");
    schedule["per_run_max_turns"] = json!(2);
    let run_id = upsert_and_run(&mut client, &workspace_id, schedule);
    let detail = wait_run_state(&mut client, &run_id, &["failed"]);
    let reason = detail["run"]["stop_reason"].as_str().unwrap_or("");
    assert!(reason.contains("turn cap"), "turn cap reason: {detail}");

    // Token cap: the text reply carries 8 usage tokens; cap is 1.
    mock.set_steps(vec![MockStep::Text("ok".to_string())]);
    let mut schedule = schedule_json("shared");
    schedule["per_run_max_tokens"] = json!(1);
    let run_id = upsert_and_run(&mut client, &workspace_id, schedule);
    let detail = wait_run_state(&mut client, &run_id, &["failed"]);
    let reason = detail["run"]["stop_reason"].as_str().unwrap_or("");
    assert!(reason.contains("token cap"), "token cap reason: {detail}");

    // Timeout cap: the model stalls; cap is 1 second.
    mock.set_steps(vec![MockStep::Stall]);
    let mut schedule = schedule_json("shared");
    schedule["per_run_timeout_ms"] = json!(1000);
    let run_id = upsert_and_run(&mut client, &workspace_id, schedule);
    let detail = wait_run_state(&mut client, &run_id, &["failed"]);
    let reason = detail["run"]["stop_reason"].as_str().unwrap_or("");
    assert!(reason.contains("timeout"), "timeout reason: {detail}");
    assert!(
        detail["summary_item_id"].is_string(),
        "summary still written: {detail}"
    );
    client.close();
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
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(repo.path());

    let mut run_ids = Vec::new();
    for _ in 0..7 {
        run_ids.push(upsert_and_run(
            &mut client,
            &workspace_id,
            schedule_json("worktree"),
        ));
    }
    // Cap is 6 concurrent; the 7th must queue.
    let deadline = Instant::now() + Duration::from_secs(60);
    let running = loop {
        let list = client.call("run.list", json!({ "limit": 50 }));
        let runs = list["items"].as_array().expect("runs").clone();
        let running: Vec<String> = runs
            .iter()
            .filter(|run| run["state"] == "running")
            .map(|run| run["run_id"].as_str().expect("id").to_string())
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
    client.call("schedule.background.set", json!({ "enabled": false }));
    client.host.kill();

    let registry = registry(&profile);
    let rows = registry.runs().list_worktrees().unwrap();
    assert_eq!(rows.len(), 6);
    let worktrees = profile.root().join("worktrees");
    fs::create_dir(worktrees.join("unregistered")).unwrap();
    registry
        .runs()
        .insert_worktree(&windagent_run::WorktreeRow {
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
        let detail = run_detail(&mut restarted, &running[0]);
        assert_eq!(detail["run"]["state"], "interrupted", "{detail}");
        let listed = restarted.call("worktree.list", json!({}));
        let leftovers: Vec<&Value> = listed["items"]
            .as_array()
            .expect("worktrees")
            .iter()
            .filter(|entry| entry["state"] == "leftover")
            .collect();
        if leftovers.len() == 7 {
            let listed_set: BTreeSet<_> = leftovers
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
            assert_eq!(listed_set, expected);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "startup registry did not reconcile: {listed}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    for id in &run_ids {
        let expected = if running.contains(id) {
            "interrupted"
        } else {
            "queued"
        };
        assert_eq!(run_detail(&mut restarted, id)["run"]["state"], expected);
    }
    let reconciled = registry.runs().list_worktrees().unwrap();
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
    restarted.close();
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
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(repo.path());

    let run_id = upsert_and_run(&mut client, &workspace_id, schedule_json("shared"));
    let detail = wait_run_state(&mut client, &run_id, &["failed"]);
    let reason = detail["run"]["stop_reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("checkpoints_disabled"),
        "shared refusal reason: {detail}"
    );

    let run_id = upsert_and_run(&mut client, &workspace_id, schedule_json("worktree"));
    let detail = wait_run_state(&mut client, &run_id, &["done"]);
    assert_eq!(
        detail["run"]["state"], "done",
        "worktree run must still work: {detail}"
    );
    client.close();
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
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    let run_id = upsert_and_run(&mut client, &workspace_id, schedule_json("shared"));
    let detail = wait_run_state(&mut client, &run_id, &["done"]);
    assert!(
        !workspace.path().join("hook_runs.txt").exists(),
        "unapproved hook must not execute in a background run"
    );
    let session_1 = detail["run"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let items = session_items(&mut client, &session_1);
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "activity"
                && item["body"]["kind"] == "hook"
                && item["body"]["ok"] == false
        }),
        "skipped hook must be reported: {items:?}"
    );

    let hooks = client.call("hook.list", json!({ "workspace_id": workspace_id }));
    let hook = &hooks["items"][0];
    client.call(
        "hook.approve",
        json!({
            "workspace_id": workspace_id, "hook_id": hook["hook_id"], "approved_hash": hook["hash"]
        }),
    );
    let id = upsert_and_run(&mut client, &workspace_id, schedule_json("shared"));
    wait_run_state(&mut client, &id, &["done"]);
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
    let id = upsert_and_run(&mut client, &workspace_id, schedule_json("shared"));
    let skipped = wait_run_state(&mut client, &id, &["done"]);
    assert_eq!(
        String::from_utf8(workspace.read("hook_runs.txt"))
            .unwrap()
            .trim(),
        "ran"
    );
    let session_2 = skipped["run"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let items = session_items(&mut client, &session_2);
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "activity"
                && item["body"]["kind"] == "hook"
                && item["body"]["ok"] == false
        }),
        "{items:?}"
    );
    client.close();

    for session_id in [session_1, session_2] {
        let records = session_log_records(&profile, &session_id);
        assert!(
            records.iter().any(|record| {
                record["type"] == "hook_ran" && record["payload"]["outcome"] == "skipped_unapproved"
            }),
            "expected skipped_unapproved in session log {session_id}: {records:?}"
        );
    }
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
    let mut client = spawn_host(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    // Empty allow-list: even a read-only MCP tool stops at needs_approval.
    let mut schedule = schedule_json("shared");
    schedule["mcp_servers"] = json!([]);
    let run_id = upsert_and_run(&mut client, &workspace_id, schedule);
    wait_run_state(&mut client, &run_id, &["needs_approval"]);
    let approval = pending_approval_for(&mut client, &run_id);
    assert_eq!(
        approval["category"], "external_agent",
        "mcp outside allow-list: {approval}"
    );

    client.call(
        "approval.decide",
        json!({ "approval_id": approval["approval_id"], "decision": "allow" }),
    );
    let completed = wait_run_state(&mut client, &run_id, &["done"]);
    let items = session_items(
        &mut client,
        completed["run"]["session_id"].as_str().unwrap(),
    );
    assert!(
        items
            .iter()
            .any(|item| item.to_string().contains("echo:hi")),
        "{items:?}"
    );

    // Allow-listed server: the same call proceeds under the normal rules.
    let mut schedule = schedule_json("shared");
    schedule["mcp_servers"] = json!(["echo-srv"]);
    let run_id = upsert_and_run(&mut client, &workspace_id, schedule);
    let detail = wait_run_state(&mut client, &run_id, &["done"]);
    assert_eq!(
        detail["run"]["state"], "done",
        "allow-listed mcp run: {detail}"
    );
    client.close();
}

#[test]
fn worktree_approval_survives_restart_recreates_worktree_and_can_be_denied() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[(".env", "SYNTHETIC_FIXTURE=1\n")]);
    let mut client = spawn_host(&profile);
    let workspace = client.open_workspace(repo.path());
    let id = upsert_and_run(&mut client, &workspace, schedule_json("worktree"));
    let pending = wait_run_state(&mut client, &id, &["needs_approval"]);
    let pending_approval = pending_approval_for(&mut client, &id);
    let previous = worktree_for_run(&mut client, &id)["worktree_id"]
        .as_str()
        .unwrap()
        .to_string();
    let register = registry(&profile);
    let row = register.runs().get_worktree(&previous).unwrap().unwrap();
    assert_eq!(row.state, WorktreeState::Ready);
    assert!(PathBuf::from(&row.path).is_dir());
    let retry = client.error("run.retry", json!({ "run_id": id }));
    assert_eq!(retry["code"], "invalid_state", "{retry}");
    assert!(PathBuf::from(&row.path).is_dir());
    client.close();

    let mut client = spawn_host(&profile);
    let resumed = wait_run_state(&mut client, &id, &["needs_approval"]);
    let resumed_approval = pending_approval_for(&mut client, &id);
    assert_eq!(resumed["run"]["approval_id"], pending["run"]["approval_id"]);
    assert_eq!(
        resumed_approval["approval_id"],
        pending_approval["approval_id"]
    );
    assert_eq!(resumed_approval["category"], pending_approval["category"]);
    assert_eq!(
        worktree_for_run(&mut client, &id)["worktree_id"].as_str(),
        Some(previous.as_str())
    );
    assert!(PathBuf::from(&row.path).is_dir());
    client.call(
        "approval.decide",
        json!({ "approval_id": resumed_approval["approval_id"], "decision": "allow" }),
    );
    let completed = wait_run_state(&mut client, &id, &["done"]);
    assert_ne!(completed["run"]["session_id"], pending["run"]["session_id"]);
    assert!(!PathBuf::from(&row.path).exists());
    assert_eq!(
        register
            .runs()
            .get_worktree(&previous)
            .unwrap()
            .unwrap()
            .state,
        WorktreeState::Discarded
    );
    assert!(
        register.runs().list_worktrees().unwrap().iter().any(|wt| {
            wt.run_id.as_ref().map(|run_id| run_id.as_str()) == Some(id.as_str())
                && wt.worktree_id != previous
        }),
        "approved retry must have created a fresh worktree"
    );

    let id = upsert_and_run(&mut client, &workspace, schedule_json("worktree"));
    wait_run_state(&mut client, &id, &["needs_approval"]);
    let deny_approval = pending_approval_for(&mut client, &id);
    let deny_wt = worktree_for_run(&mut client, &id)["worktree_id"]
        .as_str()
        .unwrap()
        .to_string();
    client.call(
        "approval.decide",
        json!({ "approval_id": deny_approval["approval_id"], "decision": "deny" }),
    );
    assert_eq!(run_detail(&mut client, &id)["run"]["state"], "cancelled");
    let row = register.runs().get_worktree(&deny_wt).unwrap().unwrap();
    assert_eq!(row.state, WorktreeState::Discarded);
    assert!(!PathBuf::from(row.path).exists());
    client.close();
}

#[test]
fn shared_approval_conflicts_with_active_turn_or_run_and_invalid_retry_preserves_files() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace =
        WorkspaceFixture::new(&[(".env", "SYNTHETIC_FIXTURE=1\n"), ("note.txt", "before")]);
    let mut client = spawn_host(&profile);
    let ws = client.open_workspace(workspace.path());
    let id = upsert_and_run(&mut client, &ws, schedule_json("shared"));
    wait_run_state(&mut client, &id, &["needs_approval"]);
    let approval_id = pending_approval_for(&mut client, &id)["approval_id"]
        .as_str()
        .unwrap()
        .to_string();
    workspace.write("note.txt", "edits after attempt");
    mock.set_steps(vec![MockStep::Stall]);
    let interactive = client.new_session(&ws, "mock");
    let turn = client.prompt(&interactive, "interactive fixture");
    let count = mock.requests().len();
    let result = client.error(
        "approval.decide",
        json!({ "approval_id": approval_id, "decision": "allow" }),
    );
    assert_eq!(result["code"], "invalid_state", "{result}");
    assert_eq!(workspace.read("note.txt"), b"edits after attempt");
    client.call(
        "turn.cancel",
        json!({ "session_id": interactive, "turn_id": turn }),
    );

    let other = upsert_and_run(&mut client, &ws, schedule_json("shared"));
    wait_run_state(&mut client, &other, &["running"]);
    let result = client.error(
        "approval.decide",
        json!({ "approval_id": approval_id, "decision": "allow" }),
    );
    assert_eq!(result["code"], "invalid_state", "{result}");
    assert_eq!(
        run_detail(&mut client, &id)["run"]["state"],
        "needs_approval"
    );
    assert_eq!(workspace.read("note.txt"), b"edits after attempt");
    let retry = client.error("run.retry", json!({ "run_id": other }));
    assert_eq!(retry["code"], "invalid_state", "{retry}");
    let cancelled = client.call("run.cancel", json!({ "run_id": other }));
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert!(mock.requests().len() <= count + 2);

    mock.set_steps(vec![MockStep::Text("done".to_string())]);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let reply = client.reply(
            "approval.decide",
            json!({ "approval_id": approval_id, "decision": "allow" }),
        );
        if reply.get("error").is_none() {
            break;
        }
        assert_eq!(reply["error"]["data"]["code"], "invalid_state", "{reply}");
        assert!(
            Instant::now() < deadline,
            "workspace did not unlock: {reply}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    wait_run_state(&mut client, &id, &["done"]);
    assert_eq!(workspace.read("note.txt"), b"before");
    workspace.write("note.txt", "latest");
    let retry = client.error("run.retry", json!({ "run_id": id }));
    assert_eq!(retry["code"], "invalid_state", "{retry}");
    assert_eq!(workspace.read("note.txt"), b"latest");
    client.close();
}

#[test]
fn cancelled_worktree_attempt_stops_model_and_discards_registry_entry() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let mut client = spawn_host(&profile);
    let ws = client.open_workspace(repo.path());
    let id = upsert_and_run(&mut client, &ws, schedule_json("worktree"));
    assert!(wait_until(Duration::from_secs(25), || mock
        .requests()
        .len()
        == 1));
    let current = run_detail(&mut client, &id);
    let worktree = worktree_for_run(&mut client, &id)["worktree_id"]
        .as_str()
        .unwrap()
        .to_string();
    let previous_session = current["run"]["session_id"].as_str().unwrap().to_string();
    let cancelled = client.call("run.cancel", json!({ "run_id": id }));
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    let register = registry(&profile);
    wait_worktree_discarded(&profile, &register, &worktree, Duration::from_secs(90));
    let current = run_detail(&mut client, &id);
    assert_eq!(current["run"]["state"], "cancelled");
    assert!(current.get("summary_item_id").is_none());
    let session = session_items(&mut client, &previous_session);
    assert!(
        !session
            .iter()
            .any(|item| item.to_string().contains("Run nền kết thúc"))
    );
    assert_eq!(mock.requests().len(), 1);
    client.close();
}

#[test]
fn broken_audit_log_blocks_automatic_command_approval() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "Remove-Item -LiteralPath old.txt", "shell": "pwsh" }),
        )]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("old.txt", "keep if audit fails")]);
    let mut client = spawn_host(&profile);
    let ws = client.open_workspace(workspace.path());
    let audit = profile.root().join("data-v4").join("audit");
    fs::rename(&audit, profile.root().join("audit-before")).unwrap();
    fs::write(&audit, "blocks audit directory creation").unwrap();
    let id = upsert_and_run(&mut client, &ws, schedule_json("shared"));
    wait_run_state(&mut client, &id, &["needs_approval"]);
    let approval = pending_approval_for(&mut client, &id);
    assert_eq!(approval["category"], "delete");
    assert!(
        approval["summary"]
            .as_str()
            .unwrap_or("")
            .contains("kiểm toán"),
        "{approval}"
    );
    assert_eq!(workspace.read("old.txt"), b"keep if audit fails");
    client.close();
}

#[test]
fn changeset_conflict_keeps_worktree_visible_immediately() {
    let released = Arc::new(AtomicBool::new(false));
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "file.txt", "content": "agent version" }),
        )]),
        MockStep::WaitFor(Arc::clone(&released), "done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "original")]);
    let mut client = spawn_host(&profile);
    let ws = client.open_workspace(repo.path());
    let id = upsert_and_run(&mut client, &ws, schedule_json("worktree"));
    assert!(wait_until(Duration::from_secs(25), || mock
        .requests()
        .len()
        == 2));
    let worktree = worktree_for_run(&mut client, &id)["worktree_id"]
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
    let detail = wait_run_state(&mut client, &id, &["failed"]);
    assert_eq!(detail["run"]["merge_state"], "conflict", "{detail}");
    let entry = worktree_for_run(&mut client, &id);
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
    client.close();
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
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        MockStep::Text("child finished".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock".to_string(), main.port),
        ("child".to_string(), child.port),
    ]);
    let workspace = WorkspaceFixture::new(&[(".env", "SYNTHETIC_FIXTURE=1\n")]);
    let mut client = spawn_host(&profile);
    client.store_key("child", "mock-key");
    client.subscribe(&["approval"]);
    let ws = client.open_workspace(workspace.path());
    let id = upsert_and_run(&mut client, &ws, schedule_json("shared"));
    let pending = wait_run_state(&mut client, &id, &["needs_approval"]);
    let approval = pending_approval_for(&mut client, &id);
    assert_eq!(approval["category"], "secret_file");
    assert_eq!(pending["run"]["turns_used"], 2);
    assert_eq!(main.requests().len(), 1);
    assert_eq!(child.requests().len(), 1);
    assert!(!client.topic_events("approval").iter().any(|event| {
        event["type"] == "approval.requested" && event["data"]["source"]["turn_id"].is_string()
    }));
    client.call(
        "approval.decide",
        json!({ "approval_id": approval["approval_id"], "decision": "deny" }),
    );
    assert_eq!(run_detail(&mut client, &id)["run"]["state"], "cancelled");
    client.close();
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
    let mut client = spawn_host(&profile);
    client.store_key("paid", "mock-key");
    let workspace = WorkspaceFixture::new(&[("note.txt", "fixture")]);
    let ws = client.open_workspace(workspace.path());
    let mut schedule = schedule_json("shared");
    schedule.as_object_mut().unwrap().remove("model_ref");
    let id = upsert_and_run(&mut client, &ws, schedule);
    let detail = wait_run_state(&mut client, &id, &["done"]);
    let requests = free.requests();
    assert!(
        requests
            .iter()
            .any(|request| request["model"] == "mock:free"),
        "{requests:?} {detail}"
    );
    assert!(paid.requests().is_empty(), "{detail}");
    client.close();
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
    let mut client = spawn_host(&profile);
    let ws = client.open_workspace(workspace.path());
    let id = upsert_and_run(&mut client, &ws, schedule_json("shared"));
    let prior = wait_run_state(&mut client, &id, &["failed"]);
    let retry = client.error("run.retry", json!({ "run_id": id }));
    assert_eq!(retry["code"], "invalid_state", "{retry}");
    let after = run_detail(&mut client, &id);
    assert_eq!(after["run"]["attempt"], prior["run"]["attempt"]);
    assert_eq!(after["run"]["state"], "failed");
    assert!(provider.requests().is_empty());
    client.close();
}

#[test]
fn failed_worktree_removal_keeps_directory_listed_as_leftover() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[(".env", "SYNTHETIC_FIXTURE=1\n")]);
    let mut client = spawn_host(&profile);
    let ws = client.open_workspace(repo.path());
    let id = upsert_and_run(&mut client, &ws, schedule_json("worktree"));
    wait_run_state(&mut client, &id, &["needs_approval"]);
    let approval = pending_approval_for(&mut client, &id);
    let worktree_id = worktree_for_run(&mut client, &id)["worktree_id"]
        .as_str()
        .unwrap()
        .to_string();
    let register = registry(&profile);
    let row = register.runs().get_worktree(&worktree_id).unwrap().unwrap();
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2) // FILE_SHARE_READ | FILE_SHARE_WRITE, with deletion blocked
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
        .open(&row.path)
        .unwrap();
    client.call(
        "approval.decide",
        json!({ "approval_id": approval["approval_id"], "decision": "deny" }),
    );
    assert_eq!(run_detail(&mut client, &id)["run"]["state"], "cancelled");
    let row = register.runs().get_worktree(&worktree_id).unwrap().unwrap();
    assert_eq!(row.state, WorktreeState::Leftover);
    assert!(PathBuf::from(&row.path).is_dir());
    let listed = client.call("worktree.list", json!({}));
    assert!(
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["worktree_id"] == worktree_id && entry["state"] == "leftover" }),
        "{listed}"
    );
    drop(locked);
    client.close();
}
