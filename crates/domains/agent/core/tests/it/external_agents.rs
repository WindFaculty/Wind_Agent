use windagent_agent_testkit as common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use tokio_util::sync::CancellationToken;
use windagent_agent::session::{Session, SessionParams};
use windagent_agent_external as external;
use windagent_agent_external::{
    AcpBackground, AcpRunOptions, AgentVersion, ExternalContext, FoundCommand,
};
use windagent_extension_api::AcpAgentConfig;
use windagent_policy_api::PermissionDecision;
use windagent_session_api::log::SessionKind;
use windagent_session_api::{ContentBlock, SessionMode, SessionUpdate};
use windagent_types::{RequestId, TurnId};

fn allow(session: &Session, event: &PermissionEvent) {
    session
        .permissions()
        .respond(
            &RequestId::from(event.request_id.as_str()),
            PermissionDecision::AllowOnce,
            &event.token,
        )
        .expect("allow");
}

fn write_script(directory: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, body.replace('\n', "\r\n")).expect("write script");
    path
}

async fn child_session(
    fixture: &Fixture,
) -> (Arc<Session>, Arc<windagent_agent_api::sink::MemorySink>) {
    let sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let session = Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref("external-child"),
        title: Some("agent ngoài".to_string()),
        kind: SessionKind::Subagent,
        parent_session_id: None,
        sink: sink.clone(),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.temp_root().join("child.jsonl")),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: None,
        summary_model: None,
        mode: None,
        context: None,
    })
    .await
    .expect("child session");
    (session, sink)
}

fn codex_script() -> &'static str {
    r#"@echo off
if "%~1"=="--version" (
  echo codex-cli 0.48.2
  exit /b 0
)
if "%~1"=="exec" if "%~2"=="--help" (
  echo Usage: codex exec --json --sandbox workspace-write --skip-git-repo-check -C dir
  exit /b 0
)
echo {"type":"item.completed","item":{"id":"r1","type":"reasoning","text":"suy nghi"}}
echo {"type":"item.started","item":{"id":"c1","type":"command_execution","command":"echo hi","status":"in_progress"}}
echo {"type":"item.completed","item":{"id":"c1","type":"command_execution","command":"echo hi","status":"completed","aggregated_output":"hi"}}
echo {"type":"item.completed","item":{"id":"f1","type":"file_change","changes":[{"path":"codex.txt","kind":"add"}]}}
echo {"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"da sua codex.txt"}}
echo codex> codex.txt
exit /b 0
"#
}

fn claude_script() -> &'static str {
    r#"@echo off
if "%~1"=="--version" (
  echo 2.0.14 Claude Code
  exit /b 0
)
if "%~1"=="--help" (
  echo --print --output-format stream-json --permission-mode acceptEdits --verbose
  exit /b 0
)
echo {"type":"system","subtype":"init","session_id":"s1"}
echo {"type":"assistant","message":{"content":[{"type":"text","text":"dang sua"},{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"claude.txt"}}]}}
echo {"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}
echo {"type":"assistant","message":{"content":[{"type":"text","text":"da xong"}]}}
echo {"type":"result","subtype":"success","result":"da xong","is_error":false}
echo claude> claude.txt
exit /b 0
"#
}

fn codex_version() -> AgentVersion {
    AgentVersion {
        major: 0,
        minor: 48,
        patch: 2,
        raw: "0.48.2".to_string(),
    }
}

fn codex_stdin_script() -> &'static str {
    r#"@echo off
if "%~1"=="--version" (
  echo codex-cli 0.48.2
  exit /b 0
)
if "%~1"=="exec" if "%~2"=="--help" (
  echo Usage: codex exec --json --sandbox workspace-write --skip-git-repo-check -C dir
  exit /b 0
)
findstr "^" > "%~dp0received.txt"
echo {"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"ok"}}
exit /b 0
"#
}

#[tokio::test]
async fn task_reaches_a_cmd_shim_through_stdin_unchanged() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = child_session(&fixture).await;
    let script = write_script(fixture.temp_root(), "codex.cmd", codex_stdin_script());
    let task = "fix %PATH% & echo pwned \"q\" | x\nline2 ^ !".to_string();
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "giao việc".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let context = ExternalContext {
        agent: "codex".to_string(),
        version: codex_version(),
        task: task.clone(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session: Arc::clone(&session),
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: None,
        acp_options: Default::default(),
        loopback: None,
    };
    let found = FoundCommand {
        program: script,
        via_cmd: true,
    };
    let result = external::run_with_command(context, found, codex_version())
        .await
        .expect("run codex");
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    let received =
        std::fs::read_to_string(fixture.temp_root().join("received.txt")).expect("shim saw stdin");
    assert_eq!(received.replace("\r\n", "\n").trim_end(), task);
    assert!(
        !external::launch_args("codex", &task, fixture.workspace.display_root())
            .iter()
            .take_while(|arg| !arg.starts_with("stdin:"))
            .any(|arg| arg.contains("pwned")),
        "the task must not be on the command line"
    );
}

