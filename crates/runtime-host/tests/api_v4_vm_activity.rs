//! Nhật ký hoạt động của máy chủ: lệnh agent chạy trực tiếp trên máy của bạn.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};
use windagent_protocol::v3::{OrchestrationSettings, SafeU64, SessionExecution};
use windagent_runtime_host::base::settings::default_settings;

fn write_open_catalog(profile: &ProfileFixture, providers: &[(&str, u16)]) {
    let provider_entries: Vec<Value> = providers
        .iter()
        .map(|(id, port)| {
            json!({
                "id": id,
                "name": format!("Mock {id}"),
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{port}/v1"),
                "auth": "none",
                "include_usage": false,
            })
        })
        .collect();
    let model_entries: Vec<Value> = providers
        .iter()
        .map(|(id, _)| {
            json!({
                "provider_id": id,
                "model_id": id,
                "display_name": format!("Mock {id}"),
                "context_window": 128000,
                "max_output_tokens": 4096,
                "supports_tools": true,
                "supports_reasoning": false,
            })
        })
        .collect();
    let catalog = json!({ "providers": provider_entries, "models": model_entries });
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec_pretty(&catalog).expect("encode catalog"),
    )
    .expect("write catalog");
}

fn wait_turn_done(client: &mut Client, session_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let snapshot = client.call("session.get", json!({ "session_id": session_id }));
        let state = snapshot["turns"]
            .as_array()
            .and_then(|turns| turns.last())
            .and_then(|turn| turn["state"].as_str())
            .unwrap_or("");
        if matches!(state, "completed" | "failed" | "cancelled" | "interrupted") {
            return;
        }
        assert!(Instant::now() < deadline, "turn stays {state}: {snapshot}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn host_commands_are_recorded_with_identity_outcome_code_and_redaction() {
    let shell = if cfg!(windows) { "cmd" } else { "bash" };
    let ok_command = "echo wa-host-ok sk-proj-1234567890abcdef";
    let fail_command = "exit 7";
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": ok_command, "shell": shell }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": fail_command, "shell": shell }),
        )]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    write_open_catalog(&profile, &[("mock", mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut client, _) = Client::open(&profile);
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
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "title": "Việc kiểm thử",
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let before = client.call("vm.activity.list", json!({ "vm_id": "host" }));
    assert!(before["items"].is_array(), "{before}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "vm:host", "since": before["watermark"] }] }),
    );
    client.call(
        "turn.start",
        json!({
            "session_id": session_id,
            "content": [{ "type": "text", "text": "Chạy hai lệnh." }],
        }),
    );

    let ok_event = client.event_where("vm:host", "vm.activity_added", |data| {
        data["session_id"] == session_id.as_str() && data["ok"] == true
    });
    assert_eq!(ok_event["kind"], "command", "{ok_event}");
    assert_eq!(ok_event["worker"], "Việc kiểm thử", "{ok_event}");
    assert_eq!(ok_event["exit_code"], 0, "{ok_event}");
    assert_eq!(
        ok_event["text"],
        ok_command.replace("sk-proj-1234567890abcdef", "[REDACTED]"),
        "{ok_event}"
    );
    assert!(
        !ok_event.to_string().contains("sk-proj-1234567890abcdef"),
        "{ok_event}"
    );
    assert!(ok_event["tool_call_id"].as_str().is_some(), "{ok_event}");
    assert!(ok_event["at_ms"].as_u64().is_some(), "{ok_event}");

    let fail_event = client.event_where("vm:host", "vm.activity_added", |data| {
        data["session_id"] == session_id.as_str() && data["ok"] == false
    });
    assert_eq!(fail_event["kind"], "command", "{fail_event}");
    assert_eq!(fail_event["exit_code"], 7, "{fail_event}");
    assert_eq!(fail_event["text"], "exit 7", "{fail_event}");

    wait_turn_done(&mut client, &session_id);

    let listed = client.call(
        "vm.activity.list",
        json!({ "vm_id": "host", "session_id": session_id }),
    );
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "{listed}");
    let texts: Vec<&str> = items
        .iter()
        .filter_map(|item| item["text"].as_str())
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("wa-host-ok")) && texts.contains(&"exit 7"),
        "{listed}"
    );
    assert!(
        items.iter().all(|item| item["worker"] == "Việc kiểm thử"),
        "{listed}"
    );
    client.close();

    // Hoạt động còn sau khi host bật lại.
    let (mut client, _) = Client::open(&profile);
    let listed = client.call(
        "vm.activity.list",
        json!({ "vm_id": "host", "session_id": session_id }),
    );
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(2),
        "{listed}"
    );
    client.close();
}

