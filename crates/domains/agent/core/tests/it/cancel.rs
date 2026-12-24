use windagent_agent_testkit as common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use windagent_policy_api::PermissionResolvedBy;
use windagent_session_api::{ContentBlock, SessionUpdate, TurnState};

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

#[tokio::test]
async fn cancel_during_run_command_kills_the_job_and_ends_the_turn() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "run_command",
        json!({"command": "ping -n 30 127.0.0.1", "shell": "cmd"}),
    )]));
    let turn = session
        .prompt(text("chạy ping"), None)
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(3), || {
            sink.updates().iter().any(|update| {
                matches!(
                    &update.update,
                    SessionUpdate::ToolCall { tool, .. } if tool == "run_command"
                )
            })
        })
        .await,
        "run_command did not start"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = Instant::now();
    session.cancel(Some(&turn)).await.expect("cancel");
    let outcome = handle.await.expect("join").expect("run");
    assert_eq!(outcome.state, TurnState::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel took {:?}",
        started.elapsed()
    );
    assert!(sink.updates().iter().any(|update| matches!(
        &update.update,
        SessionUpdate::ToolCallUpdate {
            status: windagent_session_api::ToolStatus::Cancelled,
            ..
        }
    )));
}

#[tokio::test]
async fn cancel_while_waiting_for_approval_resolves_the_question_as_cancelled() {
    let fixture = fixture(&[(".env", "SECRET=1\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("read_file", json!({"path": ".env"}))]));
    let turn = session
        .prompt(text("đọc bí mật"), None)
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(3), || !permission_events(&sink)
            .is_empty())
        .await,
        "permission request missing"
    );
    session.cancel(Some(&turn)).await.expect("cancel");
    let outcome = handle.await.expect("join").expect("run");
    assert_eq!(outcome.state, TurnState::Cancelled);
    assert!(sink.updates().iter().any(|update| matches!(
        &update.update,
        SessionUpdate::PermissionResolved {
            by: PermissionResolvedBy::Cancel,
            ..
        }
    )));
}

#[tokio::test]
async fn double_cancel_is_idempotent_and_emits_one_turn_completed() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.stall();
    let turn = session.prompt(text("chờ"), None).await.expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(2), || gateway.call_count() == 1).await,
        "model call did not start"
    );
    let first = session.cancel(Some(&turn)).await.expect("first cancel");
    assert_eq!(first, TurnState::CancelRequested);
    let second = session.cancel(Some(&turn)).await.expect("second cancel");
    assert!(matches!(
        second,
        TurnState::CancelRequested | TurnState::Cancelled
    ));
    let outcome = handle.await.expect("join").expect("run");
    assert_eq!(outcome.state, TurnState::Cancelled);
    assert_eq!(turn_completed(&sink).len(), 1);
    let third = session.cancel(Some(&turn)).await.expect("third cancel");
    assert_eq!(third, TurnState::Cancelled);
    assert_eq!(turn_completed(&sink).len(), 1);
}
