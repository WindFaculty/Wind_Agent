//! Brief I: finish gate, budget block and graceful step cap.

use windagent_agent_testkit as common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use windagent_agent_api::hooks::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput,
    HookLifecycleOutcome, StopHookInput, ToolHookRunner,
};
use windagent_agent_api::item::Item;
use windagent_agent_api::item::PersistedToolCall;
use windagent_agent_context::verification::{
    MAX_REVIEW_BOUNCES, ReviewGateClass, analyze_review, analyze_review_with_text,
    review_gate_block,
};
use windagent_session_api::{ContentBlock, TurnState};
use windagent_types::{ItemId, ToolCallId, TurnId};

fn prompt() -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: "làm việc".to_string(),
    }]
}

fn write_new() -> Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>> {
    tool_calls(&[(
        "write_file",
        json!({"path": "src/new.rs", "content": "pub fn n() {}\n"}),
    )])
}

fn echo_ok() -> Vec<Result<windagent_gateway::ModelEvent, windagent_gateway::GatewayError>> {
    tool_calls(&[("run_command", json!({"command": "echo ok", "shell": "cmd"}))])
}

#[tokio::test]
async fn gate_bounces_finish_after_edit_then_green_check_completes() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_finish_gate(true);
    let gateway = ScriptedGateway::new();
    gateway.push(write_new());
    gateway.push(text_reply("done"));
    gateway.push(echo_ok());
    gateway.push(text_reply("done again"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 4);

    let requests = gateway.requests();
    // The request after the first final answer carries the gate note.
    let third = request_text(&requests[2]);
    assert!(third.contains("Verification gate:"), "{third}");
    assert!(third.contains("src/new.rs"), "{third}");
    assert!(third.contains("does not count"), "{third}");
    // The note is persisted as an item of this turn.
    let items = session.items().expect("items");
    assert!(
        items.iter().any(|(_, item)| matches!(item, windagent_agent_api::item::Item::Note { text, .. } if text.contains("Verification gate:"))),
        "gate note must be persisted"
    );
}

#[tokio::test]
async fn gate_fires_with_masked_hint_after_piped_check() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_finish_gate(true);
    let gateway = ScriptedGateway::new();
    gateway.push(write_new());
    gateway.push(tool_calls(&[(
        "run_command",
        json!({"command": "echo ok | tail -5", "shell": "cmd"}),
    )]));
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 4);

    let requests = gateway.requests();
    let fourth = request_text(&requests[3]);
    assert!(
        fourth.contains("piped output through `tail`/`head`"),
        "third request must carry the masked hint: {fourth}"
    );
}

#[tokio::test]
async fn second_final_with_same_stale_set_completes() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_finish_gate(true);
    let gateway = ScriptedGateway::new();
    gateway.push(write_new());
    gateway.push(text_reply("done"));
    gateway.push(text_reply("done again, no check ran"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 3);
}

#[tokio::test]
async fn read_only_turn_is_never_gated() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_finish_gate(true);
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("read_file", json!({"path": "README.md"}))]));
    gateway.push(text_reply("done"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 2);
    for request in gateway.requests() {
        assert!(!request_text(&request).contains("Verification gate:"));
    }
}

#[tokio::test]
async fn gate_off_by_default() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    assert!(!session.finish_gate());
    let gateway = ScriptedGateway::new();
    gateway.push(write_new());
    gateway.push(text_reply("done"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 2);
}

#[tokio::test]
async fn budget_block_appears_at_phases_and_is_not_persisted() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_finish_gate(true);
    session.set_max_steps(100);
    let gateway = ScriptedGateway::new();
    for _ in 0..99 {
        gateway.push(tool_calls(&[("read_file", json!({"path": "README.md"}))]));
    }
    gateway.push(text_reply("done"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 100);

    let requests = gateway.requests();
    assert!(!request_text(&requests[0]).contains("<budget>"));
    assert!(
        request_text(&requests[49]).contains("<budget>Step 50/100. Phase: IMPLEMENT"),
        "{}",
        request_text(&requests[49])
    );
    assert!(
        request_text(&requests[84]).contains("<budget>Step 85/100. Phase: VERIFY-ONLY"),
        "{}",
        request_text(&requests[84])
    );
    assert!(
        request_text(&requests[96]).contains("<budget>Step 97/100. Phase: FINAL"),
        "{}",
        request_text(&requests[96])
    );
    // The prefix before the budget block is identical across consecutive
    // steps: the ephemeral block never enters persisted history.
    let (a, b) = (&requests[49], &requests[50]);
    assert_eq!(
        format!("{:?}", &a.messages[..a.messages.len() - 1]),
        format!("{:?}", &b.messages[..a.messages.len() - 1]),
    );
    for (_, item) in session.items().expect("items") {
        assert!(
            !format!("{item:?}").contains("<budget>"),
            "budget block must not be persisted: {item:?}"
        );
    }
}

#[tokio::test]
async fn last_step_carries_final_message_and_completes() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_max_steps(3);
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("read_file", json!({"path": "README.md"}))]));
    gateway.push(tool_calls(&[("read_file", json!({"path": "README.md"}))]));
    gateway.push(text_reply("summary of what was done"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(gateway.call_count(), 3);
    let last = &gateway.requests()[2];
    assert!(last.tools.is_empty(), "last step sends no tools");
    assert!(
        request_text(last).contains("This is your last step: tools will not run."),
        "{}",
        request_text(last)
    );
}

#[tokio::test]
async fn last_step_ignores_tool_calls_and_completes() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_max_steps(2);
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("read_file", json!({"path": "README.md"}))]));
    gateway.push(tool_calls(&[(
        "write_file",
        json!({"path": "evil.rs", "content": "nope"}),
    )]));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    assert!(
        !fixture.workspace.root().join("evil.rs").exists(),
        "tools from the last step must not run"
    );
}

