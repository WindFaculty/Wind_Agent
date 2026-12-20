mod common;

use std::time::{Duration, Instant};

use common::{Adapter, finishes, fixture, last_usage, text_of};
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{FinishReason, GatewayError, ModelEvent};

#[tokio::test]
async fn messages_text_streams_incrementally_and_combines_usage() {
    let fixture = fixture(Adapter::Messages, "text", Duration::from_secs(5)).await;
    let mut stream = Box::pin(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    );
    let started = Instant::now();
    let mut stamps = Vec::new();
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        let event = item.expect("stream");
        if matches!(event, ModelEvent::TextDelta(_)) {
            stamps.push(started.elapsed());
        }
        events.push(event);
    }
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(stamps.len(), 5);
    assert!(
        started.elapsed() - stamps[0] >= Duration::from_millis(60),
        "deltas were buffered: first={:?}",
        stamps[0]
    );
    let usage = last_usage(&events).expect("usage");
    assert_eq!(usage.input, 3);
    assert_eq!(usage.output, 5);
    assert_eq!(finishes(&events), vec![FinishReason::Stop]);
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::Started {
            provider_request_id: Some(id),
            ..
        } if id == "msg_mock"
    )));
}

#[tokio::test]
async fn messages_tool_input_split_across_five_chunks_forms_valid_json() {
    let fixture = fixture(Adapter::Messages, "tools", Duration::from_secs(5)).await;
    let (events, error) = common::collect(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    )
    .await;
    assert!(error.is_none());
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::ToolCallStart { index: 0, id, name }
            if id == "toolu_1" && name == "get_weather"
    )));
    let parsed: serde_json::Value =
        serde_json::from_str(&common::arguments_of(&events)).expect("valid JSON");
    assert_eq!(parsed["city"], "Shanghai");
    assert_eq!(parsed["note"], "split across chunks");
    assert_eq!(finishes(&events), vec![FinishReason::ToolCalls]);
}

#[tokio::test]
async fn messages_thinking_deltas_and_signature_are_preserved() {
    let fixture = fixture(Adapter::Messages, "thinking", Duration::from_secs(5)).await;
    let (events, error) = common::collect(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    )
    .await;
    // Reasoning-only streams have no user-visible content, so they now fail
    // with a transient provider error and emit no Finish event.
    assert_eq!(error, Some(GatewayError::Server { status: 0 }));
    assert_eq!(common::reasoning_of(&events), "think-1 think-2");
    let signature = events.iter().find_map(|event| match event {
        ModelEvent::ReasoningDelta {
            signature: Some(signature),
            ..
        } => Some(signature.as_str()),
        _ => None,
    });
    assert_eq!(signature, Some("sig-abc"));
    assert!(finishes(&events).is_empty(), "{events:?}");
    assert_eq!(fixture.server.mock.request_count(), 1);
}

#[tokio::test]
async fn messages_error_event_is_classified_and_not_retried() {
    let fixture = fixture(Adapter::Messages, "error", Duration::from_secs(5)).await;
    let (_, error) = common::collect(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    )
    .await;
    assert_eq!(error, Some(GatewayError::Overloaded { retry_after: None }));
    assert_eq!(fixture.server.mock.request_count(), 1);
}

#[tokio::test]
async fn messages_unauthorized_is_an_auth_error() {
    let fixture = fixture(Adapter::Messages, "401", Duration::from_secs(5)).await;
    let (_, error) = common::collect(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    )
    .await;
    assert_eq!(error, Some(GatewayError::Auth));
    assert_eq!(fixture.server.mock.request_count(), 1);
}
