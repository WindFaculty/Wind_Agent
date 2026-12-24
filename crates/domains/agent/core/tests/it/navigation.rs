//! P2.3 navigation suite: cửa sổ đọc có cấu trúc, trần đầu ra và tìm ký hiệu.

use windagent_agent_testkit as common;

use std::path::Path;
use std::sync::Arc;
use windagent_toolset::BuiltinTools as _;

use common::*;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent::session::Session;
use windagent_agent_api::lsp::{LspRequest, LspService};
use windagent_agent_api::tool::{ToolContext, ToolOutcome, ToolRegistry};
use windagent_types::{ToolCallId, TurnId};
use windagent_workspace_api::Workspace;

async fn run_tool(
    fixture: &Fixture,
    session: &Arc<Session>,
    name: &str,
    args: Value,
) -> ToolOutcome {
    let registry = ToolRegistry::m1();
    let tool = registry.get(name).expect("tool registered");
    let ctx = ToolContext {
        session: session.clone(),
        workspace: Arc::clone(&fixture.workspace),
        turn_id: TurnId::from("turn-nav"),
        tool_call_id: ToolCallId::from("call-nav"),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: None,
    };
    tool.execute(&ctx, args).await
}

#[tokio::test]
async fn read_file_outline_lists_definitions_only() {
    let fixture = fixture(&[(
        "src/sample.rs",
        "pub fn alpha() -> i32 {\n    beta();\n    1\n}\nfn beta() {\n    println!(\"hidden body call\");\n}\nstruct Widget;\nimpl Widget {\n    fn method_one(&self) {}\n}\n",
    )]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "read_file",
        json!({"path": "src/sample.rs", "mode": "outline"}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome
            .text
            .contains("[signatures only - read_file a range for body text]"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.contains("1: pub fn alpha"), "{}", outcome.text);
    assert!(outcome.text.contains("5: fn beta"), "{}", outcome.text);
    assert!(
        outcome.text.contains("8: struct Widget;"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("10: fn method_one"),
        "{}",
        outcome.text
    );
    assert!(
        !outcome.text.contains("hidden body call"),
        "{}",
        outcome.text
    );
    assert!(!outcome.text.contains("beta();"), "{}", outcome.text);
}

#[tokio::test]
async fn read_file_block_returns_enclosing_function() {
    let fixture = fixture(&[(
        "src/sample.rs",
        "pub fn alpha() -> i32 {\n    let value = beta();\n    value + 1\n}\nfn beta() {\n    2\n}\n",
    )]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "read_file",
        json!({"path": "src/sample.rs", "mode": "block", "anchor_line": 3}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.starts_with("[block lines 1-4 of 7]\n"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("let value = beta();"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.contains("value + 1"), "{}", outcome.text);
    assert!(outcome.text.contains("\n}\n"), "{}", outcome.text);
    assert!(!outcome.text.contains("fn beta() {"), "{}", outcome.text);
}

#[tokio::test]
async fn read_file_slice_truncation_names_next_start_line() {
    let content: String = (1..=3000).map(|i| format!("line{i:04}\n")).collect();
    let fixture = fixture(&[("big.txt", content.as_str())]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(&fixture, &session, "read_file", json!({"path": "big.txt"})).await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("hiển thị dòng 1-2000/3000"),
        "slice note: {}",
        outcome
            .text
            .lines()
            .rev()
            .find(|line| line.contains("đã cắt"))
            .unwrap_or("(no note)")
    );
    assert!(outcome.text.contains("start_line=2001"), "{}", outcome.text);
    assert!(outcome.text.contains("line2000"), "{}", outcome.text);
    assert!(!outcome.text.contains("line3000"), "{}", outcome.text);

    // Tương thích ngược: caller cũ truyền start_line/max_lines như trước.
    let windowed = run_tool(
        &fixture,
        &session,
        "read_file",
        json!({"path": "big.txt", "start_line": 2, "max_lines": 1}),
    )
    .await;
    assert!(!windowed.is_error, "{}", windowed.text);
    assert!(windowed.text.starts_with("line0002\n"), "{}", windowed.text);
    assert!(windowed.text.contains("start_line=3"), "{}", windowed.text);
}

#[tokio::test]
async fn read_file_clips_minified_line() {
    let content = format!("{}\nsecond\n", "x".repeat(10_000));
    let fixture = fixture(&[("mini.txt", content.as_str())]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(&fixture, &session, "read_file", json!({"path": "mini.txt"})).await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("10000 ký tự, đã cắt"),
        "{}",
        &outcome.text[..outcome.text.len().min(200)]
    );
    assert!(
        outcome.text.len() <= 96 * 1024,
        "len={}",
        outcome.text.len()
    );
    assert!(!outcome.text.contains(&"x".repeat(3_000)));
    assert!(outcome.text.contains("second"), "{}", outcome.text);
}

#[tokio::test]
async fn read_many_caps_total_and_lists_omitted() {
    let paths: Vec<String> = (1..=20).map(|i| format!("f{i:02}.txt")).collect();
    let contents: Vec<String> = (1..=20)
        .map(|i| format!("CONTENT{i:02} {}\n", "x".repeat(10_000)))
        .collect();
    let files: Vec<(&str, &str)> = paths
        .iter()
        .zip(contents.iter())
        .map(|(path, content)| (path.as_str(), content.as_str()))
        .collect();
    let fixture = fixture(&files);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "read_many",
        json!({"paths": paths.clone()}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.len() <= 64 * 1024,
        "len={}",
        outcome.text.len()
    );
    assert!(
        outcome.text.contains("CONTENT01"),
        "{}",
        &outcome.text[..200]
    );
    assert!(!outcome.text.contains("CONTENT20"), "{}", outcome.text);
    let omitted = outcome
        .text
        .split("chưa đọc:")
        .nth(1)
        .expect("omitted list");
    assert!(omitted.contains("f20.txt"), "{omitted}");
    assert!(omitted.contains("read_file"), "{omitted}");
}

#[tokio::test]
async fn grep_summarizes_broad_search() {
    let a_content: String = (1..=120).map(|i| format!("needle a{i}\n")).collect();
    let b_content: String = (1..=80).map(|i| format!("needle b{i}\n")).collect();
    let fixture = fixture(&[("a.txt", a_content.as_str()), ("b.txt", b_content.as_str())]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "grep",
        json!({"pattern": "needle", "max_results": 500}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("a.txt: 120"), "{}", outcome.text);
    assert!(outcome.text.contains("b.txt: 80"), "{}", outcome.text);
    assert!(
        outcome.text.contains("quá nhiều kết quả"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.lines().count() < 20,
        "broad grep must collapse, got {} lines:\n{}",
        outcome.text.lines().count(),
        outcome.text
    );
    assert!(!outcome.text.contains(": needle"), "{}", outcome.text);
}

#[tokio::test]
async fn grep_auto_context_for_single_match() {
    let content: String = (1..=100)
        .map(|i| {
            if i == 50 {
                "special_needle\n".to_string()
            } else {
                format!("line{i}\n")
            }
        })
        .collect();
    let fixture = fixture(&[("src/a.rs", content.as_str())]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "grep",
        json!({"pattern": "special_needle"}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("== src/a.rs =="), "{}", outcome.text);
    assert!(
        outcome.text.contains("> 50: special_needle"),
        "{}",
        outcome.text
    );
    // Một kết quả khớp duy nhất được tự động kèm 40 dòng ngữ cảnh.
    assert!(outcome.text.contains("10: line10"), "{}", outcome.text);
    assert!(outcome.text.contains("90: line90"), "{}", outcome.text);
}

#[tokio::test]
async fn list_dir_shows_line_counts() {
    let fixture = fixture(&[("a.txt", "one\ntwo\nthree\n"), ("b.txt", "only\n")]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(&fixture, &session, "list_dir", json!({})).await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("a.txt (3 lines)"), "{}", outcome.text);
    assert!(outcome.text.contains("b.txt (1 lines)"), "{}", outcome.text);

    let uncounted = run_tool(&fixture, &session, "list_dir", json!({"counts": false})).await;
    assert!(!uncounted.is_error, "{}", uncounted.text);
    assert!(uncounted.text.contains("a.txt\n"), "{}", uncounted.text);
    assert!(!uncounted.text.contains("(3 lines)"), "{}", uncounted.text);
}

#[tokio::test]
async fn list_dir_shows_self_ignored_scratch_files_only_when_asked_for_them() {
    let fixture = fixture(&[
        (".gitignore", "target/\n"),
        ("target/out.txt", "x\n"),
        (".windagent/tmp/.gitignore", "*\n"),
        (".windagent/tmp/gen.py", "pass\n"),
        (".windagent/tmp/sub/brute.py", "pass\n"),
        ("a.txt", "one\n"),
    ]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let scratch = run_tool(
        &fixture,
        &session,
        "list_dir",
        json!({"path": ".windagent/tmp", "depth": 2}),
    )
    .await;
    assert!(!scratch.is_error, "{}", scratch.text);
    for expected in [".windagent/tmp/gen.py", ".windagent/tmp/sub/brute.py"] {
        assert!(scratch.text.contains(expected), "{}", scratch.text);
    }

    let root = run_tool(&fixture, &session, "list_dir", json!({"depth": 3})).await;
    assert!(root.text.contains("a.txt"), "{}", root.text);
    assert!(!root.text.contains("out.txt"), "{}", root.text);
    assert!(!root.text.contains("gen.py"), "{}", root.text);
}

#[tokio::test]
async fn search_symbol_finds_all_definition_sites() {
    let fixture = fixture(&[
        (
            "src/a.rs",
            "pub struct Alpha;\nimpl Alpha {\n    fn process(&self) {}\n}\nstruct Beta;\nimpl Beta {\n    fn process(&self) {}\n}\nfn process() {}\n",
        ),
        ("src/b.rs", "pub fn process() {}\n"),
    ]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "search_symbol",
        json!({"name": "process"}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    // Ba định nghĩa cùng tên trong các khối impl khác nhau, cộng hàm tự do.
    assert!(
        outcome.text.contains("src/a.rs:3 process"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("src/a.rs:7 process"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("src/a.rs:9 process"),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains("src/b.rs:1 process"),
        "{}",
        outcome.text
    );
    assert_eq!(outcome.text.lines().count(), 4, "{}", outcome.text);

    // `path` thu hẹp kết quả.
    let scoped = run_tool(
        &fixture,
        &session,
        "search_symbol",
        json!({"name": "process", "path": "src/b.rs"}),
    )
    .await;
    assert!(!scoped.is_error, "{}", scoped.text);
    assert!(
        scoped.text.contains("src/b.rs:1 process"),
        "{}",
        scoped.text
    );
    assert!(!scoped.text.contains("src/a.rs"), "{}", scoped.text);
}

#[tokio::test]
async fn search_symbol_distinguishes_defs_from_uses() {
    let fixture = fixture(&[(
        "src/a.rs",
        "fn target() {}\nfn caller() {\n    target();\n    let value = target();\n}\n",
    )]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "search_symbol",
        json!({"name": "target"}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("src/a.rs:1 target"),
        "{}",
        outcome.text
    );
    assert!(!outcome.text.contains("src/a.rs:3"), "{}", outcome.text);
    assert!(!outcome.text.contains("let value"), "{}", outcome.text);
    assert_eq!(outcome.text.lines().count(), 1, "{}", outcome.text);
}

struct FakeLsp;

impl LspService for FakeLsp {
    fn request<'a>(
        &'a self,
        workspace: &'a dyn Workspace,
        request: LspRequest,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            assert_eq!(request.method, "textDocument/references");
            let uri_a = windagent_agent_api::lsp::file_uri(&workspace.root().join("src/a.rs"))?;
            let uri_b = windagent_agent_api::lsp::file_uri(&workspace.root().join("src/b.rs"))?;
            Ok(json!([
                {"uri": uri_a, "range": {"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 10}}},
                {"uri": uri_a, "range": {"start": {"line": 1, "character": 16}, "end": {"line": 1, "character": 19}}},
                {"uri": uri_b, "range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}}},
            ]))
        })
    }

    fn diagnostics<'a>(
        &'a self,
        _workspace: &'a dyn Workspace,
        _path: &'a Path,
        _text: String,
    ) -> BoxFuture<'a, Result<Vec<lsp_types::Diagnostic>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn close_document<'a>(
        &'a self,
        _workspace: &'a dyn Workspace,
        _path: &'a Path,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn sync_existing<'a>(
        &'a self,
        _workspace: &'a dyn Workspace,
        _path: &'a Path,
        _text: String,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn attach_diagnostics(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn search_symbol_references_with_fake_lsp() {
    let fixture = fixture(&[
        ("src/a.rs", "pub fn foo() {}\nfn caller() { foo(); }\n"),
        ("src/b.rs", "pub fn foo() {}\n"),
    ]);
    let (session, _) = new_session(&fixture, "mock-1").await;
    session.set_lsp_service(Arc::new(FakeLsp));

    let outcome = run_tool(
        &fixture,
        &session,
        "search_symbol",
        json!({"name": "foo", "kind": "references", "path": "src/a.rs", "line": 1, "character": 8}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        !outcome.text.contains("[fallback: no LSP]"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.contains("a.rs:1:8"), "{}", outcome.text);
    assert!(outcome.text.contains("a.rs:2:17"), "{}", outcome.text);
    assert!(outcome.text.contains("b.rs:1:4"), "{}", outcome.text);
}

#[tokio::test]
async fn search_symbol_fallback_is_labelled() {
    let fixture = fixture(&[(
        "src/a.rs",
        "fn target() {}\nfn caller() {\n    target();\n}\n",
    )]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "search_symbol",
        json!({"name": "target", "kind": "references"}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("[fallback: no LSP]"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.contains("def target"), "{}", outcome.text);
    assert!(outcome.text.contains("use target"), "{}", outcome.text);
    assert!(outcome.text.contains("src/a.rs:3"), "{}", outcome.text);
}

#[tokio::test]
async fn search_symbol_collapses_large_files() {
    let mut content = String::from("fn dup() {}\n");
    for i in 0..10 {
        content.push_str(&format!("fn user{i}() {{ dup(); }}\n"));
    }
    let fixture = fixture(&[("src/big.rs", content.as_str())]);
    let (session, _) = new_session(&fixture, "mock-1").await;

    let outcome = run_tool(
        &fixture,
        &session,
        "search_symbol",
        json!({"name": "dup", "kind": "references", "max_results": 50}),
    )
    .await;

    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("def dup"), "{}", outcome.text);
    assert!(
        outcome.text.contains("... (8 more in src/big.rs)"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.len() <= 8 * 1024, "len={}", outcome.text.len());
    assert!(outcome.text.lines().count() < 11, "{}", outcome.text);
}
