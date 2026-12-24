//! P2.4 edit guardrails: numbered diff echo, enriched str_replace errors,
//! omission-placeholder rejection, removal warning, and pre-commit LSP
//! diagnostics (`block` in autonomous, `warn`/`off` when configured).

use windagent_agent_testkit as common;

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent::session::{Session, SessionParams};
use windagent_agent_api::lsp::LspService;
use windagent_agent_api::sink::MemorySink;
use windagent_agent_api::sink::MemoryWorkspaceSink;
use windagent_agent_api::tool::ToolContext;
use windagent_agent_api::tool::ToolOutcome;
use windagent_session_api::SessionMode;
use windagent_types::{ToolCallId, TurnId};

use common::{Fixture, fixture, model_ref, services};

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const EDIT_NEW_ERRORS_ENV: &str = "WINDAGENT_EDIT_NEW_ERRORS";

struct EnvGuard {
    previous: Option<OsString>,
}

impl EnvGuard {
    fn set(value: &str) -> Self {
        let previous = std::env::var_os(EDIT_NEW_ERRORS_ENV);
        // SAFETY: `ENV_LOCK` serialises every test in this binary that
        // touches the variable, and the guard restores it on drop.
        unsafe { std::env::set_var(EDIT_NEW_ERRORS_ENV, value) };
        Self { previous }
    }

    fn unset() -> Self {
        let previous = std::env::var_os(EDIT_NEW_ERRORS_ENV);
        // SAFETY: see `set`.
        unsafe { std::env::remove_var(EDIT_NEW_ERRORS_ENV) };
        Self { previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: see `set`.
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var(EDIT_NEW_ERRORS_ENV, value),
                None => std::env::remove_var(EDIT_NEW_ERRORS_ENV),
            }
        }
    }
}

async fn session_with_mode(fixture: &Fixture, mode: Option<SessionMode>) -> Arc<Session> {
    let sink = Arc::new(MemorySink::new());
    Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref("mock-1"),
        title: Some("edit guardrails".to_string()),
        kind: windagent_session_api::log::SessionKind::Main,
        parent_session_id: None,
        sink,
        workspace_sink: Arc::new(MemoryWorkspaceSink::new()),
        log_path: Some(fixture.log_path.clone()),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: None,
        summary_model: None,
        mode,
        context: None,
    })
    .await
    .expect("create session")
}

fn tool_context(session: &Arc<Session>) -> ToolContext {
    ToolContext {
        session: session.clone(),
        workspace: session.workspace().clone(),
        turn_id: TurnId::from("edit-guardrails-turn"),
        tool_call_id: ToolCallId::from("edit-guardrails-call"),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: None,
    }
}

async fn run_tool(session: &Arc<Session>, name: &str, args: Value) -> ToolOutcome {
    let tool = session
        .tool(name)
        .expect("tool lookup")
        .unwrap_or_else(|| panic!("{name} registered"));
    tool.execute(&tool_context(session), args).await
}

async fn read_ok(session: &Arc<Session>, path: &str) {
    let outcome = run_tool(session, "read_file", json!({"path": path})).await;
    assert!(!outcome.is_error, "read_file {path}: {}", outcome.text);
}

fn disk(fixture: &Fixture, path: &str) -> String {
    std::fs::read_to_string(fixture.workspace.root().join(Path::new(path)))
        .expect("read file on disk")
}

/// Fake LSP: any proposed/file text containing `BAD` has one error.
struct MarkerLsp;