fn git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    std::fs::write(dir.path().join("README.md"), "demo\n").expect("write README");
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

fn orchestration_profile(coord_port: u16, worker_port: u16) -> ProfileFixture {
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
        "providers": [provider("mock-coord", coord_port), provider("mock-worker", worker_port)],
        "models": [
            model("mock-coord", "mock-coord"),
            model("mock-worker", "mock-worker"),
        ],
    });
    std::fs::write(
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
    std::fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("settings"),
    )
    .expect("write settings");
    profile
}

#[test]
fn an_orchestration_worker_command_shows_its_task_name() {
    let shell = if cfg!(windows) { "cmd" } else { "bash" };
    let mock_coord = MockProvider::start(vec![]);
    let release = Arc::new(AtomicBool::new(false));
    let mock_worker = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "echo wa-worker-ok", "shell": shell }),
        )]),
        MockStep::WaitFor(Arc::clone(&release), "xong".to_string()),
    ]);
    let profile = orchestration_profile(mock_coord.port, mock_worker.port);
    let workspace = git_repo();
    let (mut client, _) = Client::open(&profile);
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
            "model_ref": { "provider_id": "mock-coord", "model_id": "mock-coord" },
            "permission": "auto",
            "mode": "orchestrate",
        }),
    );
    let coordinator = created["session"]["session_id"]
        .as_str()
        .expect("coordinator session")
        .to_string();
    mock_coord.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "orch_plan",
            json!({
                "objective": "Kiểm tra một worker",
                "tasks": [{ "key": "a", "title": "Việc A", "spec": "Làm việc A" }],
            }),
        )]),
        MockStep::Text("planned".to_string()),
    ]);
    client.call(
        "turn.start",
        json!({
            "session_id": coordinator,
            "content": [{ "type": "text", "text": "lập kế hoạch" }],
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let run_id = loop {
        let listed = client.call(
            "orchestration.run.list",
            json!({ "workspace_id": workspace_id }),
        );
        if let Some(run_id) = listed["items"][0]["run_id"].as_str() {
            break run_id.to_string();
        }
        assert!(Instant::now() < deadline, "no run appeared: {listed}");
        std::thread::sleep(Duration::from_millis(50));
    };
    wait_turn_done(&mut client, &coordinator);
    let snapshot = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_id = snapshot["tasks"][0]["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    mock_coord.set_steps(vec![
        MockStep::Text("unused".to_string()),
        MockStep::Text("unused".to_string()),
        MockStep::ToolCalls(vec![tool(
            "orch_start",
            json!({
                "task_id": task_id,
                "agent": "internal",
                "model_ref": "mock-worker/mock-worker",
                "isolation": "worktree",
            }),
        )]),
        MockStep::Text("started".to_string()),
    ]);
    client.call(
        "turn.start",
        json!({
            "session_id": coordinator,
            "content": [{ "type": "text", "text": "bắt đầu" }],
        }),
    );
    wait_turn_done(&mut client, &coordinator);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snap = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let workers: Vec<Value> = snap["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|task| task["workers"].as_array().cloned().unwrap_or_default())
            .collect();
        if workers.iter().any(|worker| worker["state"] == "running") {
            break;
        }
        assert!(Instant::now() < deadline, "worker did not start: {snap}");
        std::thread::sleep(Duration::from_millis(50));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut found = None;
    while Instant::now() < deadline {
        let listed = client.call("vm.activity.list", json!({ "vm_id": "host" }));
        found = listed["items"].as_array().and_then(|items| {
            items
                .iter()
                .find(|item| item["text"] == "echo wa-worker-ok")
                .cloned()
        });
        if found.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let item = found.unwrap_or_else(|| {
        let snap = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        let listed = client.call("vm.activity.list", json!({ "vm_id": "host" }));
        panic!(
            "worker command not in host activity; worker requests={}; run={snap}; activity={listed}",
            mock_worker.requests().len()
        )
    });
    assert_eq!(item["worker"], "Việc A", "{item}");
    assert_eq!(item["kind"], "command", "{item}");
    assert_eq!(item["ok"], true, "{item}");
    assert_eq!(item["exit_code"], 0, "{item}");
    assert!(
        item["session_id"]
            .as_str()
            .is_some_and(|id| id != coordinator),
        "{item}"
    );
    release.store(true, Ordering::SeqCst);
    client.close();
}
