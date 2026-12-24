//! M4 P4.2 + spec/checklist split: `spec_write` rows (hard problems reject
//! the row alone, soft findings persist, patches merge by id), the short
//! autonomous `todo_write` checklist (warnings, never rejects; `update` by
//! id), legacy interactive payloads unchanged, and rich rows surviving into
//! pinned state.

use windagent_agent_testkit as common;

use std::sync::Arc;
use windagent_toolset::BuiltinTools as _;

use common::*;
use serde_json::{Value, json};
use windagent_agent_api::item::Item;
use windagent_agent_context::window as context;
use windagent_gateway::{FinishReason, GatewayError, ModelEvent};
use windagent_session_api::{ContentBlock, ModeSource, SessionMode, SessionUpdate, TurnState};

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

async fn autonomous_session(fixture: &Fixture) -> Arc<windagent_agent::session::Session> {
    let (session, _sink) = new_session(fixture, "mock-1").await;
    session
        .set_mode(SessionMode::Autonomous, ModeSource::User)
        .await
        .expect("set autonomous mode");
    session.set_finish_gate(false);
    session
}

/// Chạy một lời gọi tool rồi để model trả lời text trần (turn phải hoàn
/// thành dù tool lỗi — lỗi là tool result, không phải lỗi turn). Trả về kết
/// quả cuối cùng của `tool`.
async fn run_tool(
    session: &Arc<windagent_agent::session::Session>,
    task: &str,
    calls: &[(&str, Value)],
) -> (String, bool) {
    let gateway = ScriptedGateway::new();
    for (index, (tool, args)) in calls.iter().enumerate() {
        gateway.push(one_call(&format!("call-{index}"), tool, args.clone()));
    }
    // Có hàng spec mở thì bare text đi qua submit nudge + các trần bounce
    // của finish pipeline trước khi hoàn tất; thừa cũng không sao.
    for _ in 0..8 {
        gateway.push(text_reply("done"));
    }

    let turn = session.prompt(prompt(task), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let last_tool = calls.last().expect("at least one call").0;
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
            } if tool == last_tool => Some((text.clone(), *is_error)),
            _ => None,
        })
        .expect("tool result")
}

async fn run_todo(
    session: &Arc<windagent_agent::session::Session>,
    task: &str,
    items: Value,
) -> (String, bool) {
    run_tool(session, task, &[("todo_write", json!({"items": items}))]).await
}

async fn run_spec(
    session: &Arc<windagent_agent::session::Session>,
    task: &str,
    rows: Value,
) -> (String, bool) {
    run_tool(session, task, &[("spec_write", json!({"rows": rows}))]).await
}

fn accepted_results(session: &windagent_agent::session::Session, wanted: &str) -> Vec<String> {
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
            } if tool == wanted && !*is_error => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn accepted_todo_results(session: &windagent_agent::session::Session) -> Vec<String> {
    accepted_results(session, "todo_write")
}

#[tokio::test]
async fn spec_write_rejects_completed_row_without_probe() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_spec(
        &session,
        "WHEN x THEN y must work",
        json!([
            {
                "id": "S1",
                "status": "completed",
                "spec_ref": "WHEN x THEN y must work",
                "expected": "y",
                "kind": "spec"
            },
            {
                "id": "S2",
                "status": "completed",
                "spec_ref": "WHEN x THEN y must work",
                "probe": "cargo test -q it_works",
                "kind": "spec"
            }
        ]),
    )
    .await;

    // Mọi hàng đều lỗi cứng: không gì được áp, mọi vấn đề được liệt kê.
    assert!(is_error, "{text}");
    assert!(text.contains("spec_write changed nothing"), "{text}");
    assert!(text.contains("S1"), "{text}");
    assert!(text.contains("S2"), "{text}");
    assert!(text.contains("`probe`"), "{text}");
    assert!(text.contains("`expected`"), "{text}");
    assert!(
        accepted_results(&session, "spec_write").is_empty(),
        "{text}"
    );
    let pinned = context::pinned_state(&session.items().expect("items"));
    assert!(pinned.spec.is_empty(), "{pinned:?}");
}