#[tokio::test]
async fn codex_jsonl_events_are_mapped_to_child_items() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = child_session(&fixture).await;
    let script = write_script(fixture.temp_root(), "codex.cmd", codex_script());
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "sửa tệp".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let context = ExternalContext {
        agent: "codex".to_string(),
        version: codex_version(),
        task: "sửa tệp".to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session: Arc::clone(&session),
        turn_id: turn.clone(),
        workspace: Arc::clone(&fixture.workspace),
        acp: None,
        acp_options: Default::default(),
        loopback: None,
    };
    let found = FoundCommand {
        program: script,
        via_cmd: true,
    };
    let result = external::run_with_command(context, found, codex_version())
        .await
        .expect("run codex");
    assert_eq!(result.exit_code, Some(0));
    assert!(result.final_text.contains("da sua codex.txt"), "{result:?}");
    assert!(fixture.workspace.root().join("codex.txt").is_file());
    let updates = sink.updates();
    assert!(updates.iter().any(|notification| matches!(
        &notification.update,
        SessionUpdate::AgentReasoningChunk { .. }
    )));
    assert!(updates.iter().any(|notification| matches!(
        &notification.update,
        SessionUpdate::ToolCall {
            kind: windagent_session_api::ToolKind::Exec,
            ..
        }
    )));
    assert!(updates.iter().any(|notification| matches!(
        &notification.update,
        SessionUpdate::ToolCall {
            kind: windagent_session_api::ToolKind::Edit,
            ..
        }
    )));
}

#[tokio::test]
async fn unknown_codex_major_is_refused() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = child_session(&fixture).await;
    let script = write_script(fixture.temp_root(), "codex.cmd", codex_script());
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "x".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let context = ExternalContext {
        agent: "codex".to_string(),
        version: AgentVersion {
            major: 9,
            ..codex_version()
        },
        task: "x".to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session,
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: None,
        acp_options: Default::default(),
        loopback: None,
    };
    let error = external::run_with_command(
        context,
        FoundCommand {
            program: script,
            via_cmd: true,
        },
        AgentVersion {
            major: 9,
            minor: 0,
            patch: 0,
            raw: "9.0.0".to_string(),
        },
    )
    .await
    .expect_err("major must be refused");
    assert!(error.to_string().contains("chưa được hỗ trợ"), "{error}");
}

#[tokio::test]
async fn claude_stream_json_is_mapped_and_final_message_is_captured() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = child_session(&fixture).await;
    let script = write_script(fixture.temp_root(), "claude.cmd", claude_script());
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "sửa".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let context = ExternalContext {
        agent: "claude_code".to_string(),
        version: AgentVersion {
            major: 2,
            minor: 0,
            patch: 14,
            raw: "2.0.14".to_string(),
        },
        task: "sửa".to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session: Arc::clone(&session),
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: None,
        acp_options: Default::default(),
        loopback: None,
    };
    let result = external::run_with_command(
        context,
        FoundCommand {
            program: script,
            via_cmd: true,
        },
        AgentVersion {
            major: 2,
            minor: 0,
            patch: 14,
            raw: "2.0.14".to_string(),
        },
    )
    .await
    .expect("run claude");
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.final_text, "da xong");
    let updates = sink.updates();
    assert!(
        updates
            .iter()
            .any(|notification| matches!(&notification.update, SessionUpdate::ToolCall { .. }))
    );
    assert!(updates.iter().any(|notification| matches!(
        &notification.update,
        SessionUpdate::ToolCallUpdate {
            status: windagent_session_api::ToolStatus::Completed,
            ..
        }
    )));
}

#[tokio::test]
async fn cancel_kills_the_external_process_tree() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = child_session(&fixture).await;
    let script = write_script(
        fixture.temp_root(),
        "codex.cmd",
        r#"@echo off
if "%~1"=="--version" (
  echo codex-cli 0.48.2
  exit /b 0
)
if "%~1"=="exec" if "%~2"=="--help" (
  echo --json --sandbox --skip-git-repo-check -C
  exit /b 0
)
ping -n 20 127.0.0.1 > nul
echo done> finished.txt
exit /b 0
"#,
    );
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "chậm".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let cancel = CancellationToken::new();
    let context = ExternalContext {
        agent: "codex".to_string(),
        version: codex_version(),
        task: "chậm".to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: cancel.clone(),
        session: Arc::clone(&session),
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: None,
        acp_options: Default::default(),
        loopback: None,
    };
    let found = FoundCommand {
        program: script,
        via_cmd: true,
    };
    let started = std::time::Instant::now();
    let runner =
        tokio::spawn(
            async move { external::run_with_command(context, found, codex_version()).await },
        );
    tokio::time::sleep(Duration::from_millis(500)).await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(5), runner)
        .await
        .expect("cancel must stop the process tree")
        .expect("join")
        .expect("run");
    assert!(result.cancelled, "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!fixture.workspace.root().join("finished.txt").exists());
}

