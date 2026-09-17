//! P35 fault-injection matrix at the adapter boundary.
//!
//! The scripted adapter can emit any canonical provider failure
//! ([`ScriptedStep::ProviderFailure`]); these tests drive the real gateway with
//! those failures and prove the routing policy end to end: retry only where the
//! canonical kind permits it, cooldowns for rate limits, circuit breaking for
//! provider outages and terminal handling for credential/request failures.

#![allow(clippy::result_large_err)]

use std::sync::Arc;
use wind_adapters::providers::{ScriptedAdapter, ScriptedScenario, ScriptedStep};
use wind_fixtures::DeterministicIds;
use wind_kernel::IdSource;
use wind_model::application::{
    ConsumeOutcome, FailurePhase, GatewayConfig, GatewayConsumer, GatewayLimits,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, ContentBlock, CredentialError, CredentialMaterial,
    CredentialReference, ModelCapability, ModelRequest, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderInstanceId, RequestTimeouts,
};
use wind_model::ports::CredentialResolver;
use wind_model::routing::{HealthPolicy, ReliabilityPolicy, RoutingBudgetPolicy};

struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        Err(CredentialError::NotFound(reference.name().to_string()))
    }
}

#[derive(Default)]
struct Collector {
    events: Vec<ModelStreamEvent>,
}

impl GatewayConsumer for Collector {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        self.events.push(event.clone());
        Ok(ConsumeOutcome::Continue)
    }
}

fn failure_step(kind: ProviderErrorKind) -> ScriptedStep {
    ScriptedStep::ProviderFailure {
        error_kind: kind,
        message: Some(format!("fault injection {kind:?}")),
        http_status: None,
        provider_code: None,
        retry_after_ms: None,
    }
}

fn rate_limit_step(retry_after_ms: u64) -> ScriptedStep {
    ScriptedStep::ProviderFailure {
        error_kind: ProviderErrorKind::RateLimit,
        message: Some("fault injection RATE_LIMIT".to_string()),
        http_status: Some(429),
        provider_code: None,
        retry_after_ms: Some(retry_after_ms),
    }
}

fn instance(id: &str, model: &str) -> ProviderInstanceConfig {
    ProviderInstanceConfig {
        instance_id: ProviderInstanceId::new(id),
        provider_id: "scripted".to_string(),
        protocol: ProviderProtocol::Scripted,
        endpoint: None,
        credential_ref: None,
        model_id: model.to_string(),
        fallback_model_ids: Vec::new(),
        timeouts: RequestTimeouts::default(),
        max_output_tokens: None,
    }
}

fn gateway(adapter: Arc<ScriptedAdapter>, retry_attempts: u32) -> ModelGatewayService {
    gateway_with(adapter, retry_attempts, HealthPolicy::default())
}

fn gateway_with(
    adapter: Arc<ScriptedAdapter>,
    retry_attempts: u32,
    health: HealthPolicy,
) -> ModelGatewayService {
    ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances: vec![instance("scripted-main", "scripted/main")],
            default_instance_id: None,
            limits: GatewayLimits {
                max_input_tokens: Some(100_000),
                max_output_tokens: Some(4_096),
                max_request_duration_ms: 10_000,
                max_concurrent_requests: 4,
                acquire_timeout_ms: 500,
                max_estimated_cost_usd: None,
            },
            retry: RetryPolicy {
                max_attempts: retry_attempts,
                base_backoff_ms: 1,
                max_backoff_ms: 5,
            },
            fallback_enabled: false,
            buffer_events: 64,
            reliability: ReliabilityPolicy {
                health,
                budget: RoutingBudgetPolicy::default(),
            },
            access: wind_model::routing::ModelAccessPolicy::default(),
        },
        vec![adapter],
        Arc::new(NoCredentials),
        Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>,
    )
}

fn request() -> ModelRequest {
    ModelRequest {
        request_id: "mreq_fault".to_string(),
        session_id: wind_kernel::SessionId::new("ses_fault").unwrap(),
        turn_id: wind_kernel::TurnId::new("trn_fault").unwrap(),
        model: "scripted/main".to_string(),
        required_capabilities: vec![ModelCapability::Text, ModelCapability::Streaming],
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tools: Vec::new(),
        structured_output: None,
        generation: Default::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        token_budget: Default::default(),
        correlation_id: "corr_fault".to_string(),
    }
}

fn adapter(scenario: ScriptedScenario) -> Arc<ScriptedAdapter> {
    Arc::new(ScriptedAdapter::new("scripted", scenario))
}

fn adapter_sequence(scenarios: Vec<ScriptedScenario>) -> Arc<ScriptedAdapter> {
    Arc::new(ScriptedAdapter::with_sequence("scripted", scenarios))
}

enum Outcome {
    Success,
    Failed {
        kind: ProviderErrorKind,
        exhausted: bool,
    },
}