// --- Review gate (M4 P5.3): gate-level cases qua API thuần trong
// `verification` (P4.3 nối API này vào finish pipeline của loop). ----------

fn review_turn_id() -> TurnId {
    TurnId::new("turn-1".to_string())
}

fn review_user(seq: u64, text: &str) -> (u64, Item) {
    (
        seq,
        Item::UserMessage {
            item_id: ItemId::new(format!("item-{seq}")),
            turn_id: review_turn_id(),
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            system: false,
        },
    )
}

fn review_call(seq: u64, id: &str, tool: &str, arguments: serde_json::Value) -> (u64, Item) {
    (
        seq,
        Item::AssistantMessage {
            item_id: ItemId::new(format!("item-{seq}")),
            turn_id: review_turn_id(),
            text: String::new(),
            reasoning: None,
            tool_calls: vec![PersistedToolCall {
                tool_call_id: ToolCallId::from(id),
                tool: tool.to_string(),
                arguments: arguments.to_string(),
            }],
        },
    )
}

fn review_result(seq: u64, id: &str, tool: &str, text: &str) -> (u64, Item) {
    (
        seq,
        Item::ToolResult {
            item_id: ItemId::new(format!("result-{seq}")),
            turn_id: review_turn_id(),
            tool_call_id: ToolCallId::from(id),
            tool: tool.to_string(),
            text: text.to_string(),
            is_error: false,
            content_ref: None,
            citations: None,
        },
    )
}

#[test]
fn review_gate_blocks_missing_review_once_per_key() {
    let items = vec![
        review_user(1, "Fix the parser"),
        review_call(
            2,
            "e1",
            "write_file",
            json!({"path": "src/a.rs", "content": "x"}),
        ),
        review_result(3, "e1", "write_file", "ok"),
    ];
    let state = analyze_review(&items, &review_turn_id());
    assert_eq!(state.class, ReviewGateClass::None);
    let note = review_gate_block(&state, false, None, 0).expect("bounce");
    assert!(note.contains("`request_review`"), "{note}");
    assert_eq!(
        review_gate_block(&state, false, Some(&state.key(false)), 1),
        None,
        "same key must complete on the identical second answer"
    );
    assert_eq!(
        review_gate_block(&state, false, None, MAX_REVIEW_BOUNCES),
        None,
        "review bounces are capped"
    );
}

#[test]
fn review_gate_clears_open_finding_after_covered_ruling() {
    let marker = "REVIEW rev=3 verdict=fix-first findings=1 dropped=0 pre_existing=0 timeout=false raw=.windagent/review/rev-3.md\nF1 severity=Critical path=src/a.rs line=42 confidence=8 spec=\"must reject trailing commas\" claim=\"drops the empty input case silently\"";
    let mut items = vec![
        review_user(
            1,
            "The parser must reject trailing commas in every list literal form.",
        ),
        review_call(2, "rev1", "request_review", json!({"focus": "empty input"})),
        review_result(3, "rev1", "request_review", marker),
    ];
    let state = analyze_review(&items, &review_turn_id());
    assert_eq!(state.open.len(), 1);
    let note = review_gate_block(&state, false, None, 0).expect("bounce");
    assert!(note.contains("F1"), "{note}");

    // Ruling fixed-by chưa có entry xanh phủ → vẫn chặn.
    let state = analyze_review_with_text(
        &items,
        &review_turn_id(),
        "REVIEW RULING F1: fixed-by `cargo test`",
    );
    assert_eq!(state.open.len(), 1);

    // Chạy xanh đúng lệnh sau review → ruling được phủ, gate mở.
    items.push(review_call(
        4,
        "r1",
        "run_command",
        json!({"command": "cargo test"}),
    ));
    items.push(review_result(
        5,
        "r1",
        "run_command",
        "exit code: 0; 1.0s; 1 byte\nok",
    ));
    let state = analyze_review_with_text(
        &items,
        &review_turn_id(),
        "REVIEW RULING F1: fixed-by `cargo test`",
    );
    assert!(state.open.is_empty(), "{state:?}");
    assert_eq!(review_gate_block(&state, false, None, 0), None);
}

struct StopContextHook;

impl ToolHookRunner for StopContextHook {
    fn before_tool<'a>(
        &'a self,
        _input: BeforeToolHookInput<'a>,
        _cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, BeforeToolDecision> {
        Box::pin(async { BeforeToolDecision::Continue })
    }

    fn after_tool<'a>(
        &'a self,
        _input: AfterToolHookInput<'a>,
        _cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, AfterToolEffect> {
        Box::pin(async { AfterToolEffect::default() })
    }

    fn on_stop<'a>(
        &'a self,
        _input: StopHookInput<'a>,
        _cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async {
            HookLifecycleOutcome {
                additional_context: Some("hook-stop-context".to_string()),
                ..HookLifecycleOutcome::default()
            }
        })
    }
}

#[tokio::test]
async fn stop_hook_context_is_persisted_as_note_without_blocking() {
    let fixture = fixture(&[("README.md", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_tool_hook_runner(Arc::new(StopContextHook));
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("done"));

    let turn = session.prompt(prompt(), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);
    let items = session.items().expect("items");
    assert!(
        items.iter().any(|(_, item)| matches!(item, windagent_agent_api::item::Item::Note { text, .. } if text == "hook-stop-context")),
        "Stop additional_context must be persisted as a Note: {items:?}"
    );
}