#[tokio::test]
async fn spec_write_rejects_masked_or_print_only_probe_alone() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_spec(
        &session,
        "WHEN x THEN y must work",
        json!([
            {"id": "S1", "expected": "y", "probe": "cargo test -q | tail -5", "kind": "regression"},
            {
                "id": "S2",
                "expected": "z",
                "probe": "cd repo && echo looks-good",
                "kind": "spec",
                "spec_ref": "WHEN x THEN y must work"
            },
            {
                "id": "S3",
                "expected": "y",
                "probe": "cargo test -q case_three",
                "kind": "regression"
            }
        ]),
    )
    .await;

    // Hàng lỗi bị từ chối riêng, hàng tốt vẫn được áp.
    assert!(!is_error, "{text}");
    assert!(text.contains("Spec updated: 1 rows. Applied S3."), "{text}");
    assert!(text.contains("rejected (not applied): row S1"), "{text}");
    assert!(text.contains("masked"), "{text}");
    assert!(text.contains("unmasked"), "{text}");
    assert!(text.contains("rejected (not applied): row S2"), "{text}");
    assert!(text.contains("only prints"), "{text}");
    assert!(text.contains("asserting"), "{text}");
    let pinned = context::pinned_state(&session.items().expect("items"));
    let ids: Vec<&str> = pinned.spec.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, vec!["S3"], "{pinned:?}");
}

#[tokio::test]
async fn spec_write_patches_rows_by_id() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_tool(
        &session,
        "WHEN x THEN y must work",
        &[
            (
                "spec_write",
                json!({"rows": [
                    {"id": "S1", "spec_ref": "WHEN x THEN y must work", "expected": "y",
                     "probe": "cargo test -q case_one", "kind": "spec"},
                    {"id": "S2", "expected": "z", "probe": "cargo test -q case_two",
                     "kind": "regression"},
                    {"id": "S3", "expected": "w", "probe": "cargo test -q case_three",
                     "kind": "regression"}
                ]}),
            ),
            (
                "spec_write",
                json!({"rows": [
                    {"id": "S2", "status": "in_progress"},
                    {"id": "S1", "expected": ""}
                ], "remove": ["S3"]}),
            ),
        ],
    )
    .await;

    assert!(!is_error, "{text}");
    assert!(text.contains("Spec updated: 2 rows."), "{text}");
    assert!(text.contains("Removed S3."), "{text}");
    let pinned = context::pinned_state(&session.items().expect("items"));
    assert_eq!(pinned.spec.len(), 2, "{pinned:?}");
    assert_eq!(pinned.spec[0].id, "S1");
    assert_eq!(pinned.spec[0].expected, None, "empty string clears a field");
    assert_eq!(
        pinned.spec[0].probe.as_deref(),
        Some("cargo test -q case_one"),
        "fields not sent are kept"
    );
    assert_eq!(pinned.spec[1].id, "S2");
    assert_eq!(pinned.spec[1].status, "in_progress");
    // Hàng không gửi `text` nhận text suy từ `spec_ref`.
    assert_eq!(pinned.spec[0].text, "WHEN x THEN y must work");
    let rendered = pinned.render();
    assert!(rendered.contains("### Spec"), "{rendered}");
}

#[tokio::test]
async fn spec_write_reports_kind_violations_without_dropping_the_row() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_spec(
        &session,
        "Fix the parser so the result is correct for trailing commas",
        json!([{
            "id": "S1",
            "text": "WHEN the parser reads input THEN the result is correct",
            "status": "in_progress",
            "spec_ref": "the result is correct",
            "expected": "correct result",
            "probe": "cargo test -q parser_case",
            "kind": "falsy"
        }]),
    )
    .await;

    // Soft: hàng vẫn persist (không lỗi, có dòng Workflow + finding đúng kind).
    assert!(!is_error, "{text}");
    assert!(text.contains("Spec updated: 1 rows."), "{text}");
    assert!(text.contains("Workflow: 0/1 covered; open S1"), "{text}");
    assert!(text.contains("kind `falsy` is invalid"), "{text}");
    assert!(text.contains("falsy token"), "{text}");
    assert_eq!(accepted_results(&session, "spec_write").len(), 1, "{text}");

    let pinned = context::pinned_state(&session.items().expect("items"));
    assert_eq!(pinned.spec.len(), 1);
    assert_eq!(
        pinned.spec[0].text,
        "WHEN the parser reads input THEN the result is correct"
    );
}

