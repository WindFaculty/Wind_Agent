use windagent_agent_testkit as common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::item::Item;
use windagent_gateway::{FinishReason, GatewayError, ModelEvent, ModelGateway, ModelRequest};
use windagent_session_api::{ContentBlock, SessionUpdate, TurnState};
use windagent_types::ErrorCode;

const STEER_TEXT: &str = "dừng lại và báo cáo";

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

fn has_steer_message(session: &windagent_agent::session::Session) -> bool {
    session.items().expect("items").iter().any(|(_, item)| {
        matches!(
            item,
            Item::UserMessage { content, .. }
                if content.iter().any(|block| matches!(
                    block,
                    ContentBlock::Text { text } if text == STEER_TEXT
                ))
        )
    })
}

fn has_steer_update(sink: &windagent_agent_api::sink::MemorySink) -> bool {
    sink.updates().iter().any(|notification| {
        matches!(
            &notification.update,
            SessionUpdate::UserMessage { content, .. }
                if content.iter().any(|block| matches!(
                    block,
                    ContentBlock::Text { text } if text == STEER_TEXT
                ))
        )
    })
}

#[tokio::test]
async fn steer_during_tool_call_reaches_next_model_call_and_is_journaled() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gate = Arc::new(GateTool::new());
    session
        .register_tool(gate.clone())
        .expect("register gate tool");
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("gate", json!({}))]));
    gateway.push(text_reply("xong"));

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });

    gate.started.notified().await;
    assert!(
        session
            .steer(&turn, text(STEER_TEXT))
            .expect("steer accepted"),
        "steer during a running tool call must be accepted"
    );
    gate.release.notify_one();
    let outcome = handle.await.expect("join").expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        request_text(&requests[1]).contains(STEER_TEXT),
        "the next model request must include the steer: {}",
        request_text(&requests[1])
    );
    assert!(has_steer_update(&sink), "steer must emit user_message");
    assert!(
        has_steer_message(&session),
        "steer must be persisted as item"
    );

    session.flush().await.expect("flush");
    let events = read_jsonl(&fixture.log_path);
    assert!(
        events.iter().any(|event| {
            serde_json::to_string(event)
                .map(|text| text.contains(STEER_TEXT))
                .unwrap_or(false)
        }),
        "steer must be journaled in the event log"
    );
}

struct GatedGateway {
    requests: Mutex<Vec<ModelRequest>>,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    calls: AtomicUsize,
}

impl GatedGateway {
    fn new() -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            entered: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
            calls: AtomicUsize::new(0),
        }
    }
}

impl ModelGateway for GatedGateway {
    fn stream(
        &self,
        req: ModelRequest,
        _cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        self.requests.lock().expect("requests").push(req);
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let stream: BoxStream<'static, Result<ModelEvent, GatewayError>> = if call == 0 {
            let entered = Arc::clone(&self.entered);
            let release = Arc::clone(&self.release);
            let first = futures_util::stream::once(async move {
                entered.notify_one();
                Ok(ModelEvent::TextDelta("xong".to_string()))
            });
            let second = futures_util::stream::once(async move {
                release.notified().await;
                Ok(ModelEvent::Finish {
                    reason: FinishReason::Stop,
                })
            });
            Box::pin(first.chain(second))
        } else {
            Box::pin(futures_util::stream::iter(text_reply("xong lần hai")))
        };
        stream
    }
}

#[tokio::test]
async fn steer_about_to_finish_continues_the_turn_with_one_more_model_call() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = Arc::new(GatedGateway::new());

    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::clone(&gateway);
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });

    gateway.entered.notified().await;
    assert!(
        session
            .steer(&turn, text(STEER_TEXT))
            .expect("steer accepted"),
        "steer while the final answer streams must be accepted"
    );
    gateway.release.notify_one();
    let outcome = handle.await.expect("join").expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let requests = gateway.requests.lock().expect("requests").clone();
    assert_eq!(
        requests.len(),
        2,
        "the queued steer must trigger one more model call"
    );
    assert!(
        request_text(&requests[1]).contains(STEER_TEXT),
        "the extra model call must see the steer: {}",
        request_text(&requests[1])
    );
    assert!(has_steer_update(&sink));
    assert!(has_steer_message(&session));
}

#[tokio::test]
async fn steer_after_turn_end_returns_false_and_empty_content_is_invalid() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    assert!(
        !session
            .steer(&windagent_types::TurnId::from("unknown"), text("x"))
            .expect("steer"),
        "no active turn must return false"
    );
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    assert!(
        !session
            .steer(&turn, text(STEER_TEXT))
            .expect("steer after end"),
        "a finished turn must reject steers"
    );
    assert!(matches!(
        session.steer(&turn, Vec::new()),
        Err(SessionError::Code(ErrorCode::InvalidParams))
    ));
    assert!(matches!(
        session.steer(&turn, text("   \n ")),
        Err(SessionError::Code(ErrorCode::InvalidParams))
    ));
}

#[tokio::test]
async fn steer_is_dropped_on_cancel_and_absent_from_the_next_turn() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.stall();
    let turn = session
        .prompt(text("làm việc"), None)
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let turn_for_task = turn.clone();
    let handle =
        tokio::spawn(async move { run_session.run_turn(&turn_for_task, run_gateway).await });

    assert!(
        wait_for(Duration::from_secs(2), || gateway.call_count() == 1).await,
        "model call did not start"
    );
    assert!(
        session
            .steer(&turn, text(STEER_TEXT))
            .expect("steer accepted"),
        "steer during the model call must be accepted"
    );
    session.cancel(Some(&turn)).await.expect("cancel");
    let outcome = handle.await.expect("join").expect("run turn");
    assert_eq!(outcome.state, TurnState::Cancelled);
    assert!(!has_steer_update(&sink), "cancelled turn drops the steer");
    assert!(!has_steer_message(&session));

    gateway.push(text_reply("lượt mới"));
    let next_turn = session
        .prompt(text("làm việc tiếp"), None)
        .await
        .expect("next prompt");
    let outcome = session
        .run_turn(&next_turn, Arc::new(gateway.clone()))
        .await
        .expect("next turn");
    assert_eq!(outcome.state, TurnState::Completed);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    let next_request = request_text(&requests[1]);
    assert!(
        !next_request.contains(STEER_TEXT),
        "dropped steer must not leak into the next turn: {next_request}"
    );
    assert!(!has_steer_update(&sink));
    assert!(!has_steer_message(&session));
}
