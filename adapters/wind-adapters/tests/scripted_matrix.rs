//! G03-04/G03-14 provider contract matrix for the scripted adapter.
//!
//! Every scenario is deterministic and offline; the same suite exercises the
//! gateway in `tests/gateway_pipeline.rs`.

use std::collections::BTreeMap;
use wind_adapters::providers::{
    AdapterRequest, ProviderAdapter, ScriptedAdapter, ScriptedScenario, ScriptedStep, SinkOutcome,
    StreamSink,
};
use wind_model::catalog::ProviderProtocol;
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, FinishReason, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderInstanceId, Usage,
};

#[derive(Default)]
struct Collector {
    events: Vec<ModelStreamEvent>,
}

impl StreamSink for Collector {
    fn emit(&mut self, event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
        self.events.push(event);
        Ok(SinkOutcome::Continue)
    }
}

fn request(scenario: &str) -> AdapterRequest {
    AdapterRequest {
        request_id: format!("mreq_{scenario}"),
        provider_instance_id: ProviderInstanceId::new("scripted-main"),
        endpoint: None,
        protocol: ProviderProtocol::Scripted,
        model_id: "scripted/main".to_string(),
        provider_model_id: "scripted/v1".to_string(),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![wind_model::domain::ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tools: Vec::new(),
        structured_output: None,
        generation: Default::default(),
        provider_options: None,
        timeouts: Default::default(),
        attempt: 1,
    }
}

fn run(steps: Vec<ScriptedStep>) -> (Vec<ModelStreamEvent>, Option<ProviderError>) {
    let adapter = ScriptedAdapter::new("scripted", ScriptedScenario::new("test", steps));
    let mut collector = Collector::default();
    let result = adapter.stream(&request("test"), None, &mut collector, &CancelToken::new());
    (collector.events, result.err())
}

fn text_of(events: &[ModelStreamEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ModelStreamEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn text_simple_multiple_chunks_unicode_and_empty() {
    let (events, error) = run(vec![
        ScriptedStep::text("Hello"),
        ScriptedStep::text(" from"),
        ScriptedStep::text(" WindAgent"),
    ]);
    assert!(error.is_none());
    assert_eq!(text_of(&events), "Hello from WindAgent");
    assert!(events.iter().any(|event| matches!(
        event,
        ModelStreamEvent::Completed {
            finish_reason: FinishReason::Stop,
            ..
        }
    )));

    let (unicode, _) = run(vec![ScriptedStep::text("Xin chào 🌏")]);
    assert_eq!(text_of(&unicode), "Xin chào 🌏");

    let (empty, error) = run(vec![]);
    assert!(error.is_none());
    assert!(text_of(&empty).is_empty());
}

#[test]
fn tool_call_fragments_and_usage() {
    let (events, error) = run(vec![
        ScriptedStep::ToolCallStart {
            index: 0,
            provider_call_id: Some("call_1".to_string()),
            tool_name: "read_file".to_string(),
        },
        ScriptedStep::ToolCallArguments {
            index: 0,
            delta: "{\"path\":\"a.txt\"}".to_string(),
        },
        ScriptedStep::ToolCallEnd { index: 0 },
        ScriptedStep::Usage {
            usage: Usage {
                input_tokens: Some(3),
                output_tokens: None,
                ..Usage::default()
            },
        },
        ScriptedStep::Finish {
            reason: "tool_calls".to_string(),
        },
    ]);
    assert!(error.is_none());
    assert!(events
        .iter()
        .any(|event| matches!(event, ModelStreamEvent::ToolCallArgumentsDelta { .. })));
    assert!(events.iter().any(|event| matches!(
        event,
        ModelStreamEvent::UsageUpdate { usage } if usage.input_tokens == Some(3)
    )));
    // Partial usage must not be back-filled with zero.
    let last_usage = events
        .iter()
        .filter_map(|event| match event {
            ModelStreamEvent::UsageUpdate { usage } => Some(usage.clone()),
            ModelStreamEvent::Completed { usage, .. } => Some(usage.clone()),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert_eq!(last_usage.output_tokens, None);
    assert_eq!(last_usage.total_tokens, None);
}

#[test]
fn error_mapping_matrix() {
    for (steps, expected) in [
        (
            vec![ScriptedStep::RateLimit {
                retry_after_ms: Some(7),
            }],
            ProviderErrorKind::RateLimit,
        ),
        (
            vec![ScriptedStep::Timeout { delay_ms: 0 }],
            ProviderErrorKind::Timeout,
        ),
        (
            vec![ScriptedStep::ConnectionReset],
            ProviderErrorKind::Connection,
        ),
        (
            vec![ScriptedStep::MalformedChunk],
            ProviderErrorKind::MalformedResponse,
        ),
        (
            vec![ScriptedStep::Interrupt {
                text: "partial".to_string(),
            }],
            ProviderErrorKind::StreamInterrupted,
        ),
    ] {
        let (_, error) = run(steps);
        let error = error.expect("scenario must fail");
        assert_eq!(error.kind, expected);
        assert!(!error.message_safe.is_empty());
    }
}

#[test]
fn cancellation_stops_a_slow_stream() {
    let adapter = ScriptedAdapter::new("scripted", ScriptedScenario::slow("slow"));
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let timer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(30));
        token.cancel();
    });
    let mut collector = Collector::default();
    let started = std::time::Instant::now();
    let error = adapter
        .stream(&request("slow"), None, &mut collector, &cancel)
        .unwrap_err();
    timer.join().unwrap();
    assert_eq!(error.kind, ProviderErrorKind::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn every_builtin_scenario_is_available() {
    for id in ScriptedScenario::IDS {
        assert!(
            ScriptedScenario::builtin(id).is_some(),
            "missing builtin scenario {id}"
        );
    }
    assert!(ScriptedScenario::builtin("does-not-exist").is_none());
}

#[test]
fn duplicate_chunks_are_delivered_as_sent() {
    let (events, error) = run(vec![ScriptedStep::Duplicate {
        text: "Hello".to_string(),
    }]);
    assert!(error.is_none());
    assert_eq!(text_of(&events), "HelloHello");
}

#[test]
fn scenario_steps_are_declarative_and_serializable() {
    let scenario = ScriptedScenario::new(
        "custom",
        vec![
            ScriptedStep::text("a"),
            ScriptedStep::Finish {
                reason: "stop".to_string(),
            },
        ],
    );
    let raw = serde_json::to_string(&scenario).unwrap();
    let parsed: ScriptedScenario = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed, scenario);

    let mut map = BTreeMap::new();
    map.insert("scenario", scenario.id.clone());
    assert_eq!(map["scenario"], "custom");
}