#[tokio::test]
async fn spec_write_rejects_blocked_without_reason_and_cuts_over_cap_fields() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let long_text = "x".repeat(201);

    let (text, is_error) = run_spec(
        &session,
        "WHEN x THEN y must work",
        json!([
            {
                "id": "S1",
                "status": "blocked",
                "kind": "spec",
                "spec_ref": "WHEN x THEN y must work",
                "expected": "y",
                "probe": "cargo test -q case_blocked"
            },
            {
                "id": "S2",
                "text": long_text,
                "expected": "y",
                "probe": "cargo test -q case_long",
                "kind": "regression"
            }
        ]),
    )
    .await;

    assert!(!is_error, "{text}");
    assert!(text.contains("Applied S2."), "{text}");
    assert!(text.contains("rejected (not applied): row S1"), "{text}");
    assert!(text.contains("`blocked`"), "{text}");
    assert!(text.contains("`reason`"), "{text}");
    assert!(text.contains("row S2 `text` cut to 200 chars"), "{text}");
    let pinned = context::pinned_state(&session.items().expect("items"));
    assert_eq!(pinned.spec.len(), 1, "{pinned:?}");
    assert_eq!(pinned.spec[0].text.chars().count(), 200);
}

#[tokio::test]
async fn spec_write_new_rows_need_expected_and_probe_and_update_needs_a_known_id() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_tool(
        &session,
        "WHEN x THEN y must work",
        &[(
            "spec_write",
            json!({
                "rows": [
                    {"id": "S1", "spec_ref": "WHEN x THEN y must work", "kind": "spec",
                     "text": "WHEN x THEN y; expected y; probe later"},
                    {"id": "S2", "expected": "y", "probe": "cargo test -q case_two",
                     "kind": "regression"}
                ],
                "update": [{"id": "S9", "status": "completed"}]
            }),
        )],
    )
    .await;

    assert!(!is_error, "{text}");
    assert!(text.contains("Applied S2."), "{text}");
    assert!(
        text.contains("row S1 is new but lacks `expected` and `probe`"),
        "{text}"
    );
    assert!(text.contains("update: no spec row `S9`"), "{text}");
    let pinned = context::pinned_state(&session.items().expect("items"));
    let ids: Vec<&str> = pinned.spec.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, vec!["S2"], "{pinned:?}");
}

#[tokio::test]
async fn spec_write_refuses_a_resend_that_changes_nothing() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let long_text = "x".repeat(400);
    let rows = json!({"rows": [{"id": "S1", "expected": "y", "probe": "cargo test -q case_one",
                                "kind": "regression", "text": long_text}]});

    let (text, is_error) = run_tool(
        &session,
        "WHEN x THEN y must work",
        &[("spec_write", rows.clone()), ("spec_write", rows)],
    )
    .await;

    assert!(is_error, "{text}");
    assert!(text.contains("spec_write changed nothing"), "{text}");
    assert!(text.contains("use `update`"), "{text}");
    assert_eq!(accepted_results(&session, "spec_write").len(), 1, "{text}");
}

#[test]
fn spec_write_schema_requires_the_verification_fields_inline() {
    let registry = windagent_agent_api::tool::ToolRegistry::m1();
    let spec = registry
        .specs_for(windagent_agent_api::tool::ToolProfile::Autonomous)
        .into_iter()
        .find(|spec| spec.name == "spec_write")
        .expect("spec_write advertised");
    let schema = spec.parameters.to_string();
    assert!(!schema.contains("$ref"), "{schema}");
    assert!(!schema.contains("$defs"), "{schema}");
    let row = &spec.parameters["properties"]["rows"]["items"];
    assert_eq!(row["required"], json!(["id", "expected", "probe", "kind"]));
    assert!(row["properties"].get("text").is_none(), "{schema}");
    assert!(
        spec.parameters["properties"]["update"]["items"]["properties"]["status"].is_object(),
        "{schema}"
    );
}

#[tokio::test]
async fn autonomous_checklist_warns_but_never_rejects() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let long_step = "y".repeat(150);

    let (text, is_error) = run_todo(
        &session,
        "WHEN x THEN y must work",
        json!([
            {"id": "T1", "text": "Read the parser", "status": "in_progress"},
            {"id": "T2", "text": long_step, "status": "in_progress"},
            {"id": "T3", "text": "Wait for the fixture", "status": "blocked"}
        ]),
    )
    .await;

    assert!(!is_error, "{text}");
    assert!(
        text.contains("Checklist updated: 3 items, 0 done, in progress T1."),
        "{text}"
    );
    assert!(text.contains("Spec: none yet"), "{text}");
    assert!(text.contains("item T2 text is 150 chars"), "{text}");
    assert!(text.contains("2 items are in_progress (T1, T2)"), "{text}");
    assert!(
        text.contains("item T3 is blocked without a `reason`"),
        "{text}"
    );
    assert_eq!(accepted_todo_results(&session).len(), 1, "{text}");
}

