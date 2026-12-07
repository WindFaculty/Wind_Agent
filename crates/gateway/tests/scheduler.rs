mod common;

use std::time::Duration;

use common::{Adapter, fixture};
use tokio_util::sync::CancellationToken;
use windagent_gateway::ModelEvent;
use windagent_protocol::v3::Protocol;

#[tokio::test]
async fn usage_record_carries_call_identity_latency_and_tokens_once() {
    let fixture = fixture(Adapter::Chat, "text", Duration::from_secs(5)).await;
    let request = common::request(&fixture);
    let call_id = request.call_id.clone();
    let (events, error) =
        common::collect(fixture.gateway.stream(request, CancellationToken::new())).await;
    assert!(error.is_none());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ModelEvent::Finish { .. }))
    );

    let records = fixture.usage.records();
    assert_eq!(records.len(), 1, "one record per call_id");
    let record = &records[0];
    assert_eq!(record.call_id, call_id);
    assert_eq!(record.provider_id, fixture.provider_id);
    assert_eq!(record.model_id, fixture.model_id);
    assert_eq!(record.protocol, Some(Protocol::OpenaiChat));
    assert!(record.started_ms > 0);
    assert!(record.ended_ms >= record.started_ms);
    let first_byte = record.first_byte_ms.expect("first byte latency");
    assert!(first_byte < record.ended_ms - record.started_ms + 1);
    assert_eq!(record.input_tokens, Some(3));
    assert_eq!(record.output_tokens, Some(5));
    assert!(record.error.is_none());
}

#[tokio::test]
async fn a_provider_without_usage_records_unknown_tokens_instead_of_guessing() {
    let fixture = fixture(Adapter::Chat, "reasoning", Duration::from_secs(5)).await;
    let (_, error) = common::collect(
        fixture
            .gateway
            .stream(common::request(&fixture), CancellationToken::new()),
    )
    .await;
    assert!(error.is_none());
    let records = fixture.usage.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].input_tokens, None);
    assert_eq!(records[0].output_tokens, None);
    assert_eq!(records[0].reasoning_tokens, None);
}
