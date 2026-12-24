//! P2.5: `submit` validation qua vòng lặp thật (scripted gateway + tool
//! thật). Nửa vòng lặp của `submit_required_nudges_once` (bare-text nudge)
//! thuộc P4.3; ở đây chỉ khẳng định quyết định nudge thuần.

use windagent_agent_testkit as common;

use std::sync::Arc;

use common::*;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use windagent_agent::submit_gate::{submit_nudge_due, submit_required_for};
use windagent_agent_api::item::Item;
use windagent_agent_api::tool::subagent::{SpawnOutcome, SpawnRequest, SubagentService};
use windagent_gateway::{FinishReason, GatewayError, ModelEvent};
use windagent_session_api::{ContentBlock, ModeSource, SessionMode, TurnState};

fn prompt() -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: "làm việc".to_string(),
    }]
}

/// Một model step với đúng một tool call và id duy nhất (ledger join theo
/// `tool_call_id`, id trùng giữa các bước sẽ ghi đè outcome).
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
    // Legacy finish gate không liên quan submit ở phase này (P4.3 hợp nhất).
    session.set_finish_gate(false);
    session
}

fn init_git(fixture: &Fixture) {
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(fixture.workspace.root())
        .status()
        .expect("git init");
    assert!(status.success(), "git init failed: {status}");
}

/// Fake reviewer child luôn ready (cho submit đi qua review gate của P4.3).
struct ReadyService;

impl SubagentService for ReadyService {
    fn spawn<'a>(&'a self, _request: SpawnRequest) -> BoxFuture<'a, Result<SpawnOutcome, String>> {
        Box::pin(async {
            Ok(SpawnOutcome {
                text: "## Findings\nnone\nVERDICT: ready\n".to_string(),
                is_error: false,
                cancelled: false,
                untrusted_source: "agent:internal".to_string(),
                child_session_id: None,
            })
        })
    }
}

const PROBE1: &str = "findstr /c:\"pub fn n\" src\\new.rs";
const PROBE2: &str = "findstr /c:\"test\" src\\new.rs";

fn todo_call(id: &str) -> Vec<Result<ModelEvent, GatewayError>> {
    // Hai hàng completed (spec + regression, vì required kinds luôn có cả
    // hai) với probe asserting thật: `echo` bị P4.2 chặn cứng print-only,
    // và từ P4.3 workflow chỉ đếm lần todo_write thành công.
    one_call(
        id,
        "todo_write",
        json!({"items": [
            {"id": "R1", "text": "WHEN x THEN y", "status": "completed",
             "spec_ref": "làm việc", "expected": "y", "probe": PROBE1, "kind": "spec"},
            {"id": "R2", "text": "WHEN x THEN y2", "status": "completed",
             "spec_ref": "làm việc", "expected": "y2", "probe": PROBE2, "kind": "regression"}
        ]}),
    )
}

fn review_call(id: &str) -> Vec<Result<ModelEvent, GatewayError>> {
    one_call(id, "request_review", json!({}))
}

fn write_call(id: &str) -> Vec<Result<ModelEvent, GatewayError>> {
    one_call(
        id,
        "write_file",
        json!({"path": "src/new.rs", "content": "pub fn n() {} // test\n"}),
    )
}

fn run_call(id: &str, command: &str) -> Vec<Result<ModelEvent, GatewayError>> {
    one_call(
        id,
        "run_command",
        json!({"command": command, "shell": "cmd"}),
    )
}

fn submit_call(
    id: &str,
    status: &str,
    diff_reviewed: bool,
    known_failures: Vec<&str>,
) -> Vec<Result<ModelEvent, GatewayError>> {
    one_call(
        id,
        "submit",
        json!({
            "summary": "Changed src/new.rs so x yields y.",
            "checklist": [
                {"row": "R1", "status": status},
                {"row": "R2", "status": status}
            ],
            "known_failures": known_failures,
            "diff_reviewed": diff_reviewed
        }),
    )
}

fn submit_result(session: &windagent_agent::session::Session) -> (String, bool) {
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
            } if tool == "submit" => Some((text.clone(), *is_error)),
            _ => None,
        })
        .expect("submit tool result")
}

#[tokio::test]
async fn submit_rejects_stale_edit() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo_call("todo-1"));
    gateway.push(write_call("write-1"));
    gateway.push(submit_call("submit-1", "verified", true, vec![]));
    // Bare text sau rejection đi qua các trần của pipeline rồi hoàn tất.
    for _ in 0..6 {
        gateway.push(text_reply("done"));
    }

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Completed);
    // Rejection của submit tính vào trần bounce chung nên bare text sau đó
    // cần ít lần bounce hơn một bước.
    assert_eq!(gateway.call_count(), 8, "rejection must not end the turn");
    let (text, is_error) = submit_result(&session);
    assert!(is_error, "{text}");
    assert!(text.contains("Submit rejected"), "{text}");
    // Từ P4.3 submit đi qua finish pipeline chung: edit chưa có lần chạy
    // xanh sau nó thì hàng completed là uncovered.
    assert!(text.contains("R1"), "{text}");
    assert!(
        text.contains("no green probe after the last edit"),
        "{text}"
    );
    assert!(text.contains("Run each probe unmasked"), "{text}");
}