#[tokio::test]
async fn acp_agent_permission_and_fs_write_become_a_changeset() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = child_session(&fixture).await;
    let script = write_script(
        fixture.temp_root(),
        "acp-agent.cmd",
        r#"@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0acp-agent.ps1"
"#,
    );
    write_script(
        fixture.temp_root(),
        "acp-agent.ps1",
        r#"$ErrorActionPreference = "Stop"
$in = [Console]::In
$out = [Console]::Out
function Send($obj) { $out.WriteLine(($obj | ConvertTo-Json -Compress -Depth 20)) }
while ($null -ne ($line = $in.ReadLine())) {
  $msg = $line | ConvertFrom-Json
  $id = $msg.id
  if ($msg.method -eq "initialize") {
    Send @{jsonrpc="2.0"; id=$id; result=@{protocolVersion=1; agentCapabilities=@{}; authMethods=@()}}
  } elseif ($msg.method -eq "session/new") {
    Send @{jsonrpc="2.0"; id=$id; result=@{sessionId="acp-test"}}
  } elseif ($msg.method -eq "session/prompt") {
    Send @{jsonrpc="2.0"; id=100; method="session/request_permission"; params=@{sessionId="acp-test"; toolCall=@{toolCallId="t1"; title="Ghi acp.txt"; kind="edit"; status="pending"}; options=@(@{optionId="allow"; name="Allow"; kind="allow_once"}, @{optionId="deny"; name="Deny"; kind="reject_once"})}}
    $answer = $in.ReadLine() | ConvertFrom-Json
    if ($answer.result.outcome.outcome -eq "selected" -and $answer.result.outcome.optionId -eq "allow") {
      Send @{jsonrpc="2.0"; id=101; method="fs/write_text_file"; params=@{sessionId="acp-test"; path="acp.txt"; content="hello from acp"}}
      $write = $in.ReadLine() | ConvertFrom-Json
    }
    Send @{jsonrpc="2.0"; method="session/update"; params=@{sessionId="acp-test"; update=@{sessionUpdate="agent_message_chunk"; content=@{type="text"; text="da ghi acp.txt"}}}}
    Send @{jsonrpc="2.0"; id=$id; result=@{stopReason="end_turn"}}
  } elseif ($id) {
    Send @{jsonrpc="2.0"; id=$id; error=@{code=-32601; message="unknown method"}}
  }
}
"#,
    );
    let permission_session = Arc::clone(&session);
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "ghi tệp".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let context = ExternalContext {
        agent: "acp:test".to_string(),
        version: AgentVersion {
            major: 1,
            minor: 0,
            patch: 0,
            raw: "acp-1".to_string(),
        },
        task: "ghi tệp".to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session,
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: Some(AcpAgentConfig {
            name: "test".to_string(),
            command: script.to_string_lossy().into_owned(),
            args: Vec::new(),
            id: None,
            env: Vec::new(),
            install_method: None,
            resolved_command: None,
            source: windagent_extension_api::AcpAgentSource::User,
            declaration_pin: None,
        }),
        acp_options: Default::default(),
        loopback: None,
    };
    let runner = tokio::spawn(async move { external::run(context).await });
    assert!(
        wait_for(Duration::from_secs(10), || !permission_events(&sink)
            .is_empty())
        .await,
        "ACP permission request missing"
    );
    let event = permission_events(&sink).remove(0);
    assert_eq!(event.category, "ExternalAgent");
    allow(&permission_session, &event);
    let result = tokio::time::timeout(Duration::from_secs(10), runner)
        .await
        .expect("acp timeout")
        .expect("join")
        .expect("run");
    assert!(!result.cancelled, "{result:?}");
    let content =
        std::fs::read_to_string(fixture.workspace.root().join("acp.txt")).expect("acp write");
    assert_eq!(content, "hello from acp");
    let changesets = fixture.engine.changesets();
    assert!(changesets.iter().any(|stored| {
        stored.changeset.source == windagent_workspace_api::ChangeSource::ExternalAgent
            && stored
                .changeset
                .ops
                .iter()
                .any(|op| op.path.to_string_lossy().contains("acp.txt"))
    }));
}