impl LspService for MarkerLsp {
    fn request<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        _request: windagent_agent_api::lsp::LspRequest,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async { Ok(Value::Null) })
    }

    fn diagnostics<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        _path: &'a Path,
        text: String,
    ) -> BoxFuture<'a, Result<Vec<lsp_types::Diagnostic>, String>> {
        Box::pin(async move {
            if text.contains("BAD") {
                Ok(vec![lsp_types::Diagnostic {
                    range: lsp_types::Range {
                        start: lsp_types::Position {
                            line: 0,
                            character: 0,
                        },
                        end: lsp_types::Position {
                            line: 0,
                            character: 3,
                        },
                    },
                    severity: Some(lsp_types::DiagnosticSeverity::ERROR),
                    code: None,
                    code_description: None,
                    source: Some("fake".to_string()),
                    message: "bad marker introduced".to_string(),
                    related_information: None,
                    tags: None,
                    data: None,
                }])
            } else {
                Ok(Vec::new())
            }
        })
    }

    fn close_document<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        _path: &'a Path,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn sync_existing<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        _path: &'a Path,
        _text: String,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn attach_diagnostics(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn edit_success_returns_numbered_diff() {
    let fixture = fixture(&[("src.txt", "one\ntwo\nthree\nfour\nfive\n")]);
    let (session, _sink) = common::new_session(&fixture, "mock-1").await;
    read_ok(&session, "src.txt").await;

    let outcome = run_tool(
        &session,
        "edit",
        json!({"path": "src.txt", "old_string": "two", "new_string": "TWO\n2b"}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("- src.txt (update): +2 -1"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("@@ -2,1 +2,2 @@ (src.txt)"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.contains("TWO"), "{}", outcome.text);
    assert!(
        outcome.text.contains("Review the diff above"),
        "{}",
        outcome.text
    );
    assert!(
        !outcome.text.contains("Warning: this edit removed"),
        "{}",
        outcome.text
    );
    assert_eq!(
        disk(&fixture, "src.txt"),
        "one\nTWO\n2b\nthree\nfour\nfive\n"
    );
}

#[tokio::test]
async fn edit_multi_match_lists_lines() {
    let fixture = fixture(&[("a.txt", "alpha\nrepeat\nbeta\nrepeat\ngamma\n")]);
    let (session, _sink) = common::new_session(&fixture, "mock-1").await;
    read_ok(&session, "a.txt").await;

    let outcome = run_tool(
        &session,
        "edit",
        json!({"path": "a.txt", "old_string": "repeat", "new_string": "changed"}),
    )
    .await;

    assert!(outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("occurs 2 times at lines 2, 4"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("replace_all: true"),
        "{}",
        outcome.text
    );
    assert_eq!(
        disk(&fixture, "a.txt"),
        "alpha\nrepeat\nbeta\nrepeat\ngamma\n"
    );
}

#[tokio::test]
async fn edit_not_found_shows_closest_lines() {
    let fixture = fixture(&[("a.txt", "fn a() {\n    let x = 1;\n    check(x);\n}\n")]);
    let (session, _sink) = common::new_session(&fixture, "mock-1").await;
    read_ok(&session, "a.txt").await;

    let outcome = run_tool(
        &session,
        "edit",
        json!({
            "path": "a.txt",
            "old_string": "  let x = 1;\n  check(x);",
            "new_string": "  let x = 2;",
        }),
    )
    .await;

    assert!(outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("let x = 1;"), "{}", outcome.text);
    assert!(outcome.text.contains("check(x);"), "{}", outcome.text);
    assert!(
        outcome.text.contains("differs only in leading whitespace"),
        "{}",
        outcome.text
    );
    assert_eq!(
        disk(&fixture, "a.txt"),
        "fn a() {\n    let x = 1;\n    check(x);\n}\n"
    );
}

#[tokio::test]
async fn edit_rejects_omission_placeholders() {
    let fixture = fixture(&[("a.txt", "one\ntwo\nthree\n"), ("b.txt", "seed\n")]);
    let (session, _sink) = common::new_session(&fixture, "mock-1").await;
    read_ok(&session, "a.txt").await;
    read_ok(&session, "b.txt").await;

    let edit = run_tool(
        &session,
        "edit",
        json!({
            "path": "a.txt",
            "old_string": "two",
            "new_string": "fn a() {}\n// ... existing code ...",
        }),
    )
    .await;
    assert!(edit.is_error, "{}", edit.text);
    assert!(edit.text.contains("omission placeholder"), "{}", edit.text);
    assert!(
        edit.text.contains("exact literal replacement"),
        "{}",
        edit.text
    );
    assert_eq!(disk(&fixture, "a.txt"), "one\ntwo\nthree\n");

    let write = run_tool(
        &session,
        "write_file",
        json!({"path": "new.txt", "content": "// ... existing code ...\nrest\n"}),
    )
    .await;
    assert!(write.is_error, "{}", write.text);
    assert!(
        write.text.contains("omission placeholder"),
        "{}",
        write.text
    );
    assert!(!fixture.workspace.root().join("new.txt").exists());

    let patch = run_tool(
        &session,
        "apply_patch",
        json!({"patch": "*** Begin Patch\n*** Update File: b.txt\n@@\n-seed\n+// ... existing code ...\n*** End Patch\n"}),
    )
    .await;
    assert!(patch.is_error, "{}", patch.text);
    assert!(
        patch.text.contains("omission placeholder"),
        "{}",
        patch.text
    );
    assert_eq!(disk(&fixture, "b.txt"), "seed\n");
}

#[tokio::test]
async fn edit_blocks_new_lsp_errors_without_writing() {
    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::unset();
    let fixture = fixture(&[("a.ts", "good\n")]);
    let session = session_with_mode(&fixture, Some(SessionMode::Autonomous)).await;
    session.set_lsp_service(Arc::new(MarkerLsp));
    read_ok(&session, "a.ts").await;

    let outcome = run_tool(
        &session,
        "edit",
        json!({"path": "a.ts", "old_string": "good", "new_string": "BAD"}),
    )
    .await;

    assert!(outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("Edit not applied"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("1 new LSP error(s)"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("bad marker introduced"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("Fix the root cause"),
        "{}",
        outcome.text
    );
    assert_eq!(disk(&fixture, "a.ts"), "good\n");
    assert!(fixture.engine.changesets().is_empty());
}

#[tokio::test]
async fn edit_warns_new_lsp_errors_when_configured() {
    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::set("warn");
    let fixture = fixture(&[("a.ts", "good\n")]);
    // Autonomous mặc định là `block`; env `warn` thắng.
    let session = session_with_mode(&fixture, Some(SessionMode::Autonomous)).await;
    session.set_lsp_service(Arc::new(MarkerLsp));
    read_ok(&session, "a.ts").await;

    let outcome = run_tool(
        &session,
        "edit",
        json!({"path": "a.ts", "old_string": "good", "new_string": "BAD"}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("New LSP errors:"), "{}", outcome.text);
    assert!(
        outcome.text.contains("bad marker introduced"),
        "{}",
        outcome.text
    );
    assert_eq!(disk(&fixture, "a.ts"), "BAD\n");
}

#[tokio::test]
async fn edit_skips_lsp_check_when_configured_off() {
    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::set("off");
    let fixture = fixture(&[("a.ts", "good\n")]);
    let session = session_with_mode(&fixture, Some(SessionMode::Autonomous)).await;
    session.set_lsp_service(Arc::new(MarkerLsp));
    read_ok(&session, "a.ts").await;

    let outcome = run_tool(
        &session,
        "edit",
        json!({"path": "a.ts", "old_string": "good", "new_string": "BAD"}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        !outcome.text.contains("New LSP errors:"),
        "{}",
        outcome.text
    );
    assert_eq!(disk(&fixture, "a.ts"), "BAD\n");
}

#[tokio::test]
async fn edit_large_deletion_warns() {
    let content: String = (1..=10).map(|i| format!("l{i}\n")).collect();
    let fixture = fixture(&[("a.txt", &content)]);
    let (session, _sink) = common::new_session(&fixture, "mock-1").await;
    read_ok(&session, "a.txt").await;

    let outcome = run_tool(
        &session,
        "edit",
        json!({
            "path": "a.txt",
            "old_string": "l2\nl3\nl4\nl5",
            "new_string": "l2-new",
        }),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome
            .text
            .contains("Warning: this edit removed 40% of a.txt"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.contains("smaller edit"), "{}", outcome.text);
    assert_eq!(disk(&fixture, "a.txt"), "l1\nl2-new\nl6\nl7\nl8\nl9\nl10\n");
}

#[tokio::test]
async fn edit_diff_respects_line_cap() {
    let old_block: String = (1..=80).map(|i| format!("old-{i}\n")).collect();
    let content = format!("head\n{old_block}tail\n");
    let fixture = fixture(&[("big.txt", &content)]);
    let (session, _sink) = common::new_session(&fixture, "mock-1").await;
    read_ok(&session, "big.txt").await;

    let new_block: String = (1..=80)
        .map(|i| format!("new-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let outcome = run_tool(
        &session,
        "edit",
        json!({
            "path": "big.txt",
            "old_string": old_block.trim_end_matches('\n'),
            "new_string": new_block,
        }),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("@@"), "{}", outcome.text);
    assert!(outcome.text.contains("[diff truncated"), "{}", outcome.text);
    // 60 diff lines + header lines + truncation/review notes.
    assert!(
        outcome.text.lines().count() <= 70,
        "lines={} text:\n{}",
        outcome.text.lines().count(),
        outcome.text
    );
}
