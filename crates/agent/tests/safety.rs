mod common;

use common::*;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use windagent_agent::{Item, SafetyGuard, SafetyOutcome, Session};
use windagent_policy::{Action, Decision};
use windagent_protocol::v3::{ContentBlock, ToolCallId, TurnId, TurnState};

struct Guard {
    calls: AtomicUsize,
    allow: bool,
}

impl SafetyGuard for Guard {
    fn judge<'a>(
        &'a self,
        _: &'a Session,
        _: &'a Action,
        decision: &'a Decision,
        _: &'a Value,
        _: &'a str,
        _: &'a ToolCallId,
        _: &'a TurnId,
    ) -> futures_util::future::BoxFuture<'a, SafetyOutcome> {
        assert!(!matches!(decision, Decision::Deny { .. }));
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if self.allow {
                SafetyOutcome::Allow
            } else {
                SafetyOutcome::Block("không phù hợp".into())
            }
        })
    }
}

async fn run(
    fixture: &Fixture,
    allow: bool,
    batches: &[Vec<(&str, Value)>],
    expected_calls: usize,
    state: TurnState,
) -> Vec<Item> {
    let (session, sink) = new_session(fixture, "mock").await;
    let guard = Arc::new(Guard {
        calls: AtomicUsize::new(0),
        allow,
    });
    session.set_safety_guard(guard.clone());
    let gateway = ScriptedGateway::new();
    for batch in batches {
        gateway.push(tool_calls(batch));
    }
    gateway.push(text_reply("Xong"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "Kiểm tra".into(),
            }],
            None,
        )
        .await
        .unwrap();
    let outcome = tokio::time::timeout(
        Duration::from_secs(15),
        session.run_turn(&turn, Arc::new(gateway)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(permission_events(&sink).is_empty());
    assert_eq!(guard.calls.load(Ordering::SeqCst), expected_calls);
    assert_eq!(outcome.state, state);
    session
        .items()
        .unwrap()
        .into_iter()
        .map(|(_, item)| item)
        .collect()
}

#[tokio::test]
async fn tc_g7_007_protected_path_never_reaches_allow_guard() {
    let fixture = fixture(&[(".git/config", "fixture")]);
    let items = run(
        &fixture,
        true,
        &[vec![("read_file", json!({"path":".git/config"}))]],
        0,
        TurnState::Completed,
    )
    .await;
    assert!(items.iter().any(|item| matches!(item, Item::ToolResult {is_error:true,text,..} if text.contains("Bị chặn bởi chính sách"))),"{items:?}");
}

fn cmd(command: &str) -> (&'static str, Value) {
    ("run_command", json!({"command":command,"shell":"cmd"}))
}

#[tokio::test]
async fn auto_allows_policy_allow_and_ask_without_broker() {
    let fixture = fixture(&[]);
    let items = run(
        &fixture,
        true,
        &[vec![
            cmd("ver"),
            (
                "run_command",
                json!({"command":"echo g7-allowed","shell":"cmd","network":true}),
            ),
        ]],
        2,
        TurnState::Completed,
    )
    .await;
    assert!(items.iter().any(|item| matches!(item, Item::ToolResult {text,is_error:false,..} if text.contains("g7-allowed"))),"{items:?}");
}

#[tokio::test]
async fn git_status_bypasses_guard() {
    let fixture = fixture(&[]);
    let items = run(
        &fixture,
        false,
        &[vec![cmd("git status")]],
        0,
        TurnState::Completed,
    )
    .await;
    assert!(
        items
            .iter()
            .any(|item| matches!(item,Item::ToolResult {text,..} if !text.contains("Bị chặn")))
    );
}

#[tokio::test]
async fn auto_stops_after_three_blocks_across_batches_and_resets_on_fast_path() {
    let fixture = fixture(&[]);
    let items = run(
        &fixture,
        false,
        &[
            vec![cmd("ver"), cmd("echo ok"), cmd("ver")],
            vec![cmd("ver"), cmd("ver"), cmd("ver")],
        ],
        4,
        TurnState::Failed,
    )
    .await;
    assert_eq!(items.iter().filter(|item| matches!(item, Item::ToolResult {text,is_error:true,..} if text.contains("Bị chặn bởi auto mode: không phù hợp"))).count(),4);
    assert!(items.iter().any(|item| matches!(item, Item::Error {message,..} if message.contains("bị chặn liên tiếp 3 lần"))));
}