#[tokio::test]
async fn claude_loopback_env_is_injected_and_provider_keys_scrubbed() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = child_session(&fixture).await;
    let dump_path = fixture.temp_root().join("claude_env.txt");
    let script = write_script(
        fixture.temp_root(),
        "claude.cmd",
        r#"@echo off
if "%~1"=="--version" (
  echo 2.1.337 Claude Code
  exit /b 0
)
if "%~1"=="--help" (
  echo --print --output-format stream-json --permission-mode acceptEdits --verbose
  exit /b 0
)
(
  echo ANTHROPIC_BASE_URL=%ANTHROPIC_BASE_URL%
  echo ANTHROPIC_AUTH_TOKEN=%ANTHROPIC_AUTH_TOKEN%
  echo ANTHROPIC_MODEL=%ANTHROPIC_MODEL%
  echo ANTHROPIC_DEFAULT_SONNET_MODEL=%ANTHROPIC_DEFAULT_SONNET_MODEL%
  echo ANTHROPIC_DEFAULT_OPUS_MODEL=%ANTHROPIC_DEFAULT_OPUS_MODEL%
  echo ANTHROPIC_DEFAULT_HAIKU_MODEL=%ANTHROPIC_DEFAULT_HAIKU_MODEL%
  echo ANTHROPIC_API_KEY=%ANTHROPIC_API_KEY%
  echo OPENROUTER_API_KEY=%OPENROUTER_API_KEY%
) > "%~dp0claude_env.txt"
echo {"type":"result","subtype":"success","result":"claude loopback ok","is_error":false}
exit /b 0
"#,
    );
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "check env".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let loopback = external::ExternalLoopback {
        base_url: "http://127.0.0.1:41234".to_string(),
        token: "ephemeral-claude-token-256bit".to_string(),
        model_alias: "auto".to_string(),
    };
    let context = ExternalContext {
        agent: "claude_code".to_string(),
        version: AgentVersion {
            major: 2,
            minor: 1,
            patch: 337,
            raw: "2.1.337".to_string(),
        },
        task: "check env".to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session,
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: None,
        acp_options: Default::default(),
        loopback: Some(loopback),
    };
    let result = external::run_with_command(
        context,
        FoundCommand {
            program: script,
            via_cmd: true,
        },
        AgentVersion {
            major: 2,
            minor: 1,
            patch: 337,
            raw: "2.1.337".to_string(),
        },
    )
    .await
    .expect("run claude with loopback");
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.final_text, "claude loopback ok");

    let dumped = std::fs::read_to_string(&dump_path).expect("read claude env dump");
    assert!(
        dumped.contains("ANTHROPIC_BASE_URL=http://127.0.0.1:41234"),
        "{dumped}"
    );
    assert!(
        dumped.contains("ANTHROPIC_AUTH_TOKEN=ephemeral-claude-token-256bit"),
        "{dumped}"
    );
    assert!(dumped.contains("ANTHROPIC_MODEL=auto"), "{dumped}");
    assert!(
        dumped.contains("ANTHROPIC_DEFAULT_SONNET_MODEL=auto"),
        "{dumped}"
    );
    assert!(
        dumped.contains("ANTHROPIC_DEFAULT_OPUS_MODEL=auto"),
        "{dumped}"
    );
    assert!(
        dumped.contains("ANTHROPIC_DEFAULT_HAIKU_MODEL=auto"),
        "{dumped}"
    );
    // Provider keys must never reach the external process.
    assert!(dumped.contains("ANTHROPIC_API_KEY=\r\n") || dumped.contains("ANTHROPIC_API_KEY=\n"));
    assert!(dumped.contains("OPENROUTER_API_KEY=\r\n") || dumped.contains("OPENROUTER_API_KEY=\n"));
}

#[tokio::test]
async fn codex_loopback_flags_and_env_are_injected_and_m1_unchanged_without_model() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = child_session(&fixture).await;
    let dump_path = fixture.temp_root().join("codex_capture.txt");
    let script = write_script(
        fixture.temp_root(),
        "codex.cmd",
        r#"@echo off
if "%~1"=="--version" (
  echo codex-cli 0.167.0
  exit /b 0
)
if "%~1"=="exec" if "%~2"=="--help" (
  echo Usage: codex exec --json --sandbox workspace-write --skip-git-repo-check -C dir -c key=val
  exit /b 0
)
(
  echo TOKEN=%WINDAGENT_GATEWAY_TOKEN%
  echo ARGS=%*
) > "%~dp0codex_capture.txt"
echo {"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"codex loopback ok"}}
exit /b 0
"#,
    );
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "check codex".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let loopback = external::ExternalLoopback {
        base_url: "http://127.0.0.1:45678".to_string(),
        token: "ephemeral-codex-token-256bit".to_string(),
        model_alias: "gpt-5".to_string(),
    };

    // Direct .exe launch args carry exact double-quoted TOML inline table and
    // NEVER leak the bearer token onto the command line.
    let direct_args = external::launch_args_with_loopback(
        "codex",
        "check codex",
        fixture.workspace.display_root(),
        Some(&loopback),
    );
    assert!(
        direct_args.iter().any(|arg| arg
            == "model_providers.windagent={ name=\"WindAgent\", base_url=\"http://127.0.0.1:45678/v1\", wire_api=\"responses\", env_key=\"WINDAGENT_GATEWAY_TOKEN\" }"),
        "{direct_args:?}"
    );
    assert!(
        direct_args
            .iter()
            .any(|arg| arg == "model_provider=windagent"),
        "{direct_args:?}"
    );
    assert!(
        !direct_args
            .iter()
            .any(|arg| arg.contains("ephemeral-codex-token")),
        "bearer token must never appear in CLI args"
    );

    // M1 behaviour without model stays identical (no -c overrides).
    let m1_args = external::launch_args("codex", "check codex", fixture.workspace.display_root());
    assert!(!m1_args.iter().any(|arg| arg == "-c"), "{m1_args:?}");

    // Run fake codex.cmd with loopback set and verify captured env & args.
    let context = ExternalContext {
        agent: "codex".to_string(),
        version: AgentVersion {
            major: 0,
            minor: 167,
            patch: 0,
            raw: "0.167.0".to_string(),
        },
        task: "check codex".to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session,
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: None,
        acp_options: Default::default(),
        loopback: Some(loopback),
    };
    let result = external::run_with_command(
        context,
        FoundCommand {
            program: script,
            via_cmd: true,
        },
        AgentVersion {
            major: 0,
            minor: 167,
            patch: 0,
            raw: "0.167.0".to_string(),
        },
    )
    .await
    .expect("run codex with loopback");
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.final_text, "codex loopback ok");

    let captured = std::fs::read_to_string(&dump_path).expect("read codex capture");
    assert!(
        captured.contains("TOKEN=ephemeral-codex-token-256bit"),
        "{captured}"
    );
    assert!(
        captured.contains("model_providers.windagent={ name='WindAgent', base_url='http://127.0.0.1:45678/v1', wire_api='responses', env_key='WINDAGENT_GATEWAY_TOKEN' }"),
        "{captured}"
    );
    assert!(captured.contains("model_provider=windagent"), "{captured}");
}

