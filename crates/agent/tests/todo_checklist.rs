//! M4 P4.2: canonical `todo_write` rows — autonomous hard rejects (nothing
//! updated, every problem listed with its fix), soft reports that still
//! persist, legacy interactive payloads unchanged, and rich rows surviving
//! into pinned state.

mod common;

use std::sync::Arc;

use common::*;
use serde_json::{Value, json};
use windagent_agent::Item;
use windagent_agent::context;
use windagent_gateway::{FinishReason, GatewayError, ModelEvent};
use windagent_protocol::v3::{ContentBlock, ModeSource, SessionMode, SessionUpdate, TurnState};

fn prompt(task: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: task.to_string(),
    }]
}

fn one_call(id: &str, name: &str, args: Value) -> Vec<Result<ModelEvent, GatewayError>> {
    vec![
        Ok(ModelEvent::ToolCallStart {
            index: 0,
            id: id.to_string(),
            name: name.to_string(),
        }),
        Ok(ModelEvent::ToolCallArgsDelta {
            index: 0,
            delta: args.to_string(),
        }),
        Ok(ModelEvent::Finish {
            reason: FinishReason::ToolCalls,
        }),
    ]
}

async fn autonomous_session(fixture: &Fixture) -> Arc<windagent_agent::Session> {
    let (session, _sink) = new_session(fixture, "mock-1").await;
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("set autonomous mode");
    session.set_finish_gate(false);
    session
}

