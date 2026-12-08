mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use tokio_util::sync::CancellationToken;
use windagent_agent::external::{self, AgentVersion, ExternalContext, FoundCommand};
use windagent_agent::{Session, SessionParams};
use windagent_protocol::v3::{
    AcpAgentConfig, ContentBlock, PermissionDecision, RequestId, SessionUpdate,
};
use windagent_store::SessionKind;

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

async fn child_session(fixture: &Fixture) -> (Arc<Session>, Arc<windagent_agent::MemorySink>) {
    let sink = Arc::new(windagent_agent::MemorySink::new());
    let session = Session::create(SessionParams {
        workspace: fixture.workspace.clone(),
        model_ref: model_ref("external-child"),
        title: Some("agent ngoài".to_string()),
        kind: SessionKind::Subagent,
        parent_session_id: None,
        sink: sink.clone(),
        workspace_sink: Arc::new(windagent_agent::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.temp_root().join("child.jsonl")),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: None,
        summary_model: None,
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
  echo Usage: codex exec --json --sandbox workspace-write -C dir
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
  echo Usage: codex exec --json --sandbox workspace-write -C dir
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
            kind: windagent_protocol::v3::ToolKind::Exec,
            ..
        }
    )));
    assert!(updates.iter().any(|notification| matches!(
        &notification.update,
        SessionUpdate::ToolCall {
            kind: windagent_protocol::v3::ToolKind::Edit,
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
            status: windagent_protocol::v3::ToolStatus::Completed,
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
  echo --json --sandbox -C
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
        }),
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
    let changesets = fixture.workspace.changesets();
    assert!(changesets.iter().any(|stored| {
        stored.changeset.source == windagent_protocol::v3::ChangeSource::ExternalAgent
            && stored
                .changeset
                .ops
                .iter()
                .any(|op| op.path.to_string_lossy().contains("acp.txt"))
    }));
}