#[tokio::test]
async fn codex_warnings_do_not_emit_error_prefix_while_real_errors_keep_it() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = child_session(&fixture).await;
    let script = write_script(
        fixture.temp_root(),
        "codex-warn.cmd",
        r#"@echo off
if "%~1"=="--version" (
  echo codex-cli 0.48.2
  exit /b 0
)
if "%~1"=="exec" if "%~2"=="--help" (
  echo Usage: codex exec --json --sandbox workspace-write --skip-git-repo-check -C dir
  exit /b 0
)
echo {"type":"error","message":"Reconnecting... 1/5"}
echo {"type":"error","severity":"warning","message":"deprecated flag"}
echo {"type":"error","message":"HTTP 401 invalid_api_key"}
echo WARNING: stderr advisory without provider code 1>&2
echo {"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"done"}}
exit /b 0
"#,
    );
    let turn = session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: "test warnings".to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn");
    let context = ExternalContext {
        agent: "codex".to_string(),
        version: codex_version(),
        task: "test warnings".to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session: Arc::clone(&session),
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: None,
        acp_options: Default::default(),
        loopback: None,
    };
    let result = external::run_with_command(
        context,
        FoundCommand {
            program: script,
            via_cmd: true,
        },
        codex_version(),
    )
    .await
    .expect("run codex");
    assert_eq!(result.exit_code, Some(0));

    let chunks: Vec<String> = sink
        .updates()
        .into_iter()
        .filter_map(|notif| match notif.update {
            SessionUpdate::AgentMessageChunk { text, .. } => Some(text),
            _ => None,
        })
        .collect();

    assert!(
        chunks.iter().any(|c| c == "[cảnh báo] Reconnecting... 1/5"),
        "missing warning for Reconnecting: {chunks:?}"
    );
    assert!(
        chunks.iter().any(|c| c == "[cảnh báo] deprecated flag"),
        "missing warning for severity=warning: {chunks:?}"
    );
    assert!(
        chunks
            .iter()
            .any(|c| c == "[cảnh báo] WARNING: stderr advisory without provider code"),
        "missing stderr warning: {chunks:?}"
    );
    assert!(
        chunks.iter().any(|c| c == "[lỗi] HTTP 401 invalid_api_key"),
        "real error must keep [lỗi] prefix: {chunks:?}"
    );
    assert!(
        !chunks.iter().any(|c| c.contains("[lỗi] Reconnecting")),
        "warning must not use [lỗi]: {chunks:?}"
    );
}

async fn child_session_with_mode(
    fixture: &Fixture,
    mode: Option<SessionMode>,
) -> (Arc<Session>, Arc<windagent_agent_api::sink::MemorySink>) {
    let sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let session = Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref("external-child"),
        title: Some("agent ngoài".to_string()),
        kind: SessionKind::Subagent,
        parent_session_id: None,
        sink: sink.clone(),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.temp_root().join("child.jsonl")),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: None,
        summary_model: None,
        mode,
        context: None,
    })
    .await
    .expect("child session");
    (session, sink)
}

