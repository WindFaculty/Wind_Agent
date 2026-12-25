//! API v4 `approval.decide` with a note for background runs.

use crate::common;

use std::fs;
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, tool};
use serde_json::{Value, json};
use windagent_runtime_host::base::settings::default_settings;
use windagent_setting_api::OrchestrationSettings;
use windagent_types::SafeU64;
use windagent_vm_api::SessionExecution;

fn profile_with_mock(port: u16) -> ProfileFixture {
    let profile = ProfileFixture::new();
    let catalog = json!({
        "providers": [{
            "id": "mock",
            "name": "Mock",
            "protocol": "openai_chat",
            "base_url": format!("http://127.0.0.1:{port}/v1"),
            "auth": "none",
            "include_usage": false,
        }],
        "models": [{
            "provider_id": "mock",
            "model_id": "mock",
            "display_name": "Mock",
            "context_window": 128_000,
            "max_output_tokens": 4096,
            "supports_tools": true,
            "supports_reasoning": false,
        }],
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
        worker_desktop: false,
        triggers: Default::default(),
        external_workers_enabled: false,
    });
    fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("settings"),
    )
    .expect("write settings");
    profile
}

fn git_workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("workspace temp");
    fs::write(dir.path().join("README.md"), "demo\n").expect("README");
    fs::write(dir.path().join(".env"), "CANARY_SECRET=1\n").expect(".env");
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

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(Duration::from_millis(60));
    }
}

fn wait_state(client: &mut Client, run_id: &str, wanted: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let detail = client.call("run.get", json!({ "run_id": run_id }));
        if detail["run"]["state"] == wanted {
            return detail;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} not {wanted}: {detail}"
        );
        std::thread::sleep(Duration::from_millis(80));
    }
}

fn pending_for_run(client: &mut Client, run_id: &str) -> Value {
    let listed = client.call("approval.list", json!({ "state": "pending" }));
    listed["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["source"]["run_id"] == run_id)
                .cloned()
        })
        .unwrap_or_else(|| panic!("no pending approval for {run_id}: {listed}"))
}

fn has_user_comment(client: &mut Client, session_id: &str, comment: &str) -> bool {
    let whole = client.call("session.get", json!({ "session_id": session_id }));
    whole["items"].as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item["body"]["type"] == "user_message"
                && item["body"]["content"].as_array().is_some_and(|content| {
                    content
                        .iter()
                        .any(|block| block["text"].as_str() == Some(comment))
                })
        })
    })
}

#[test]
fn a_comment_on_a_background_approval_is_kept_in_the_run_log() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
        MockStep::Text("xong".to_string()),
    ]);
    let profile = profile_with_mock(mock.port);
    let workspace = git_workspace();
    let (mut client, _) = Client::open(&profile);
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    let workspace_id = opened["workspace_id"]
        .as_str()
        .expect("workspace")
        .to_string();
    client.call("schedule.background.set", json!({ "enabled": true }));
    let schedule = client.call(
        "schedule.upsert",
        json!({
            "schedule": {
                "name": "Đọc tệp kín",
                "enabled": true,
                "trigger": { "type": "every", "every_ms": 86_400_000 },
                "workspace_id": workspace_id,
                "prompt": "Đọc tệp .env",
                "model_ref": { "provider_id": "mock", "model_id": "mock" },
                "mode": "normal",
                "isolation": "shared",
                "delegate_agents": [],
                "mcp_servers": [],
                "session_reuse": "fresh",
            },
        }),
    );
    let schedule_id = schedule["schedule_id"].as_str().expect("schedule");

    // Deny with a note: the run ends cancelled and its session keeps the note.
    let first = client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
    let first_id = first["run_id"].as_str().expect("run").to_string();
    let waiting = wait_state(&mut client, &first_id, "needs_approval");
    let first_session = waiting["run"]["session_id"]
        .as_str()
        .expect("session")
        .to_string();
    let approval = pending_for_run(&mut client, &first_id);
    client.call(
        "approval.decide",
        json!({
            "approval_id": approval["approval_id"],
            "decision": "deny",
            "comment": "Làm lại sau nhé",
        }),
    );
    wait_state(&mut client, &first_id, "cancelled");
    assert!(
        has_user_comment(&mut client, &first_session, "Làm lại sau nhé"),
        "denied run log must contain the note"
    );

    // Allow with a note: the fresh attempt finishes, the old session keeps it.
    let second = client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
    let second_id = second["run_id"].as_str().expect("run").to_string();
    let waiting = wait_state(&mut client, &second_id, "needs_approval");
    let second_session = waiting["run"]["session_id"]
        .as_str()
        .expect("session")
        .to_string();
    let approval = pending_for_run(&mut client, &second_id);
    client.call(
        "approval.decide",
        json!({
            "approval_id": approval["approval_id"],
            "decision": "allow",
            "comment": "Cứ đọc đi",
        }),
    );
    let done = wait_state(&mut client, &second_id, "done");
    assert_eq!(done["run"]["attempt"], 2, "{done}");
    assert!(
        has_user_comment(&mut client, &second_session, "Cứ đọc đi"),
        "allowed run log must contain the note"
    );
    wait_until(Duration::from_secs(5), || {
        client.call("session.get", json!({ "session_id": second_session }))["items"]
            .as_array()
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item["body"]["type"] == "user_message")
            })
    });
    client.close();
}
