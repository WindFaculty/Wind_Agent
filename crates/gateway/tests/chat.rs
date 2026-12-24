mod common;

use std::time::{Duration, Instant};

use common::{Adapter, finishes, fixture, fixture_with_config, last_usage, reasoning_of, text_of};
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{FinishReason, GatewayError, ModelEvent};

fn token() -> CancellationToken {
    CancellationToken::new()
}

#[tokio::test]
async fn text_deltas_arrive_incrementally_before_the_stream_ends() {
    let fixture = fixture(Adapter::Chat, "text", Duration::from_secs(5)).await;
    let mut stream = Box::pin(fixture.gateway.stream(common::request(&fixture), token()));
    let started = Instant::now();
    let mut stamps = Vec::new();
    let mut text = String::new();
    let mut finished = None;
    while let Some(item) = stream.next().await {
        match item.expect("stream") {
            ModelEvent::TextDelta(delta) => {
                stamps.push(started.elapsed());
                text.push_str(&delta);
            }
            ModelEvent::Finish { reason } => finished = Some(reason),
            _ => {}
        }
    }
    assert_eq!(text, "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(stamps.len(), 5);
    assert_eq!(finished, Some(FinishReason::Stop));
    assert!(
        stamps[0] < started.elapsed(),
        "first delta must precede the end"
    );
    assert!(
        started.elapsed() - stamps[0] >= Duration::from_millis(100),
        "deltas were buffered: first={:?}",
        stamps[0]
    );
    assert!(stamps.windows(2).all(|pair| pair[0] < pair[1]));
}

#[tokio::test]
async fn tool_call_split_across_five_chunks_reassembles_to_valid_json() {
    let fixture = fixture(Adapter::Chat, "tools", Duration::from_secs(5)).await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none());
    let start = events
        .iter()
        .find_map(|event| match event {
            ModelEvent::ToolCallStart { index, id, name } => {
                Some((*index, id.clone(), name.clone()))
            }
            _ => None,
        })
        .expect("tool call start");
    assert_eq!(
        start,
        (0, "call_abc".to_string(), "get_weather".to_string())
    );
    let arguments = common::arguments_of(&events);
    let parsed: serde_json::Value = serde_json::from_str(&arguments).expect("valid JSON");
    assert_eq!(parsed["city"], "Shanghai");
    assert_eq!(parsed["unit"], "c");
    assert_eq!(parsed["note"], "split across chunks");
    assert_eq!(finishes(&events), vec![FinishReason::ToolCalls]);
}

#[tokio::test]
async fn reasoning_fields_are_emitted_separately_from_text() {
    let fixture = fixture(Adapter::Chat, "reasoning", Duration::from_secs(5)).await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none());
    assert_eq!(reasoning_of(&events), "think-1 think-2");
    assert_eq!(text_of(&events), "answer");
}

#[tokio::test]
async fn usage_and_finish_are_emitted_for_a_normal_stream() {
    let fixture = fixture(Adapter::Chat, "text", Duration::from_secs(5)).await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none());
    let usage = last_usage(&events).expect("usage");
    assert_eq!(usage.input, 3);
    assert_eq!(usage.output, 5);
    assert_eq!(finishes(&events), vec![FinishReason::Stop]);
}