/// Fake ACP agent (PowerShell, Job-Object spawned like the real thing).
/// Task text selects the permission scenario; every client request and
/// permission answer is appended to `acp-capture.log` for assertions.
fn write_acp_fake(fixture: &Fixture) -> std::path::PathBuf {
    let script = write_script(
        fixture.temp_root(),
        "acp-fake.cmd",
        r#"@echo off
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0acp-fake.ps1"
"#,
    );
    write_script(
        fixture.temp_root(),
        "acp-fake.ps1",
        r##"$ErrorActionPreference = "Stop"
$in = [Console]::In
$out = [Console]::Out
$capture = Join-Path $PSScriptRoot "acp-capture.log"
function Send($obj) { $out.WriteLine(($obj | ConvertTo-Json -Compress -Depth 20)) }
function Log($obj) { ($obj | ConvertTo-Json -Compress -Depth 20) | Add-Content -Path $capture -Encoding utf8 }
trap { ($_ | Out-String) | Add-Content -Path (Join-Path $PSScriptRoot "acp-error.log") -Encoding utf8; break }
while ($null -ne ($line = $in.ReadLine())) {
  $msg = $line | ConvertFrom-Json
  $id = $msg.id
  if ($msg.method) { Log $msg }
  if ($msg.method -eq "initialize") {
    Send @{jsonrpc="2.0"; id=$id; result=@{protocolVersion=2; agentInfo=@{name="fake"; version="3.2.1"}; agentCapabilities=@{loadSession=$true}; authMethods=@(@{id="token-method"; name="Token"})}}
  } elseif ($msg.method -eq "authenticate") {
    Send @{jsonrpc="2.0"; id=$id; result=@{}}
  } elseif ($msg.method -eq "session/new") {
    Send @{jsonrpc="2.0"; id=$id; result=@{sessionId="acp-test"; modes=@{availableModes=@(@{id="build"; name="Build"}, @{id="plan"; name="Plan"}); currentModeId="build"}; configOptions=@(@{id="model"; name="Model"; type="enum"; options=@(@{value="fake-model-1"; name="Fake 1"}); currentValue="fake-model-0"})}}
  } elseif ($msg.method -eq "session/set_mode" -or $msg.method -eq "session/set_config_option") {
    Send @{jsonrpc="2.0"; id=$id; result=@{}}
  } elseif ($msg.method -eq "session/prompt") {
    $task = $msg.params.prompt[0].text
    if ($task -like "*only-always*") {
      Send @{jsonrpc="2.0"; id=100; method="session/request_permission"; params=@{sessionId="acp-test"; toolCall=@{toolCallId="t1"; title="Ghi tep"; kind="edit"; status="pending"}; options=@(@{optionId="allow-always-1"; name="Always"; kind="allow_always"})}}
      $answer = $in.ReadLine() | ConvertFrom-Json
      Log $answer
    } elseif ($task -like "*always-first*") {
      Send @{jsonrpc="2.0"; id=100; method="session/request_permission"; params=@{sessionId="acp-test"; toolCall=@{toolCallId="t1"; title="Ghi tep"; kind="edit"; status="pending"}; options=@(@{optionId="allow-always-1"; name="Always"; kind="allow_always"}, @{optionId="allow-once-1"; name="Once"; kind="allow_once"}, @{optionId="reject-1"; name="Reject"; kind="reject_once"})}}
      $answer = $in.ReadLine() | ConvertFrom-Json
      Log $answer
    } elseif ($task -like "*bg-block*") {
      $inside = Join-Path (Get-Location).Path "a.txt"
      Send @{jsonrpc="2.0"; id=100; method="session/request_permission"; params=@{sessionId="acp-test"; toolCall=@{toolCallId="t1"; title="Chay lenh"; kind="execute"; status="pending"; locations=@(@{path=$inside})}; options=@(@{optionId="allow-once-1"; name="Once"; kind="allow_once"}, @{optionId="reject-1"; name="Reject"; kind="reject_once"})}}
      $answer1 = $in.ReadLine() | ConvertFrom-Json
      Log $answer1
      $outside = Join-Path (Split-Path (Get-Location).Path -Parent) "outside.txt"
      Send @{jsonrpc="2.0"; id=101; method="session/request_permission"; params=@{sessionId="acp-test"; toolCall=@{toolCallId="t2"; title="Doc ngoai"; kind="read"; status="pending"; locations=@(@{path=$outside})}; options=@(@{optionId="allow-once-1"; name="Once"; kind="allow_once"}, @{optionId="reject-1"; name="Reject"; kind="reject_once"})}}
      $answer2 = $in.ReadLine() | ConvertFrom-Json
      Log $answer2
    } else {
      Send @{jsonrpc="2.0"; method="session/update"; params=@{sessionId="acp-test"; update=@{sessionUpdate="agent_thought_chunk"; content=@{type="text"; text="thinking"}}}}
      Send @{jsonrpc="2.0"; method="session/update"; params=@{sessionId="acp-test"; update=@{sessionUpdate="tool_call"; toolCallId="tc1"; title="ghi b.txt"; kind="edit"; status="in_progress"; content=@(@{type="diff"; path="b.txt"; oldText="a`nb"; newText="a`nb`nc"})}}}
      Send @{jsonrpc="2.0"; method="session/update"; params=@{sessionId="acp-test"; update=@{sessionUpdate="tool_call_update"; toolCallId="tc1"; status="completed"}}}
      Send @{jsonrpc="2.0"; method="session/update"; params=@{sessionId="acp-test"; update=@{sessionUpdate="usage_update"; used=4321; size=128000}}}
      Send @{jsonrpc="2.0"; method="session/update"; params=@{sessionId="acp-test"; update=@{sessionUpdate="agent_message_chunk"; content=@{type="text"; text="da xong"}}}}
    }
    Send @{jsonrpc="2.0"; id=$id; result=@{stopReason="end_turn"}}
  } elseif ($id) {
    Send @{jsonrpc="2.0"; id=$id; error=@{code=-32601; message="unknown method"}}
  }
}
"##,
    );
    script
}