struct Case {
    name: &'static str,
    kind: ProviderErrorKind,
    expect_calls: u64,
    outcome: Outcome,
}

/// Spec §49: one scripted case per canonical failure kind, with a same-route
/// retry cap of 2 (one retry) and no fallback candidate.
#[test]
fn fault_matrix_drives_retry_and_termination() {
    use ProviderErrorKind as K;
    let cases = vec![
        Case {
            name: "timeout retries once",
            kind: K::Timeout,
            expect_calls: 2,
            outcome: Outcome::Success,
        },
        Case {
            name: "connection retries once",
            kind: K::Connection,
            expect_calls: 2,
            outcome: Outcome::Success,
        },
        Case {
            name: "503 retries once",
            kind: K::ServiceUnavailable,
            expect_calls: 2,
            outcome: Outcome::Success,
        },
        Case {
            name: "overloaded retries once",
            kind: K::Overloaded,
            expect_calls: 2,
            outcome: Outcome::Success,
        },
        Case {
            name: "provider internal retries once",
            kind: K::ProviderInternal,
            expect_calls: 2,
            outcome: Outcome::Success,
        },
        Case {
            name: "stream interrupted retries once",
            kind: K::StreamInterrupted,
            expect_calls: 2,
            outcome: Outcome::Success,
        },
        Case {
            name: "malformed response retries once",
            kind: K::MalformedResponse,
            expect_calls: 2,
            outcome: Outcome::Success,
        },
        Case {
            name: "rate limit does not retry the same route",
            kind: K::RateLimit,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::RateLimit,
                exhausted: true,
            },
        },
        Case {
            name: "model unavailable switches, never retries the same route",
            kind: K::ModelUnavailable,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::ModelUnavailable,
                exhausted: true,
            },
        },
        Case {
            name: "model not found switches, never retries the same route",
            kind: K::ModelNotFound,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::ModelNotFound,
                exhausted: true,
            },
        },
        Case {
            name: "authentication is terminal",
            kind: K::Authentication,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::Authentication,
                exhausted: false,
            },
        },
        Case {
            name: "permission is terminal",
            kind: K::Permission,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::Permission,
                exhausted: false,
            },
        },
        Case {
            name: "invalid request is terminal",
            kind: K::InvalidRequest,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::InvalidRequest,
                exhausted: false,
            },
        },
        Case {
            name: "content filtered is terminal",
            kind: K::ContentFiltered,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::ContentFiltered,
                exhausted: false,
            },
        },
        Case {
            name: "quota is terminal",
            kind: K::Quota,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::Quota,
                exhausted: false,
            },
        },
        Case {
            name: "protocol violation is terminal",
            kind: K::ProtocolViolation,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::ProtocolViolation,
                exhausted: false,
            },
        },
        Case {
            name: "unknown switches provider (no other route: exhausted)",
            kind: K::Unknown,
            expect_calls: 1,
            outcome: Outcome::Failed {
                kind: K::Unknown,
                exhausted: true,
            },
        },
    ];

    for case in cases {
        let adapter = adapter_sequence(vec![
            ScriptedScenario::new(
                format!("fail-{}", case.kind.as_str()),
                vec![failure_step(case.kind)],
            ),
            ScriptedScenario::builtin("text-basic").unwrap(),
        ]);
        let service = gateway(Arc::clone(&adapter), 2);
        let result = service.stream(&request(), &mut Collector::default(), &CancelToken::new());
        match (result, case.outcome) {
            (Ok(outcome), Outcome::Success) => {
                assert_eq!(
                    outcome.response.text, "Hello from WindAgent",
                    "{}",
                    case.name
                );
                assert_eq!(adapter.call_count(), 2, "{}", case.name);
                assert_eq!(outcome.attempts.len(), 1, "{}", case.name);
                assert_eq!(
                    outcome.attempts[0].phase,
                    Some(FailurePhase::RequestSent),
                    "{}",
                    case.name
                );
            }
            (Err(error), Outcome::Failed { kind, exhausted }) => {
                assert_eq!(error.error.kind, kind, "{}", case.name);
                assert_eq!(error.exhausted, exhausted, "{}", case.name);
                assert_eq!(adapter.call_count(), case.expect_calls, "{}", case.name);
            }
            (other, _) => panic!(
                "case {}: unexpected outcome {:?}",
                case.name,
                other.map(|outcome| outcome.response.text)
            ),
        }
    }
}