#[tokio::test]
async fn autonomous_checklist_update_flips_status_by_id() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_tool(
        &session,
        "WHEN x THEN y must work",
        &[
            (
                "todo_write",
                json!({"items": [
                    {"id": "T1", "text": "Read the parser", "status": "in_progress"},
                    {"id": "T2", "text": "Fix the parser", "status": "pending"}
                ]}),
            ),
            (
                "todo_write",
                json!({"update": [
                    {"id": "T1", "status": "completed"},
                    {"id": "T2", "status": "in_progress"},
                    {"id": "T9", "status": "completed"}
                ]}),
            ),
        ],
    )
    .await;

    assert!(!is_error, "{text}");
    assert!(
        text.contains("Checklist updated: 2 items, 1 done, in progress T2."),
        "{text}"
    );
    assert!(text.contains("unknown item ids ignored: T9"), "{text}");
    let pinned = context::pinned_state(&session.items().expect("items"));
    assert_eq!(pinned.checklist.len(), 2, "{pinned:?}");
    assert_eq!(pinned.checklist[0].status, "completed");
    assert_eq!(pinned.checklist[1].status, "in_progress");
}

#[tokio::test]
async fn checklist_links_survive_updates_without_granting_spec_coverage() {
    let fixture = fixture(&[]);
    let session = autonomous_session(&fixture).await;
    let (text, error) = run_tool(&session, "Check the export", &[
        ("spec_write", json!({"rows":[{"id":"S1","expected":"old output","probe":"cargo test export","kind":"regression"}]})),
        ("spec_write", json!({"update":[{"id":"S1","expected":"new output","status":"completed"}]})),
        ("todo_write", json!({"items":[
            {"id":"T1","text":"Export","status":"blocked","reason":"waiting on fixture","covers":["S1"," S1 "]},
            {"id":"T2","text":"Review","status":"blocked","reason":"cần dữ liệu","covers":["S9"]}
        ]})),
        ("todo_write", json!({"update":[{"id":"T1","status":"completed"}]})),
    ]).await;
    assert!(!error, "{text}");
    assert!(text.contains("Spec: 0/1 rows covered"), "{text}");
    assert!(text.contains("unknown spec ids: S9"), "{text}");
    let pinned = context::pinned_state(&session.items().unwrap());
    assert_eq!(pinned.checklist[0].covers, ["S1"]);
    assert_eq!(pinned.checklist[0].reason, None);
    let rendered = pinned.render();
    assert!(rendered.contains("Export (T1) covers S1"), "{rendered}");
    assert!(rendered.contains("blocked: cần dữ liệu"), "{rendered}");
    assert!(!rendered.contains("old output"));
    assert_eq!(rendered.matches("new output").count(), 1);
}

#[tokio::test]
async fn invalid_replacement_preserves_last_usable_checklist() {
    let fixture = fixture(&[]);
    let session = autonomous_session(&fixture).await;
    let (_, error) = run_todo(
        &session,
        "plan",
        json!([{"id":"T1","text":"keep","status":"pending"}]),
    )
    .await;
    assert!(!error);
    for (rows, message) in [
        (
            json!([{"id":"T2","text":" ","status":"pending"}]),
            "non-empty",
        ),
        (
            json!([{"id":"T2","text":"a","status":"pending"},{"id":" T2 ","text":"b","status":"completed"}]),
            "duplicate item id",
        ),
    ] {
        let (text, error) = run_todo(&session, "plan", rows).await;
        assert!(error && text.contains(message), "{text}");
        let pinned = context::pinned_state(&session.items().unwrap());
        assert_eq!(pinned.checklist.len(), 1);
        assert_eq!(pinned.checklist[0].text, "keep");
    }
}

#[tokio::test]
async fn autonomous_checklist_points_legacy_fields_to_spec_write() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;

    let (text, is_error) = run_todo(
        &session,
        "WHEN x THEN y must work",
        json!([{
            "id": "R1",
            "text": "WHEN x THEN y",
            "status": "in_progress",
            "expected": "y",
            "probe": "cargo test -q case_one",
            "kind": "regression"
        }]),
    )
    .await;

    assert!(!is_error, "{text}");
    assert!(text.contains("belong in spec_write"), "{text}");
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
        Some(windagent_agent_context::workflow::RowKind::Spec)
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
