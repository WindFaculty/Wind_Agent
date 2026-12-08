#![cfg(windows)]

mod common;

use std::time::Duration;

use common::*;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::exec::{RunSpec, RunStatus, SandboxBackend, SandboxSpec, Shell, run_command};
use windagent_agent::sink::MemorySink;
use windagent_protocol::v3::{ContentBlock, PermissionDecision, RequestId, SandboxMode};
use windagent_workspace::registry::Workspace;

fn spec(command: &str, shell: Shell, workspace: &Workspace, mode: SandboxMode) -> RunSpec {
    let mut spec = RunSpec::new(command, shell, workspace.root());
    spec.sandbox = Some(SandboxSpec {
        profile_root: workspace.profile().root().to_path_buf(),
        workspace_root: workspace.display_root().to_path_buf(),
        mode,
        network: false,
        fail_restricted_for_test: false,
    });
    spec
}

#[tokio::test]
async fn restricted_backend_runs_cmd_echo_and_git_version() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    let echo = run_command(
        spec(
            "cmd /c echo ok",
            Shell::Cmd,
            &fixture.workspace,
            SandboxMode::Restricted,
        ),
        None,
        CancellationToken::new(),
        |_| {},
    )
    .await
    .expect("echo");
    assert_eq!(echo.status, RunStatus::Exited { code: 0 });
    assert_eq!(
        echo.backend,
        SandboxBackend::Restricted,
        "note: {:?}",
        echo.sandbox_note
    );
    assert!(
        echo.first_grant_ms.is_some(),
        "the first restricted run must grant the workspace"
    );
    assert!(echo.head.contains("ok"), "head: {:?}", echo.head);

    let git = run_command(
        spec(
            "git --version",
            Shell::Cmd,
            &fixture.workspace,
            SandboxMode::Restricted,
        ),
        None,
        CancellationToken::new(),
        |_| {},
    )
    .await
    .expect("git");
    assert_eq!(git.status, RunStatus::Exited { code: 0 });
    assert_eq!(
        git.backend,
        SandboxBackend::Restricted,
        "note: {:?}",
        git.sandbox_note
    );
    assert_eq!(
        git.first_grant_ms, None,
        "a warm run must reuse the workspace grant"
    );
    assert!(
        git.head.to_ascii_lowercase().contains("git version"),
        "head: {:?}",
        git.head
    );
}

#[tokio::test]
async fn restricted_setup_failure_falls_back_to_job_only_with_a_note() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    let mut run = spec(
        "echo fallback",
        Shell::Cmd,
        &fixture.workspace,
        SandboxMode::Restricted,
    );
    run.sandbox
        .as_mut()
        .expect("sandbox")
        .fail_restricted_for_test = true;
    let result = run_command(run, None, CancellationToken::new(), |_| {})
        .await
        .expect("run");
    assert_eq!(result.status, RunStatus::Exited { code: 0 });
    assert_eq!(result.backend, SandboxBackend::JobOnly);
    let note = result.sandbox_note.unwrap_or_default();
    assert!(note.contains("test hook"), "note: {note}");
    assert!(result.head.contains("fallback"), "head: {:?}", result.head);
}

fn write_settings(fixture: &Fixture, mode: &str) {
    let directory = fixture.workspace.profile().config_dir();
    std::fs::create_dir_all(&directory).expect("config dir");
    std::fs::write(
        directory.join("settings.json"),
        format!(
            r#"{{"max_steps":20,"command_timeout_s":120,"external_agents":[],"acp_agents":[],"budgets":[],"sandbox":{{"mode":"{mode}"}}}}"#
        ),
    )
    .expect("settings");
}

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

async fn allow_event(
    session: &windagent_agent::Session,
    sink: &MemorySink,
    category: &str,
) -> String {
    assert!(
        wait_for(Duration::from_secs(10), || permission_categories(sink)
            .last()
            .map(String::as_str)
            == Some(category))
        .await,
        "missing {category} permission request"
    );
    let event = permission_events(sink)
        .into_iter()
        .rev()
        .find(|event| event.category == category)
        .expect("permission event");
    session
        .permissions()
        .respond(
            &RequestId::from(event.request_id.as_str()),
            PermissionDecision::AllowOnce,
            &event.token,
        )
        .expect("allow");
    event.request_id
}

#[tokio::test]
async fn job_only_setting_bypasses_the_restricted_path() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    write_settings(&fixture, "job_only");
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "run_command",
        json!({"command": "echo mode", "shell": "cmd"}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text("chạy"), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, std::sync::Arc::new(gateway.clone()))
        .await
        .expect("turn");
    assert_eq!(outcome.stop_reason, "end_turn");
    let result = request_text(gateway.requests().last().expect("request"));
    assert!(result.contains("sandbox: job_only"), "{result}");
    assert!(
        !permission_categories(&sink)
            .iter()
            .any(|c| c == "InstallOrDownload")
    );
}

#[tokio::test]
async fn network_true_asks_install_or_download_then_runs_job_only() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "run_command",
        json!({"command": "echo net", "shell": "cmd", "network": true}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text("chạy"), None).await.expect("prompt");
    let run_session = std::sync::Arc::clone(&session);
    let run_gateway = std::sync::Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, run_gateway).await });
    allow_event(&session, &sink, "InstallOrDownload").await;
    let outcome = handle.await.expect("join").expect("turn");
    assert_eq!(outcome.stop_reason, "end_turn");
    let result = request_text(gateway.requests().last().expect("request"));
    assert!(result.contains("sandbox: job_only"), "{result}");
}

#[tokio::test]
async fn install_class_command_runs_job_only_after_approval() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "run_command",
        // A local clone of a missing path fails at once: no network and no
        // HTML help window (git clone --help opens the browser on Windows).
        json!({"command": "git clone .\\missing-repo .\\clone-out", "shell": "cmd"}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text("chạy"), None).await.expect("prompt");
    let run_session = std::sync::Arc::clone(&session);
    let run_gateway = std::sync::Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, run_gateway).await });
    allow_event(&session, &sink, "InstallOrDownload").await;
    let outcome = handle.await.expect("join").expect("turn");
    assert_eq!(outcome.stop_reason, "end_turn");
    let result = request_text(gateway.requests().last().expect("request"));
    assert!(result.contains("sandbox: job_only"), "{result}");
}

#[tokio::test]
async fn schannel_credential_error_returns_the_network_hint() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "run_command",
        json!({
            "command": "echo SEC_E_NO_CREDENTIALS 0x8009030e & exit /b 35",
            "shell": "cmd"
        }),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text("chạy"), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, std::sync::Arc::new(gateway.clone()))
        .await
        .expect("turn");
    assert_eq!(outcome.stop_reason, "end_turn");
    let result = request_text(gateway.requests().last().expect("request"));
    assert!(result.contains("sandbox: restricted"), "{result}");
    assert!(
        result.contains("network: true") && result.contains("Schannel"),
        "{result}"
    );
}