/// Spec §24/§47: a tool call emitted before a stream failure is terminal even
/// though `STREAM_INTERRUPTED` normally permits a same-route retry.
#[test]
fn tool_call_then_stream_failure_is_never_retried() {
    let adapter = adapter_sequence(vec![
        ScriptedScenario::new(
            "tool-then-die",
            vec![
                ScriptedStep::ToolCallStart {
                    index: 0,
                    provider_call_id: Some("call_fault_1".to_string()),
                    tool_name: "delete_file".to_string(),
                },
                ScriptedStep::ToolCallArguments {
                    index: 0,
                    delta: "{\"path\":\"important.txt\"}".to_string(),
                },
                failure_step(ProviderErrorKind::StreamInterrupted),
            ],
        ),
        ScriptedScenario::builtin("text-basic").unwrap(),
    ]);
    let service = gateway(Arc::clone(&adapter), 3);
    let mut collector = Collector::default();
    let error = service
        .stream(&request(), &mut collector, &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::StreamInterrupted);
    assert!(!error.committed);
    assert_eq!(
        adapter.call_count(),
        1,
        "an action-bearing attempt must never be replayed"
    );
    assert_eq!(error.attempts[0].phase, Some(FailurePhase::ToolCallEmitted));
    assert!(collector
        .events
        .iter()
        .any(|event| matches!(event, ModelStreamEvent::ToolCallStarted { .. })));
    assert!(!collector
        .events
        .iter()
        .any(|event| matches!(event, ModelStreamEvent::Completed { .. })));
}

/// Spec §12/§17: a provider `Retry-After` turns into a cooldown; the next
/// request never touches the rate-limited provider.
#[test]
fn retry_after_rate_limit_cools_the_provider_down() {
    let adapter = adapter_sequence(vec![
        ScriptedScenario::new("rate-limited", vec![rate_limit_step(60_000)]),
        ScriptedScenario::builtin("text-basic").unwrap(),
    ]);
    let service = gateway(Arc::clone(&adapter), 2);

    let first = service
        .stream(&request(), &mut Collector::default(), &CancelToken::new())
        .unwrap_err();
    assert_eq!(first.error.kind, ProviderErrorKind::RateLimit);
    assert_eq!(first.error.retry_after_ms, Some(60_000));
    assert_eq!(adapter.call_count(), 1);

    let second = service
        .stream(&request(), &mut Collector::default(), &CancelToken::new())
        .unwrap_err();
    assert_eq!(
        adapter.call_count(),
        1,
        "the cooling provider must not be called again"
    );
    assert!(second.exhausted);
    assert!(second.attempts[0].skipped);
}

/// Spec §18/§44: repeated 503s open the circuit; later requests skip the
/// provider entirely and no retry storm starts.
#[test]
fn service_unavailable_burst_opens_the_circuit() {
    let adapter = adapter(ScriptedScenario::new(
        "always-503",
        vec![failure_step(ProviderErrorKind::ServiceUnavailable)],
    ));
    let service = gateway(Arc::clone(&adapter), 2);
    for _ in 0..2 {
        let _ = service
            .stream(&request(), &mut Collector::default(), &CancelToken::new())
            .unwrap_err();
    }
    let calls_after_open = adapter.call_count();
    assert!(
        (3..=4).contains(&calls_after_open),
        "expected the breaker to trip around the threshold, got {calls_after_open}"
    );
    for _ in 0..5 {
        let error = service
            .stream(&request(), &mut Collector::default(), &CancelToken::new())
            .unwrap_err();
        assert!(error.exhausted);
    }
    assert_eq!(
        adapter.call_count(),
        calls_after_open,
        "an open circuit must not be hammered"
    );
}

/// Spec §11/§27/§29: a real credential failure is terminal and never retried,
/// even with retry budget left.
#[test]
fn authentication_failure_never_retries() {
    let adapter = adapter_sequence(vec![
        ScriptedScenario::new(
            "auth-failure",
            vec![failure_step(ProviderErrorKind::Authentication)],
        ),
        ScriptedScenario::builtin("text-basic").unwrap(),
    ]);
    let service = gateway(Arc::clone(&adapter), 5);
    let error = service
        .stream(&request(), &mut Collector::default(), &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::Authentication);
    assert_eq!(adapter.call_count(), 1);
    assert!(!error.exhausted);
}

/// Spec §22/§40: a context overflow is a request problem, not a provider
/// outage; the provider stays healthy.
#[test]
fn context_overflow_does_not_degrade_provider_health() {
    let adapter = adapter_sequence(vec![
        ScriptedScenario::new(
            "context-overflow",
            vec![failure_step(ProviderErrorKind::ContextOverflow)],
        ),
        ScriptedScenario::builtin("text-basic").unwrap(),
    ]);
    let service = gateway(Arc::clone(&adapter), 2);
    let error = service
        .stream(&request(), &mut Collector::default(), &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::ContextOverflow);
    assert_eq!(adapter.call_count(), 1, "no same-route retry");
    assert!(
        service
            .health()
            .snapshot(
                &service.health_key_for("scripted-main").unwrap(),
                wind_model::routing::now_ms()
            )
            .is_none(),
        "a context failure must not create a cooldown or circuit state"
    );
}
