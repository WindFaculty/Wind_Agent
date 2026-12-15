//! Brief I: finish gate, budget block and graceful step cap.

mod common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use windagent_agent::hooks::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput,
    HookLifecycleOutcome, StopHookInput, ToolHookRunner,
};
use windagent_protocol::v3::{ContentBlock, TurnState};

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
        items.iter().any(|(_, item)| matches!(item, windagent_agent::Item::Note { text, .. } if text.contains("Verification gate:"))),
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
        items.iter().any(|(_, item)| matches!(item, windagent_agent::Item::Note { text, .. } if text == "hook-stop-context")),
        "Stop additional_context must be persisted as a Note: {items:?}"
    );
}