#[tokio::test]
async fn only_the_first_finish_reason_is_emitted() {
    let fixture = fixture(Adapter::Chat, "double-finish", Duration::from_secs(5)).await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none());
    assert_eq!(finishes(&events), vec![FinishReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn error_scenarios_classify_to_expected_gateway_classes() {
    type Check = fn(&GatewayError) -> bool;
    let cases: &[(&str, Check)] = &[
        ("403-expired", |error| matches!(error, GatewayError::Auth)),
        ("403-quota", |error| {
            matches!(error, GatewayError::AccountQuota { status: 403 })
        }),
        ("402", |error| {
            matches!(error, GatewayError::AccountQuota { status: 402 })
        }),
        ("404-model", |error| {
            matches!(error, GatewayError::Client { status: 404, .. })
                && error.is_model_unavailable()
        }),
        ("400-needs-tools", |error| {
            matches!(error, GatewayError::Client { status: 400, .. })
                && error.is_model_unavailable()
        }),
        ("400-context", |error| {
            matches!(error, GatewayError::Client { status: 400, .. })
                && !error.is_model_unavailable()
                && !error.is_failoverable()
        }),
        ("400-provider-wrapped", |error| {
            matches!(error, GatewayError::Overloaded { retry_after: None })
        }),
        ("429-wrapped", |error| {
            matches!(
                error,
                GatewayError::RateLimited { retry_after }
                    if *retry_after == Duration::from_secs(60)
            )
        }),
        ("200-error-json", |error| {
            matches!(error, GatewayError::Overloaded { retry_after: None })
        }),
        ("200-empty", |error| {
            matches!(error, GatewayError::Server { status: 0 })
        }),
        ("200-finish-no-content", |error| {
            matches!(error, GatewayError::Server { status: 0 })
        }),
        ("200-html", |error| {
            matches!(
                error,
                GatewayError::Network(message) if message.contains("không phải SSE")
            )
        }),
    ];
    for (scenario, check) in cases {
        let fixture = fixture(Adapter::Chat, scenario, Duration::from_secs(5)).await;
        let (events, error) =
            common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
        let error = error.unwrap_or_else(|| panic!("{scenario}: expected an error"));
        assert!(check(&error), "{scenario}: unexpected class {error:?}");
        assert!(
            finishes(&events).is_empty(),
            "{scenario}: must not emit Finish: {events:?}"
        );
        let records = fixture.usage.records();
        assert_eq!(records.len(), 1, "{scenario}");
        assert!(
            records[0].error.is_some(),
            "{scenario}: recorded as success"
        );
        if scenario.starts_with("200-") {
            let entry = fixture
                .gateway
                .list()
                .into_iter()
                .find(|entry| entry.provider_id == fixture.provider_id)
                .expect("catalog entry");
            assert_eq!(
                entry.health.as_ref().map(|health| health.state),
                Some(windagent_gateway_api::HealthState::Degraded),
                "{scenario}: empty/invalid 200 must not count as a breaker success"
            );
        }
    }
}

#[tokio::test]
async fn tool_call_only_200_stream_succeeds() {
    let fixture = fixture(Adapter::Chat, "200-tools-only", Duration::from_secs(5)).await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ModelEvent::ToolCallStart { .. })),
        "{events:?}"
    );
    assert_eq!(finishes(&events), vec![FinishReason::ToolCalls]);
}

#[tokio::test]
async fn unauthorized_response_is_an_auth_error() {
    let fixture = fixture(Adapter::Chat, "401", Duration::from_secs(5)).await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(
        events
            .iter()
            .all(|e| matches!(e, ModelEvent::Retrying { .. }))
    );
    assert_eq!(error, Some(GatewayError::Auth));
    assert_eq!(fixture.server.mock.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn rate_limit_with_retry_after_seven_waits_then_succeeds() {
    let fixture = fixture(Adapter::Chat, "retry7", Duration::from_secs(5)).await;
    let started = tokio::time::Instant::now();
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none(), "{error:?}");
    assert!(started.elapsed() >= Duration::from_secs(7));
    assert_eq!(fixture.server.mock.request_count(), 2);
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(fixture.usage.records().len(), 1);
    assert!(fixture.usage.records()[0].error.is_none());
}

#[tokio::test(start_paused = true)]
async fn retry_after_below_the_floor_waits_five_seconds() {
    let fixture = fixture(Adapter::Chat, "retry1", Duration::from_secs(5)).await;
    let started = tokio::time::Instant::now();
    let (_, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none(), "{error:?}");
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(fixture.server.mock.request_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn three_overloaded_attempts_fail_with_exactly_three_requests() {
    let fixture = fixture(Adapter::Chat, "503", Duration::from_secs(5)).await;
    let started = tokio::time::Instant::now();
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    let retrying: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, ModelEvent::Retrying { .. }))
        .collect();
    assert_eq!(retrying.len(), 2);
    assert_eq!(events.len(), retrying.len());
    assert_eq!(error, Some(GatewayError::Overloaded { retry_after: None }));
    assert_eq!(fixture.server.mock.request_count(), 3);
    assert!(started.elapsed() >= Duration::from_secs(20));
    let records = fixture.usage.records();
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].error,
        Some(windagent_gateway_api::CallFailure::ProviderOverloaded)
    );
}

