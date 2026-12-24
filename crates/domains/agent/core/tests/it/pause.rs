use windagent_agent_testkit as common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use windagent_agent::session::Session;
use windagent_agent::turn::{STOP_REASON_PAUSED, TurnOutcome};
use windagent_session_api::{ContentBlock, TurnState};
use windagent_types::TurnId;

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

/// Runs a turn whose first step calls a tool, and lets `during` act while that
/// tool runs.
async fn turn_with_tool(
    gateway: &ScriptedGateway,
    during: impl FnOnce(&Session, &TurnId),
) -> (Arc<Session>, TurnOutcome) {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gate = Arc::new(GateTool::new());
    session.register_tool(gate.clone()).expect("register tool");
    gateway.push(tool_calls(&[("gate", json!({}))]));
    gateway.push(text_reply("xong"));

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let running = {
        let (session, turn) = (Arc::clone(&session), turn.clone());
        let gateway = Arc::new(gateway.clone());
        tokio::spawn(async move { session.run_turn(&turn, gateway).await })
    };
    gate.started.notified().await;
    during(&session, &turn);
    gate.release.notify_one();
    let outcome = running.await.expect("join").expect("run turn");
    (session, outcome)
}

#[tokio::test]
async fn a_paused_turn_ends_after_the_step_and_the_next_turn_goes_on() {
    let gateway = ScriptedGateway::new();
    let (session, outcome) = turn_with_tool(&gateway, |session, turn| {
        session.pause_turn(turn, true).expect("pause");
    })
    .await;
    assert_eq!(outcome.state, TurnState::Completed);
    assert_eq!(outcome.stop_reason, STOP_REASON_PAUSED);
    assert_eq!(gateway.requests().len(), 1, "no model call after the tool");

    let next = session
        .prompt(text("làm tiếp"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&next, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.stop_reason, "end_turn");
    assert_eq!(gateway.requests().len(), 2);
}

#[tokio::test]
async fn a_withdrawn_pause_does_not_stop_the_turn() {
    let gateway = ScriptedGateway::new();
    let (_session, outcome) = turn_with_tool(&gateway, |session, turn| {
        session.pause_turn(turn, true).expect("pause");
        session.pause_turn(turn, false).expect("withdraw");
    })
    .await;
    assert_eq!(outcome.stop_reason, "end_turn");
    assert_eq!(gateway.requests().len(), 2);
}