#[tokio::test]
async fn submit_rejects_verified_row_without_green_evidence() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    init_git(&fixture);
    let session = autonomous_session(&fixture).await;
    let gateway = ScriptedGateway::new();
    gateway.push(todo_call("todo-1"));
    gateway.push(write_call("write-1"));
    // Lệnh xanh khác probe không chứng minh được hàng R1.
    gateway.push(run_call("run-other", "echo other"));
    gateway.push(run_call("run-diff", "git diff"));
    gateway.push(submit_call("submit-1", "verified", true, vec![]));
    for _ in 0..6 {
        gateway.push(text_reply("done"));
    }

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Completed);
    let (text, is_error) = submit_result(&session);
    assert!(is_error, "{text}");
    assert!(text.contains("R1"), "{text}");
    assert!(text.contains(PROBE1), "{text}");
    assert!(
        text.contains("no green probe after the last edit"),
        "{text}"
    );
    assert!(
        !text.contains("stale edits"),
        "stale cleared by green run: {text}"
    );
}

#[tokio::test]
async fn submit_rejects_unreviewed_diff() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    init_git(&fixture);
    let session = autonomous_session(&fixture).await;
    session
        .set_subagent_service(Arc::new(ReadyService))
        .expect("fake reviewer");
    let gateway = ScriptedGateway::new();
    gateway.push(todo_call("todo-1"));
    gateway.push(run_call("run-red1", PROBE1));
    gateway.push(run_call("run-red2", PROBE2));
    gateway.push(write_call("write-1"));
    gateway.push(run_call("run-probe", PROBE1));
    gateway.push(run_call("run-probe2", PROBE2));
    gateway.push(review_call("review-1"));
    gateway.push(submit_call("submit-1", "verified", false, vec![]));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Completed);
    let (text, is_error) = submit_result(&session);
    assert!(is_error, "{text}");
    assert!(text.contains("diff_reviewed is false"), "{text}");
    assert!(text.contains("git diff"), "{text}");
}

#[tokio::test]
async fn submit_accepts_and_ends_turn() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    init_git(&fixture);
    let session = autonomous_session(&fixture).await;
    session
        .set_subagent_service(Arc::new(ReadyService))
        .expect("fake reviewer");
    let gateway = ScriptedGateway::new();
    gateway.push(todo_call("todo-1"));
    gateway.push(run_call("run-red1", PROBE1));
    gateway.push(run_call("run-red2", PROBE2));
    gateway.push(write_call("write-1"));
    gateway.push(run_call("run-probe", PROBE1));
    gateway.push(run_call("run-probe2", PROBE2));
    gateway.push(run_call("run-diff", "git diff"));
    gateway.push(review_call("review-1"));
    gateway.push(submit_call("submit-1", "verified", true, vec![]));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.stop_reason, "hook_stop");
    assert_eq!(
        gateway.call_count(),
        9,
        "valid submit ends the turn without another model call"
    );
    let (text, is_error) = submit_result(&session);
    assert!(!is_error, "{text}");
    assert!(text.contains("Submission accepted: 2 verified"), "{text}");
}

#[test]
fn submit_required_nudges_once() {
    // Mặc định CT-10: 1 trong Autonomous, 0 ở mode khác; env tường minh thắng.
    assert!(submit_required_for(SessionMode::Autonomous, None));
    assert!(!submit_required_for(SessionMode::Normal, None));
    assert!(!submit_required_for(SessionMode::Plan, None));
    assert!(!submit_required_for(SessionMode::Autonomous, Some("0")));
    assert!(submit_required_for(SessionMode::Normal, Some("1")));
    assert!(submit_required_for(SessionMode::Autonomous, Some("bogus")));

    // Nudge đúng một lần: lần đầu được gửi, lần sau (đã nudge) bị chặn.
    // Vòng lặp bare-text thật do P4.3 assert.
    assert!(submit_nudge_due(true, false));
    assert!(!submit_nudge_due(true, true));
    assert!(!submit_nudge_due(false, false));
}

#[tokio::test]
async fn submit_is_rejected_outside_autonomous_mode() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_finish_gate(false);
    let gateway = ScriptedGateway::new();
    gateway.push(submit_call("submit-1", "unverified", true, vec![]));
    gateway.push(text_reply("done"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");

    assert_eq!(outcome.state, TurnState::Completed);
    let (text, is_error) = submit_result(&session);
    // Ngoài Autonomous, `submit` không được quảng bá nên gọi nó là lỗi
    // (công cụ không tồn tại với phiên này); lệnh vẫn bị từ chối.
    assert!(is_error, "{text}");
    assert!(
        !session
            .tool_specs()
            .expect("specs")
            .iter()
            .any(|spec| spec.name == "submit"),
        "submit không được quảng bá ngoài autonomous"
    );
}