#[tokio::test(start_paused = true)]
async fn a_stall_before_the_first_byte_retries_once_then_succeeds() {
    let fixture = fixture(Adapter::Chat, "stall-first", Duration::from_millis(200)).await;
    let started = tokio::time::Instant::now();
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(fixture.server.mock.request_count(), 2);
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert!(
        started.elapsed() >= Duration::from_secs(5),
        "a retry waits the first backoff"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        ModelEvent::Retrying {
            attempt: 2,
            max_attempts: Some(3),
            delay_ms: 5000,
            ..
        }
    )));
    let attempts = fixture.usage.attempts();
    assert_eq!(attempts.len(), 1);
    assert_eq!(
        attempts[0].error,
        Some(windagent_gateway_api::CallFailure::Timeout)
    );
    let records = fixture.usage.records();
    assert_eq!(records.len(), 1);
    assert!(records[0].error.is_none());
}

#[tokio::test(start_paused = true)]
async fn configured_max_attempts_and_first_byte_timeout_bound_stalled_calls() {
    let fixture = common::fixture_with_config(Adapter::Chat, "503", |config| {
        config
            .with_idle_timeout(Duration::from_secs(5))
            .with_first_byte_timeout(Duration::from_secs(2))
            .with_max_attempts(2)
    })
    .await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert_eq!(error, Some(GatewayError::Overloaded { retry_after: None }));
    assert_eq!(fixture.server.mock.request_count(), 2);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                ModelEvent::Retrying {
                    attempt: 2,
                    max_attempts: Some(2),
                    ..
                }
            ))
            .count(),
        1
    );
    assert_eq!(fixture.usage.attempts().len(), 1);
    assert_eq!(fixture.usage.records().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_stall_after_the_first_event_times_out_without_retrying() {
    let fixture = fixture(Adapter::Chat, "stall", Duration::from_millis(200)).await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert_eq!(text_of(&events), "first ");
    assert_eq!(error, Some(GatewayError::Timeout));
    assert_eq!(fixture.server.mock.request_count(), 1);
}

#[tokio::test]
async fn cancellation_returns_quickly_and_closes_the_connection() {
    let fixture = fixture(Adapter::Chat, "forever", Duration::from_secs(5)).await;
    let cancel = CancellationToken::new();
    let mut stream = Box::pin(
        fixture
            .gateway
            .stream(common::request(&fixture), cancel.clone()),
    );
    loop {
        match stream.next().await {
            Some(Ok(ModelEvent::TextDelta(_))) => break,
            Some(Ok(_)) => {}
            other => panic!("expected a text delta, got {other:?}"),
        }
    }

    let cancelled_at = Instant::now();
    cancel.cancel();
    let mut result = None;
    while let Some(item) = stream.next().await {
        if let Err(error) = item {
            result = Some(error);
            break;
        }
    }
    let elapsed = cancelled_at.elapsed();
    assert_eq!(result, Some(GatewayError::Cancelled));
    assert!(
        elapsed < Duration::from_millis(100),
        "cancel took {elapsed:?}"
    );

    let mut observed = false;
    for _ in 0..100 {
        if fixture.server.mock.disconnect_count() > 0 {
            observed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(observed, "mock never observed the disconnect");
}

#[tokio::test(start_paused = true)]
async fn circuit_breaker_opens_after_five_failures() {
    let fixture = fixture(Adapter::Chat, "503", Duration::from_secs(1)).await;
    let (_, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert_eq!(error, Some(GatewayError::Overloaded { retry_after: None }));
    assert_eq!(fixture.server.mock.request_count(), 3);

    let (_, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert_eq!(error, Some(GatewayError::Overloaded { retry_after: None }));
    assert_eq!(
        fixture.server.mock.request_count(),
        5,
        "the fifth failure opens the breaker and stops retrying"
    );

    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(
        events
            .iter()
            .all(|e| matches!(e, ModelEvent::Retrying { .. }))
    );
    assert!(matches!(
        error,
        Some(GatewayError::Overloaded {
            retry_after: Some(_)
        })
    ));
    assert_eq!(
        fixture.server.mock.request_count(),
        5,
        "an open breaker must not reach the provider"
    );
    assert_eq!(
        fixture.usage.records().len(),
        3,
        "one usage record per call, even when rejected"
    );
}

#[tokio::test]
async fn every_protocol_sends_the_configured_auth_header() {
    for (adapter, expected) in [
        (Adapter::Chat, "Bearer test-key"),
        (Adapter::Responses, "Bearer test-key"),
        (Adapter::Messages, "test-key"),
    ] {
        let fixture = fixture(adapter, "text", Duration::from_secs(5)).await;
        let _ = common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
        let auth = fixture
            .server
            .mock
            .auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(auth.first().map(String::as_str), Some(expected));
    }
}

#[tokio::test(start_paused = true)]
async fn retry_budget_recovers_after_six_consecutive_overloaded_responses() {
    // 6 consecutive 503s cross the default 5-failure circuit breaker threshold,
    // exercising both backoff retries and waiting out the breaker cooldown.
    let fixture = fixture_with_config(Adapter::Chat, "503-six", |config| {
        config
            .with_idle_timeout(Duration::from_secs(5))
            .with_retry_budget(Duration::from_secs(600))
            .with_retry_backoff(Duration::from_millis(20), Duration::from_millis(100))
    })
    .await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(fixture.server.mock.request_count(), 7);
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    let entry = fixture
        .gateway
        .list()
        .into_iter()
        .find(|entry| entry.provider_id == fixture.provider_id)
        .expect("catalog entry");
    assert_eq!(
        entry.health.as_ref().map(|health| health.state),
        Some(windagent_gateway_api::HealthState::Healthy),
        "successful half-open probe must close the breaker"
    );
}

#[tokio::test(start_paused = true)]
async fn retry_budget_exhausted_returns_original_error_class() {
    let fixture = fixture_with_config(Adapter::Chat, "503", |config| {
        config
            .with_idle_timeout(Duration::from_secs(5))
            .with_retry_budget(Duration::from_millis(120))
            .with_retry_backoff(Duration::from_millis(50), Duration::from_millis(100))
    })
    .await;
    let (events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), token())).await;
    assert!(
        events
            .iter()
            .all(|e| matches!(e, ModelEvent::Retrying { .. }))
    );
    assert_eq!(error, Some(GatewayError::Overloaded { retry_after: None }));
    assert!(
        fixture.server.mock.request_count() >= 1,
        "at least one attempt must run before budget exhaustion"
    );
    assert_eq!(fixture.usage.records().len(), 1);
    assert_eq!(
        fixture.usage.records()[0].error,
        Some(windagent_gateway_api::CallFailure::ProviderOverloaded)
    );
}

#[tokio::test]
async fn retry_budget_wait_is_interrupted_promptly_by_cancellation() {
    let fixture = fixture_with_config(Adapter::Chat, "503", |config| {
        config
            .with_idle_timeout(Duration::from_secs(5))
            .with_retry_budget(Duration::from_secs(600))
            .with_retry_backoff(Duration::from_secs(30), Duration::from_secs(60))
    })
    .await;
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let mock = fixture.server.mock.clone();
    tokio::spawn(async move {
        for _ in 0..100 {
            if mock.request_count() >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel_trigger.cancel();
    });
    let started = Instant::now();
    let (_events, error) =
        common::collect(fixture.gateway.stream(common::request(&fixture), cancel)).await;
    assert_eq!(error, Some(GatewayError::Cancelled));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancellation took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn first_byte_timeout_is_distinct_from_chunk_idle_timeout() {
    // Headers arrive immediately, then first body chunk arrives after 160 ms:
    // longer than idle (80 ms) but shorter than first_byte (500 ms) -> success.
    let ok_fixture = fixture_with_config(Adapter::Chat, "slow-first-byte", |config| {
        config
            .with_idle_timeout(Duration::from_millis(80))
            .with_first_byte_timeout(Duration::from_millis(500))
    })
    .await;
    let (events, error) = common::collect(
        ok_fixture
            .gateway
            .stream(common::request(&ok_fixture), token()),
    )
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 ");
    assert_eq!(ok_fixture.server.mock.request_count(), 1);

    // Same timeouts, but after the first chunk arrives at 160 ms the body stalls:
    // between-chunk idle timeout (80 ms) must fire promptly rather than waiting 500 ms.
    let stall_fixture = fixture_with_config(Adapter::Chat, "slow-first-then-stall", |config| {
        config
            .with_idle_timeout(Duration::from_millis(80))
            .with_first_byte_timeout(Duration::from_millis(500))
    })
    .await;
    let started = Instant::now();
    let (events, error) = common::collect(
        stall_fixture
            .gateway
            .stream(common::request(&stall_fixture), token()),
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(text_of(&events), "first ");
    assert_eq!(error, Some(GatewayError::Timeout));
    assert!(
        elapsed < Duration::from_millis(450),
        "chunk idle timeout should fire well before first_byte_timeout, took {elapsed:?}"
    );
}