/// Chạy một lời gọi `todo_write` rồi để model trả lời text trần (turn phải
/// hoàn thành dù tool lỗi — lỗi là tool result, không phải lỗi turn).
async fn run_todo(
    session: &Arc<windagent_agent::Session>,
    task: &str,
    items: Value,
) -> (String, bool) {
    let gateway = ScriptedGateway::new();
    gateway.push(one_call("todo-1", "todo_write", json!({"items": items})));
    // Từ P4.3, todo được chấp nhận (còn hàng mở) thì bare text đi qua submit
    // nudge + các trần bounce của finish pipeline trước khi hoàn tất; thừa
    // cũng không sao vì turn kết thúc sớm hơn.
    for _ in 0..8 {
        gateway.push(text_reply("done"));
    }

    let turn = session.prompt(prompt(task), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    session
        .items()
        .expect("items")
        .iter()
        .rev()
        .find_map(|(_, item)| match item {
            Item::ToolResult {
                tool,
                text,
                is_error,
                ..
            } if tool == "todo_write" => Some((text.clone(), *is_error)),
            _ => None,
        })
        .expect("todo_write tool result")
}

fn accepted_todo_results(session: &windagent_agent::Session) -> Vec<String> {
    session
        .items()
        .expect("items")
        .iter()
        .filter_map(|(_, item)| match item {
            Item::ToolResult {
                tool,
                text,
                is_error,
                ..
            } if tool == "todo_write" && !*is_error => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn autonomous_rejects_completed_row_without_probe() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_todo(
        &session,
        "WHEN x THEN y must work",
        json!([
            {
                "id": "R1",
                "text": "WHEN x THEN y",
                "status": "completed",
                "spec_ref": "WHEN x THEN y must work",
                "expected": "y",
                "kind": "spec"
            },
            {
                "id": "R2",
                "text": "WHEN x THEN z",
                "status": "completed",
                "spec_ref": "WHEN x THEN y must work",
                "probe": "cargo test -q it_works",
                "kind": "spec"
            }
        ]),
    )
    .await;

    assert!(is_error, "{text}");
    assert!(text.contains("todo_write rejected"), "{text}");
    assert!(text.contains("nothing was updated"), "{text}");
    // Mọi vấn đề trong một lần gửi đều phải được liệt kê kèm cách sửa.
    assert!(text.contains("R1"), "{text}");
    assert!(text.contains("`probe`"), "{text}");
    assert!(text.contains("R2"), "{text}");
    assert!(text.contains("`expected`"), "{text}");
    assert!(text.contains("exact command"), "{text}");
    assert!(
        accepted_todo_results(&session).is_empty(),
        "hard reject must not persist an update: {:?}",
        accepted_todo_results(&session)
    );
}

#[tokio::test]
async fn autonomous_rejects_masked_or_print_only_probe() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_todo(
        &session,
        "WHEN x THEN y must work",
        json!([
            {
                "id": "R1",
                "text": "WHEN x THEN y",
                "status": "in_progress",
                "expected": "y",
                "probe": "cargo test -q | tail -5",
                "kind": "regression"
            },
            {
                "id": "R2",
                "text": "WHEN x THEN z",
                "status": "pending",
                "expected": "z",
                "probe": "cd repo && echo looks-good",
                "kind": "spec",
                "spec_ref": "WHEN x THEN y must work"
            }
        ]),
    )
    .await;

    assert!(is_error, "{text}");
    assert!(text.contains("R1"), "{text}");
    assert!(text.contains("masked"), "{text}");
    assert!(text.contains("unmasked"), "{text}");
    assert!(text.contains("R2"), "{text}");
    assert!(text.contains("only prints"), "{text}");
    assert!(text.contains("asserting"), "{text}");
    assert!(accepted_todo_results(&session).is_empty(), "{text}");
}

#[tokio::test]
async fn autonomous_rejects_duplicate_ids_and_two_in_progress() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_todo(
        &session,
        "WHEN x THEN y must work",
        json!([
            {
                "id": "R1",
                "text": "WHEN x THEN y",
                "status": "in_progress",
                "expected": "y",
                "probe": "cargo test -q case_one",
                "kind": "regression"
            },
            {
                "id": "R1",
                "text": "WHEN x THEN z",
                "status": "in_progress",
                "expected": "z",
                "probe": "cargo test -q case_two",
                "kind": "regression"
            }
        ]),
    )
    .await;

    assert!(is_error, "{text}");
    assert!(text.contains("duplicate `id` `R1`"), "{text}");
    assert!(text.contains("unique stable id"), "{text}");
    assert!(
        text.contains("more than one row is `in_progress`"),
        "{text}"
    );
    assert!(text.contains("exactly one"), "{text}");
    assert!(accepted_todo_results(&session).is_empty(), "{text}");
}

#[tokio::test]
async fn autonomous_reports_kind_violations_without_dropping_the_update() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_todo(
        &session,
        "Fix the parser so the result is correct for trailing commas",
        json!([{
            "id": "R1",
            "text": "WHEN the parser reads input THEN the result is correct",
            "status": "in_progress",
            "spec_ref": "the result is correct",
            "expected": "correct result",
            "probe": "cargo test -q parser_case",
            "kind": "falsy"
        }]),
    )
    .await;

    // Soft: update vẫn persist (không lỗi, có dòng Workflow + finding đúng kind).
    assert!(!is_error, "{text}");
    assert!(text.contains("Đã cập nhật 1 việc."), "{text}");
    assert!(text.contains("Workflow: 0/1 covered"), "{text}");
    assert!(text.contains("open R1"), "{text}");
    assert!(text.contains("R1"), "{text}");
    assert!(text.contains("kind `falsy` is invalid"), "{text}");
    assert!(text.contains("falsy token"), "{text}");
    assert_eq!(accepted_todo_results(&session).len(), 1, "{text}");

    let pinned = context::pinned_state(&session.items().expect("items"));
    assert_eq!(pinned.checklist.len(), 1);
    assert_eq!(
        pinned.checklist[0].text,
        "WHEN the parser reads input THEN the result is correct"
    );
}

#[tokio::test]
async fn interactive_accepts_legacy_payload_unchanged() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    session.set_finish_gate(false);

    let gateway = ScriptedGateway::new();
    gateway.push(one_call(
        "todo-1",
        "todo_write",
        json!({"items": [
            {"text": "việc một", "status": "in_progress"},
            {"text": "việc hai", "status": "completed"}
        ]}),
    ));
    gateway.push(text_reply("done"));

    let turn = session
        .prompt(prompt("làm việc thường"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    // Completed không probe và không id vẫn hợp lệ ở interactive như cũ.
    let results = accepted_todo_results(&session);
    assert_eq!(
        results,
        vec![
            "<untrusted source=\"tool:todo_write\">\nĐã cập nhật 2 việc.\n</untrusted>".to_string()
        ]
    );
    assert!(!results[0].contains("Workflow:"), "{}", results[0]);

    // TodoUpdated giữ nguyên shape {text, done}.
    let updates: Vec<_> = session_updates(&sink)
        .into_iter()
        .filter_map(|n| match n.update {
            SessionUpdate::TodoUpdated { items } => Some(items),
            _ => None,
        })
        .collect();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0].len(), 2);
    assert_eq!(updates[0][0].text, "việc một");
    assert!(!updates[0][0].done);
    assert_eq!(updates[0][1].text, "việc hai");
    assert!(updates[0][1].done);
}