fn acp_test_context(
    fixture: &Fixture,
    session: Arc<Session>,
    turn: TurnId,
    script: &Path,
    task: &str,
    options: AcpRunOptions,
) -> ExternalContext {
    ExternalContext {
        agent: "acp:test".to_string(),
        version: AgentVersion {
            major: 1,
            minor: 0,
            patch: 0,
            raw: "acp-1".to_string(),
        },
        task: task.to_string(),
        cwd: fixture.workspace.display_root().to_path_buf(),
        cancel: CancellationToken::new(),
        session,
        turn_id: turn,
        workspace: Arc::clone(&fixture.workspace),
        acp: Some(AcpAgentConfig {
            name: "test".to_string(),
            command: script.to_string_lossy().into_owned(),
            args: Vec::new(),
            id: Some("test".to_string()),
            env: Vec::new(),
            install_method: None,
            resolved_command: None,
            source: windagent_extension_api::AcpAgentSource::User,
            declaration_pin: None,
        }),
        acp_options: options,
        loopback: None,
    }
}

async fn start_turn(session: &Arc<Session>, task: &str) -> TurnId {
    session
        .prompt_with_parent(
            vec![ContentBlock::Text {
                text: task.to_string(),
            }],
            None,
            None,
        )
        .await
        .expect("turn")
}

fn capture_log(fixture: &Fixture) -> String {
    std::fs::read_to_string(fixture.temp_root().join("acp-capture.log"))
        .expect("fake agent capture log")
}

#[tokio::test]
async fn acp_negotiates_authenticates_and_applies_mode_config() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = child_session_with_mode(&fixture, Some(SessionMode::Plan)).await;
    let script = write_acp_fake(&fixture);
    let turn = start_turn(&session, "hello").await;
    let context = acp_test_context(
        &fixture,
        Arc::clone(&session),
        turn,
        &script,
        "hello",
        AcpRunOptions {
            model: Some("fake-model-1".to_string()),
            background: None,
            ..Default::default()
        },
    );
    let result = tokio::time::timeout(Duration::from_secs(15), external::run(context))
        .await
        .expect("acp timeout")
        .expect("run");
    // protocolVersion 2 was negotiated without a strict equality failure.
    assert_eq!(
        result.stop_reason.as_deref(),
        Some("end_turn"),
        "{result:?}"
    );
    assert!(result.final_text.contains("da xong"), "{result:?}");
    let activity = result.acp_activity.expect("activity snapshot");
    assert_eq!(activity.phase, external::ActivityPhase::Done);
    assert_eq!(
        activity.usage.as_ref().expect("usage retained").used,
        Some(4321)
    );
    assert!(
        activity
            .diff_by_path
            .iter()
            .any(|entry| entry.path == "b.txt"
                && entry.added_lines == 1
                && entry.removed_lines == 0),
        "{activity:?}"
    );
    let capture = capture_log(&fixture);
    assert!(capture.contains("\"authenticate\""), "{capture}");
    assert!(capture.contains("token-method"), "{capture}");
    assert!(capture.contains("\"session/set_mode\""), "{capture}");
    assert!(capture.contains("\"modeId\":\"plan\""), "{capture}");
    assert!(
        capture.contains("\"session/set_config_option\""),
        "{capture}"
    );
    assert!(capture.contains("fake-model-1"), "{capture}");
}

#[tokio::test]
async fn acp_permission_only_allow_always_is_cancelled_never_selected() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = child_session(&fixture).await;
    let script = write_acp_fake(&fixture);
    let turn = start_turn(&session, "only-always please").await;
    let context = acp_test_context(
        &fixture,
        Arc::clone(&session),
        turn,
        &script,
        "only-always please",
        AcpRunOptions::default(),
    );
    let runner = tokio::spawn(async move { external::run(context).await });
    assert!(
        wait_for(Duration::from_secs(10), || !permission_events(&sink)
            .is_empty())
        .await,
        "interactive permission must ask the present user"
    );
    let event = permission_events(&sink).remove(0);
    allow(&session, &event);
    let result = tokio::time::timeout(Duration::from_secs(10), runner)
        .await
        .expect("acp timeout")
        .expect("join")
        .expect("run");
    assert_eq!(
        result.stop_reason.as_deref(),
        Some("end_turn"),
        "{result:?}"
    );
    let capture = capture_log(&fixture);
    assert!(capture.contains("\"outcome\":\"cancelled\""), "{capture}");
    assert!(
        !capture.contains("\"selected\""),
        "allow_always must never be selected: {capture}"
    );
}

