mod common;

use std::time::{Duration, Instant};

use common::{Adapter, finishes, fixture, last_usage, text_of};
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{FinishReason, GatewayError, ModelEvent};

#[tokio::test]
async fn responses_text_streams_incrementally_and_reports_usage() {
    let fixture = fixture(Adapter::Responses, "text", Duration::from_secs(5)).await;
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
    assert_eq!(usage.reasoning, Some(2));
    assert_eq!(usage.cache_read, Some(1));
    assert_eq!(finishes(&events), vec![FinishReason::Stop]);
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::Started {
            provider_request_id: Some(id),
            ..
        } if id == "resp_mock"
    )));
}

#[tokio::test]
async fn responses_function_call_arguments_split_across_five_chunks_form_valid_json() {
    let fixture = fixture(Adapter::Responses, "tools", Duration::from_secs(5)).await;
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
            if id == "call_resp" && name == "get_weather"
    )));
    let parsed: serde_json::Value =
        serde_json::from_str(&common::arguments_of(&events)).expect("valid JSON");
    assert_eq!(parsed["city"], "Shanghai");
    assert_eq!(parsed["note"], "split across chunks");
    assert_eq!(finishes(&events), vec![FinishReason::ToolCalls]);
    assert_eq!(last_usage(&events).map(|usage| usage.input), Some(7));
}

#[tokio::test]
async fn responses_output_item_done_supplies_arguments_when_no_deltas_arrive() {
    let fixture = fixture(Adapter::Responses, "tools-done", Duration::from_secs(5)).await;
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
            if id == "call_done" && name == "get_weather"
    )));
    let parsed: serde_json::Value =
        serde_json::from_str(&common::arguments_of(&events)).expect("valid JSON");
    assert_eq!(parsed["city"], "Done");
    assert_eq!(finishes(&events), vec![FinishReason::ToolCalls]);
}

#[tokio::test]
async fn responses_reasoning_summary_deltas_are_separate_from_text() {
    let fixture = fixture(Adapter::Responses, "reasoning", Duration::from_secs(5)).await;
    let (events, error) = common::collect(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    )
    .await;
    assert!(error.is_none());
    assert_eq!(common::reasoning_of(&events), "think-1 think-2");
    assert_eq!(text_of(&events), "answer");
}

#[tokio::test]
async fn responses_failed_event_becomes_a_provider_error() {
    let fixture = fixture(Adapter::Responses, "failed", Duration::from_secs(5)).await;
    let (events, error) = common::collect(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    )
    .await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ModelEvent::Started { .. }))
    );
    assert_eq!(error, Some(GatewayError::Server { status: 500 }));
    assert_eq!(fixture.server.mock.request_count(), 1);
}

#[tokio::test]
async fn responses_unauthorized_is_an_auth_error_without_retry() {
    let fixture = fixture(Adapter::Responses, "401", Duration::from_secs(5)).await;
    let (_, error) = common::collect(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    )
    .await;
    assert_eq!(error, Some(GatewayError::Auth));
    assert_eq!(fixture.server.mock.request_count(), 1);
}