#[tokio::test]
async fn rich_rows_survive_pinned_state() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let task = "WHEN the parser reads a trailing comma THEN it must not raise for empty input; an invalid value raises ValueError";
    let (text, is_error) = run_todo(
        &session,
        task,
        json!([
            {
                "id": "R1",
                "text": "WHEN the parser reads a trailing comma THEN it parses",
                "status": "in_progress",
                "spec_ref": "WHEN the parser reads a trailing comma THEN it must not raise for empty input",
                "expected": "parsed result",
                "probe": "cargo test -q parser_trailing",
                "kind": "spec"
            },
            {
                "id": "R2",
                "text": "WHEN an invalid value arrives THEN it raises ValueError",
                "status": "blocked",
                "reason": "waiting on the upstream spec example",
                "expected": "raises ValueError",
                "probe": "cargo test -q parser_invalid",
                "kind": "error"
            },
            {
                "id": "R3",
                "text": "WHEN the old mode is used THEN it stays unchanged",
                "status": "cancelled",
                "expected": "unchanged",
                "probe": "cargo test -q old_mode",
                "kind": "unsupported"
            },
            {
                "id": "R4",
                "text": "WHEN empty input has an explicit default THEN the default 0 applies",
                "status": "pending",
                "expected": "0",
                "verify": "cargo test -q falsy_default",
                "kind": "falsy"
            }
        ]),
    )
    .await;
    assert!(!is_error, "{text}");

    let pinned = context::pinned_state(&session.items().expect("items"));
    assert_eq!(pinned.checklist.len(), 4, "{pinned:?}");
    assert_eq!(pinned.checklist[0].id, "R1");
    assert_eq!(pinned.checklist[0].status, "in_progress");
    assert_eq!(
        pinned.checklist[0].kind,
        Some(windagent_agent::workflow::RowKind::Spec)
    );
    assert_eq!(
        pinned.checklist[0].probe.as_deref(),
        Some("cargo test -q parser_trailing")
    );
    assert_eq!(
        pinned.checklist[0].expected.as_deref(),
        Some("parsed result")
    );
    assert_eq!(pinned.checklist[1].status, "blocked");
    assert_eq!(pinned.checklist[2].status, "cancelled");
    // `verify` là alias của `probe` và sống sót qua pinned state.
    assert_eq!(
        pinned.checklist[3].probe.as_deref(),
        Some("cargo test -q falsy_default")
    );

    let rendered = pinned.render();
    assert!(rendered.contains("- [~]"), "{rendered}");
    assert!(rendered.contains("(R1, spec)"), "{rendered}");
    assert!(rendered.contains("- [!]"), "{rendered}");
    assert!(rendered.contains("(R2, error)"), "{rendered}");
    assert!(rendered.contains("- [-]"), "{rendered}");
    assert!(rendered.contains("(R3, unsupported)"), "{rendered}");
    assert!(
        rendered.contains("probe: `cargo test -q parser_trailing`"),
        "{rendered}"
    );
    assert!(rendered.contains("expected: parsed result"), "{rendered}");
    assert!(
        rendered.contains("probe: `cargo test -q falsy_default`"),
        "{rendered}"
    );
}

#[tokio::test]
async fn autonomous_rejects_blocked_without_reason_and_over_cap_fields() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let long_text = "x".repeat(201);

    let (text, is_error) = run_todo(
        &session,
        "WHEN x THEN y must work",
        json!([
            {
                "id": "R1",
                "text": "WHEN x THEN y",
                "status": "blocked",
                "kind": "spec",
                "spec_ref": "WHEN x THEN y must work"
            },
            {
                "id": "R2",
                "text": long_text,
                "status": "pending",
                "expected": "y",
                "probe": "cargo test -q case_long",
                "kind": "regression"
            }
        ]),
    )
    .await;

    assert!(is_error, "{text}");
    assert!(text.contains("R1"), "{text}");
    assert!(text.contains("`blocked`"), "{text}");
    assert!(text.contains("`reason`"), "{text}");
    assert!(text.contains("R2"), "{text}");
    assert!(text.contains("`text` is 201 chars (max 200)"), "{text}");
    assert!(accepted_todo_results(&session).is_empty(), "{text}");
}