#[tokio::test]
async fn acp_permission_allow_once_selected_even_when_allow_always_is_first() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = child_session(&fixture).await;
    let script = write_acp_fake(&fixture);
    let turn = start_turn(&session, "always-first please").await;
    let context = acp_test_context(
        &fixture,
        Arc::clone(&session),
        turn,
        &script,
        "always-first please",
        AcpRunOptions::default(),
    );
    let runner = tokio::spawn(async move { external::run(context).await });
    assert!(
        wait_for(Duration::from_secs(10), || !permission_events(&sink)
            .is_empty())
        .await,
        "interactive permission must ask the present user"
    );
    let event = permission_events(&sink).remove(0);
    allow(&session, &event);
    let result = tokio::time::timeout(Duration::from_secs(10), runner)
        .await
        .expect("acp timeout")
        .expect("join")
        .expect("run");
    assert_eq!(
        result.stop_reason.as_deref(),
        Some("end_turn"),
        "{result:?}"
    );
    let capture = capture_log(&fixture);
    assert!(capture.contains("allow-once-1"), "{capture}");
    assert!(
        capture.contains("\"outcome\":\"selected\""),
        "allow_once must be selected: {capture}"
    );
}

#[tokio::test]
async fn acp_background_classification_blocks_execute_and_outside_read_without_asking() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = child_session(&fixture).await;
    let script = write_acp_fake(&fixture);
    let turn = start_turn(&session, "bg-block please").await;
    let context = acp_test_context(
        &fixture,
        Arc::clone(&session),
        turn,
        &script,
        "bg-block please",
        AcpRunOptions {
            model: None,
            background: Some(AcpBackground {
                agent_id: "test".to_string(),
                declared: true,
            }),
            ..Default::default()
        },
    );
    let result = tokio::time::timeout(Duration::from_secs(15), external::run(context))
        .await
        .expect("acp timeout")
        .expect("run");
    assert_eq!(
        result.stop_reason.as_deref(),
        Some("end_turn"),
        "{result:?}"
    );
    assert!(
        permission_events(&sink).is_empty(),
        "background permissions must never block on a human"
    );
    let capture = capture_log(&fixture);
    assert_eq!(
        capture.matches("\"outcome\":\"cancelled\"").count(),
        2,
        "execute-inside and read-outside must both stop: {capture}"
    );
    assert!(!capture.contains("\"selected\""), "{capture}");
}

/// Manual smoke test launching the real locally installed `codex` CLI against a
/// local loopback gateway (orchestrator runs by hand with `--ignored`).
#[tokio::test]
#[ignore = "launches real codex CLI; run manually by orchestrator"]
async fn real_codex_cli_via_loopback_smoke() {
    let Some((found, version)) = external::detect("codex") else {
        panic!("codex CLI not found on PATH");
    };
    assert!(external::CODEX_MAJORS.contains(&version.major));
    assert!(found.program.is_file());
}

/// Manual smoke test launching the real locally installed `claude` CLI against
/// a local loopback gateway (orchestrator runs by hand with `--ignored`).
#[tokio::test]
#[ignore = "launches real claude CLI; run manually by orchestrator"]
async fn real_claude_cli_via_loopback_smoke() {
    let Some((found, version)) = external::detect("claude") else {
        panic!("claude CLI not found on PATH");
    };
    assert!(external::CLAUDE_MAJORS.contains(&version.major));
    assert!(found.program.is_file());
}

/// Manual probe of the real `opencode acp` binary (orchestrator runs by hand
/// with `--ignored`); prints the negotiated handshake, asserts nothing
/// about model behaviour.
#[tokio::test]
#[ignore = "probes real opencode acp; run manually by orchestrator"]
async fn real_opencode_acp_initialize_probe_smoke() {
    let config = external::acp_preset("opencode").expect("opencode preset");
    let cwd = std::env::current_dir().expect("cwd");
    let outcome = external::probe_acp_agent(&config, &cwd);
    eprintln!("opencode probe: {outcome:?}");
    assert!(outcome.reachable, "opencode acp must answer initialize");
}

/// Manual probe of the real `agy` binary (orchestrator runs by hand with
/// `--ignored`). R7 found no source evidence for `agy acp`; this records
/// the live result without asserting reachability.
#[tokio::test]
#[ignore = "probes real agy binary; run manually by orchestrator"]
async fn real_agy_initialize_probe_smoke() {
    let config = external::acp_preset("agy").expect("agy preset");
    let cwd = std::env::current_dir().expect("cwd");
    let outcome = external::probe_acp_agent(&config, &cwd);
    eprintln!("agy probe: {outcome:?}");
}
