//! P35 provider reliability routing tests.
//!
//! Deterministic scripted provider ports prove the failure-aware behavior
//! without any network: canonical failure classification drives retry,
//! cooldowns steer concurrent workers, the circuit breaker bounds retry
//! storms, model-scope failures do not poison providers, and tool-call
//! emission makes a stream failure terminal (no blind replay).

#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use wind_kernel::{IdKind, IdSource};
use wind_model::application::{
    AttemptRecord, ConsumeOutcome, FailurePhase, GatewayConfig, GatewayConsumer, GatewayLimits,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, ContentBlock, CredentialError, CredentialMaterial,
    CredentialReference, FinishReason, ModelCapability, ModelRequest, ModelStreamEvent,
    ProviderError, ProviderErrorKind, ProviderInstanceId, RequestTimeouts, Usage,
};
use wind_model::ports::{AdapterRequest, CredentialResolver, ProviderPort, StreamSink};
use wind_model::routing::{
    HealthPolicy, HealthRecord, HealthState, InMemoryProviderHealthStore, ProviderHealthStore,
    ReliabilityPolicy, RoutingBudgetPolicy,
};

const KIRA_A: &str = "kira/deepseek-v4-flash-free";
const KIRA_B: &str = "kira/glm-5.3-free";
// P36: reliability tests stay inside the default FREE_ONLY policy, so the
// OpenRouter fallback is a free model (the paid gpt-4o-mini is covered by the
// dedicated cost/access suite).
const OR_A: &str = "openrouter/thinkingmachines/inkling:free";
const SCRIPTED: &str = "scripted/main";

struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        Err(CredentialError::NotFound(reference.name().to_string()))
    }
}

struct FixedIds(AtomicU64);

impl IdSource for FixedIds {
    fn next_id(&self, kind: IdKind) -> String {
        let next = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{}{next}", kind.prefix())
    }
}

#[derive(Clone, Debug)]
enum Behavior {
    Success,
    RateLimited {
        retry_after_ms: Option<u64>,
    },
    Failure(ProviderErrorKind),
    Timeout,
    /// Emit hidden reasoning (activity, not user-visible), then fail.
    ReasoningThenFail,
    /// Emit visible text (commits), then fail.
    TextThenInterrupt,
    /// Emit a tool call (action-bearing), then fail before completion.
    ToolCallThenInterrupt,
}

/// One port serving every instance; behavior is scripted per instance id and
/// the last entry repeats.
struct ScriptedPort {
    provider_id: String,
    behaviors: Mutex<BTreeMap<String, VecDeque<Behavior>>>,
    calls: Mutex<BTreeMap<String, u64>>,
}

impl ScriptedPort {
    fn new() -> Self {
        Self::with_provider("p35-scripted")
    }

    fn with_provider(provider_id: &str) -> Self {
        Self {
            provider_id: provider_id.to_string(),
            behaviors: Mutex::new(BTreeMap::new()),
            calls: Mutex::new(BTreeMap::new()),
        }
    }

    fn script(&self, instance_id: &str, behaviors: Vec<Behavior>) {
        let mut queue: VecDeque<Behavior> = behaviors.into();
        if queue.is_empty() {
            queue.push_back(Behavior::Success);
        }
        self.behaviors
            .lock()
            .unwrap()
            .insert(instance_id.to_string(), queue);
    }

    fn calls(&self, instance_id: &str) -> u64 {
        self.calls
            .lock()
            .unwrap()
            .get(instance_id)
            .copied()
            .unwrap_or(0)
    }

    fn total_calls(&self) -> u64 {
        self.calls.lock().unwrap().values().sum()
    }

    fn next(&self, instance_id: &str) -> Behavior {
        let mut calls = self.calls.lock().unwrap();
        *calls.entry(instance_id.to_string()).or_insert(0) += 1;
        drop(calls);
        let mut behaviors = self.behaviors.lock().unwrap();
        let queue = behaviors
            .entry(instance_id.to_string())
            .or_insert_with(|| VecDeque::from(vec![Behavior::Success]));
        if queue.len() > 1 {
            queue.pop_front().unwrap_or(Behavior::Success)
        } else {
            queue.front().cloned().unwrap_or(Behavior::Success)
        }
    }
}

impl ProviderPort for ScriptedPort {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn protocol(&self) -> ProviderProtocol {
        ProviderProtocol::Scripted
    }

    fn stream(
        &self,
        request: &AdapterRequest,
        _credential: Option<&CredentialMaterial>,
        sink: &mut dyn StreamSink,
        _cancel: &CancelToken,
    ) -> Result<(), ProviderError> {
        let instance_id = request.provider_instance_id.as_str().to_string();
        sink.emit(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: instance_id.clone(),
            model_id: request.model_id.clone(),
            attempt: request.attempt,
            at: wind_model::domain::Timestamp::now_utc(),
        })?;
        match self.next(&instance_id) {
            Behavior::Success => {
                sink.emit(ModelStreamEvent::TextDelta {
                    text: "ok".to_string(),
                })?;
                sink.emit(ModelStreamEvent::Completed {
                    finish_reason: FinishReason::Stop,
                    usage: Usage::default(),
                    provider_request_id: Some(format!("p35-{instance_id}")),
                })?;
                Ok(())
            }
            Behavior::RateLimited { retry_after_ms } => {
                let mut error = ProviderError::new(ProviderErrorKind::RateLimit, "rate limited");
                if let Some(retry_after) = retry_after_ms {
                    error = error.with_retry_after_ms(retry_after);
                }
                Err(error)
            }
            Behavior::Failure(kind) => Err(ProviderError::new(kind, format!("scripted {kind:?}"))),
            Behavior::Timeout => Err(ProviderError::new(
                ProviderErrorKind::Timeout,
                "scripted timeout",
            )),
            Behavior::ReasoningThenFail => {
                sink.emit(ModelStreamEvent::ReasoningDelta {
                    text: "thinking".to_string(),
                })?;
                Err(ProviderError::new(
                    ProviderErrorKind::MalformedResponse,
                    "scripted failure after reasoning",
                ))
            }
            Behavior::TextThenInterrupt => {
                sink.emit(ModelStreamEvent::TextDelta {
                    text: "partial".to_string(),
                })?;
                Err(ProviderError::new(
                    ProviderErrorKind::StreamInterrupted,
                    "scripted stream interrupted after text",
                ))
            }
            Behavior::ToolCallThenInterrupt => {
                sink.emit(ModelStreamEvent::ToolCallStarted {
                    index: 0,
                    provider_call_id: Some("call_p35".to_string()),
                    tool_name: Some("delete_file".to_string()),
                })?;
                sink.emit(ModelStreamEvent::ToolCallArgumentsDelta {
                    index: 0,
                    arguments_delta: "{\"path\":\"important.txt\"}".to_string(),
                })?;
                Err(ProviderError::new(
                    ProviderErrorKind::StreamInterrupted,
                    "scripted stream interrupted after a tool call",
                ))
            }
        }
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

impl Collector {
    fn completed(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Completed { .. }))
            .count()
    }

    /// Events that end the logical stream. Exactly one of them must reach the
    /// consumer for every request.
    fn terminal(&self) -> usize {
        self.events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    ModelStreamEvent::Completed { .. }
                        | ModelStreamEvent::Error { .. }
                        | ModelStreamEvent::Cancelled
                )
            })
            .count()
    }

    fn cancelled(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Cancelled))
            .count()
    }
}

fn instance(id: &str, provider: &str, model: &str, fallbacks: Vec<&str>) -> ProviderInstanceConfig {
    ProviderInstanceConfig {
        instance_id: ProviderInstanceId::new(id),
        provider_id: provider.to_string(),
        protocol: ProviderProtocol::Scripted,
        endpoint: None,
        credential_ref: None,
        model_id: model.to_string(),
        fallback_model_ids: fallbacks.into_iter().map(str::to_string).collect(),
        timeouts: RequestTimeouts::default(),
        max_output_tokens: None,
    }
}

fn gateway(
    instances: Vec<ProviderInstanceConfig>,
    port: Arc<ScriptedPort>,
    retry_attempts: u32,
    health: HealthPolicy,
    budget: RoutingBudgetPolicy,
) -> ModelGatewayService {
    gateway_with_ports(instances, vec![port], retry_attempts, health, budget)
}

fn gateway_with_ports(
    instances: Vec<ProviderInstanceConfig>,
    ports: Vec<Arc<ScriptedPort>>,
    retry_attempts: u32,
    health: HealthPolicy,
    budget: RoutingBudgetPolicy,
) -> ModelGatewayService {
    ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances,
            default_instance_id: None,
            limits: GatewayLimits {
                max_input_tokens: Some(100_000),
                max_output_tokens: Some(4_096),
                max_request_duration_ms: 10_000,
                max_concurrent_requests: 8,
                acquire_timeout_ms: 500,
                max_estimated_cost_usd: None,
            },
            retry: RetryPolicy {
                max_attempts: retry_attempts,
                base_backoff_ms: 1,
                max_backoff_ms: 5,
            },
            fallback_enabled: true,
            buffer_events: 64,
            reliability: ReliabilityPolicy { health, budget },
            // P36: the reliability loop must never bypass cost/access policy.
            // Pricing-evidence age is out of scope here — this suite is about
            // retry/cooldown/circuit behaviour, and the builtin price snapshot
            // ageing past its TTL would deny every route before dispatch and
            // hide the behaviour under test. Freshness has its own test in
            // `catalog_tests::test_pricing_evidence_ttl_still_denies_a_stale_record`.
            access: wind_model::routing::ModelAccessPolicy::default().with_pricing_ttl_ms(None),
        },
        ports
            .into_iter()
            .map(|port| port as Arc<dyn ProviderPort>)
            .collect(),
        Arc::new(NoCredentials),
        Arc::new(FixedIds(AtomicU64::new(0))),
    )
}

/// P37: health records are keyed by provider+account identity, so tests derive
/// the key from the configured instance instead of assuming the instance id.
fn health_key(service: &ModelGatewayService, instance_id: &str) -> String {
    service
        .health_key_for(instance_id)
        .expect("instance is configured")
}

fn request(model: &str) -> ModelRequest {
    ModelRequest {
        request_id: "mreq_p35".to_string(),
        session_id: wind_kernel::SessionId::new("ses_p35").unwrap(),
        turn_id: wind_kernel::TurnId::new("trn_p35").unwrap(),
        model: model.to_string(),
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
        correlation_id: "corr_p35".to_string(),
    }
}

fn default_policy() -> ReliabilityPolicy {
    ReliabilityPolicy {
        health: HealthPolicy {
            failure_threshold: 3,
            failure_window_ms: 30_000,
            cooldown_ms: 60_000,
            half_open_probes: 1,
            rate_limit_cooldown_ms: 60_000,
            rate_limit_cooldown_max_ms: 120_000,
            auth_cooldown_ms: 120_000,
            ..HealthPolicy::default()
        },
        budget: RoutingBudgetPolicy {
            max_total_attempts: 6,
            max_provider_switches: 3,
            max_model_switches: 3,
        },
    }
}

fn attempt_kinds(attempts: &[AttemptRecord]) -> Vec<String> {
    attempts
        .iter()
        .map(|attempt| {
            attempt
                .error
                .as_ref()
                .map(|error| error.kind.as_str().to_string())
                .unwrap_or_else(|| {
                    if attempt.skipped {
                        "SKIPPED".to_string()
                    } else {
                        "OK".to_string()
                    }
                })
        })
        .collect()
}

/// Spec §14/§17: rate-limited primary is skipped and a compatible provider
/// succeeds.
#[test]
fn rate_limited_primary_falls_back_to_another_provider() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::RateLimited {
            retry_after_ms: None,
        }],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(&request(KIRA_A), &mut collector, &CancelToken::new())
        .expect("fallback provider succeeds");
    assert_eq!(outcome.instance_id, "or-main");
    assert_eq!(outcome.response.text, "ok");
    assert_eq!(port.calls("kira-main"), 1, "no same-route retry on 429");
    assert_eq!(port.calls("or-main"), 1);
    assert_eq!(collector.completed(), 1, "one logical stream outcome");
    assert_eq!(
        attempt_kinds(&outcome.attempts),
        vec!["RATE_LIMIT"],
        "the successful attempt is the outcome, not an attempt record"
    );
    let snapshot = service
        .health()
        .snapshot(
            &health_key(&service, "kira-main"),
            wind_model::routing::now_ms(),
        )
        .expect("health recorded");
    assert_eq!(
        snapshot.state,
        wind_model::routing::HealthState::RateLimited
    );
}

/// Spec §17/§43: a rate limit observed by one worker steers every other worker
/// away from the provider until the cooldown elapses.
#[test]
fn rate_limit_cooldown_is_shared_across_requests() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![
            Behavior::RateLimited {
                retry_after_ms: Some(60_000),
            },
            Behavior::Success,
        ],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    );

    let first = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("first request falls back");
    assert_eq!(first.instance_id, "or-main");
    assert_eq!(port.calls("kira-main"), 1);

    let second = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("second request uses the healthy provider");
    assert_eq!(second.instance_id, "or-main");
    assert_eq!(
        port.calls("kira-main"),
        1,
        "the cooling provider must not be hammered by the next worker"
    );
    assert!(
        second.attempts[0].skipped,
        "the cooling route is recorded as skipped, not dispatched"
    );
    assert_eq!(attempt_kinds(&second.attempts), vec!["SKIPPED"]);
}

/// Spec §18/§44: repeated provider outages open the circuit and bound the
/// number of calls even under concurrent load.
#[test]
fn circuit_breaker_bounds_a_provider_outage() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::ServiceUnavailable)],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = Arc::new(gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    ));

    // The breaker needs 3 provider-scope failures. With a same-route retry cap
    // of 2, two requests are enough to trip it.
    for _ in 0..2 {
        service
            .stream(
                &request(KIRA_A),
                &mut Collector::default(),
                &CancelToken::new(),
            )
            .expect("fallback succeeds");
    }
    let after_open = port.calls("kira-main");
    assert!(
        (3..=4).contains(&after_open),
        "circuit trips after the configured threshold, got {after_open} calls"
    );

    let mut workers = Vec::new();
    for _ in 0..10 {
        let service = Arc::clone(&service);
        workers.push(std::thread::spawn(move || {
            service
                .stream(
                    &request(KIRA_A),
                    &mut Collector::default(),
                    &CancelToken::new(),
                )
                .expect("fallback succeeds while the breaker is open")
                .instance_id
        }));
    }
    for worker in workers {
        assert_eq!(worker.join().unwrap(), "or-main");
    }
    assert_eq!(
        port.calls("kira-main"),
        after_open,
        "an open circuit must not be retried by any worker"
    );
}

/// Spec §42: every compatible route failing yields one deterministic exhausted
/// failure with bounded attempts and safe diagnostics.
#[test]
fn exhausted_routes_return_a_deterministic_failure() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::ServiceUnavailable)],
    );
    port.script("or-main", vec![Behavior::Timeout]);
    port.script(
        "scripted-main-instance",
        vec![Behavior::Failure(ProviderErrorKind::ModelUnavailable)],
    );
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A, SCRIPTED]),
            instance("or-main", "openrouter", OR_A, vec![]),
            instance("scripted-main-instance", "scripted", SCRIPTED, vec![]),
        ],
        Arc::clone(&port),
        1,
        default_policy().health,
        default_policy().budget,
    );
    let error = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.exhausted, "the deterministic exhaustion outcome");
    assert_eq!(error.error.kind, ProviderErrorKind::ModelUnavailable);
    assert_eq!(error.attempts.len(), 3, "one attempt per compatible route");
    assert_eq!(port.total_calls(), 3, "attempt count is bounded");
    let runtime = error.to_runtime_error("corr_p35");
    let details = runtime.details_safe.as_ref().unwrap();
    assert_eq!(details["exhausted"], serde_json::Value::Bool(true));
    assert_eq!(details["routes"].as_array().unwrap().len(), 3);
    let serialized = serde_json::to_string(details).unwrap().to_lowercase();
    assert!(!serialized.contains("bearer"));
    assert!(!serialized.contains("api_key"));
}

/// Spec §28: a model-scoped failure switches the model on the same provider and
/// never marks the provider unhealthy.
#[test]
fn model_failure_switches_model_without_degrading_the_provider() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-a",
        vec![Behavior::Failure(ProviderErrorKind::ModelUnavailable)],
    );
    port.script("kira-b", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-a", "kira", KIRA_A, vec![KIRA_B]),
            instance("kira-b", "kira", KIRA_B, vec![]),
        ],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    );
    let outcome = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("alternate model succeeds");
    assert_eq!(outcome.instance_id, "kira-b");
    assert_eq!(
        port.calls("kira-a"),
        1,
        "no same-route retry on a model failure"
    );
    assert_eq!(port.calls("kira-b"), 1);
    assert!(
        service
            .health()
            .snapshot(
                &health_key(&service, "kira-a"),
                wind_model::routing::now_ms()
            )
            .is_none(),
        "a model-scoped failure must not degrade provider health"
    );
}

/// Spec §11/§27/§29: an authentication failure is terminal: no retry, no
/// fallback, no credential hammering.
#[test]
fn authentication_failure_is_terminal() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::Authentication)],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        3,
        default_policy().health,
        default_policy().budget,
    );
    let error = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::Authentication);
    assert!(!error.committed);
    assert_eq!(
        port.calls("kira-main"),
        1,
        "no retry on a credential failure"
    );
    assert_eq!(
        port.calls("or-main"),
        0,
        "no fallback on a credential failure"
    );
    let snapshot = service
        .health()
        .snapshot(
            &health_key(&service, "kira-main"),
            wind_model::routing::now_ms(),
        )
        .expect("auth failure recorded");
    assert_eq!(snapshot.state, wind_model::routing::HealthState::AuthFailed);
}

/// Spec §11/§27: an invalid request is a Wind-payload problem; retrying or
/// falling back would burn the budget for nothing.
#[test]
fn invalid_request_is_terminal() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::InvalidRequest)],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        3,
        default_policy().health,
        default_policy().budget,
    );
    let error = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::InvalidRequest);
    assert_eq!(port.calls("kira-main"), 1);
    assert_eq!(port.calls("or-main"), 0);
}

/// Spec §22/§40: a context failure says nothing about provider health.
#[test]
fn context_overflow_does_not_degrade_provider_health() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::ContextOverflow)],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    );
    let outcome = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("alternate route handles the context problem");
    assert_eq!(outcome.instance_id, "or-main");
    assert!(
        service
            .health()
            .snapshot(
                &health_key(&service, "kira-main"),
                wind_model::routing::now_ms()
            )
            .is_none(),
        "context failures must not open a circuit or set a cooldown"
    );
}

/// Spec §24/§47: once a tool call was emitted, a stream failure is terminal —
/// the turn is never stitched onto another provider and no side effect can be
/// replayed.
#[test]
fn tool_call_emission_makes_stream_failure_terminal() {
    let port = Arc::new(ScriptedPort::new());
    port.script("kira-main", vec![Behavior::ToolCallThenInterrupt]);
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        3,
        default_policy().health,
        default_policy().budget,
    );
    let mut collector = Collector::default();
    let error = service
        .stream(&request(KIRA_A), &mut collector, &CancelToken::new())
        .unwrap_err();
    assert!(!error.committed, "no visible output was emitted");
    assert_eq!(error.error.kind, ProviderErrorKind::StreamInterrupted);
    assert_eq!(port.calls("kira-main"), 1, "no retry after tool emission");
    assert_eq!(
        port.calls("or-main"),
        0,
        "no fallback after tool emission; a replayed tool call could duplicate a side effect"
    );
    assert_eq!(error.attempts[0].phase, Some(FailurePhase::ToolCallEmitted));
    assert_eq!(
        collector.completed(),
        0,
        "no response is fabricated from a failed tool-call stream"
    );
}

/// Spec §46: partial visible output commits the stream; the failure is final.
#[test]
fn partial_output_failure_is_not_stitched() {
    let port = Arc::new(ScriptedPort::new());
    port.script("kira-main", vec![Behavior::TextThenInterrupt]);
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        3,
        default_policy().health,
        default_policy().budget,
    );
    let error = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.committed);
    assert_eq!(port.calls("kira-main"), 1);
    assert_eq!(port.calls("or-main"), 0);
}

/// Spec §45: a failure before any output falls back safely with exactly one
/// logical outcome.
#[test]
fn pre_stream_failure_falls_back_safely() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::Connection)],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        1,
        default_policy().health,
        default_policy().budget,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(&request(KIRA_A), &mut collector, &CancelToken::new())
        .expect("fallback succeeds");
    assert_eq!(outcome.instance_id, "or-main");
    assert_eq!(collector.completed(), 1);
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Started { .. }))
            .count(),
        2,
        "both physical attempts are visible, but only one stream completes"
    );
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Error { .. }))
            .count(),
        0,
        "a pre-stream failure that falls back successfully is not a terminal error"
    );
    assert_eq!(outcome.attempts.len(), 1);
    assert_eq!(outcome.attempts[0].phase, Some(FailurePhase::RequestSent));
}

/// Spec §23: a terminal uncommitted failure surfaces exactly one Error event —
/// never zero, never two.
#[test]
fn terminal_failure_surfaces_exactly_one_error_event() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::Authentication)],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    );
    let mut collector = Collector::default();
    let _ = service
        .stream(&request(KIRA_A), &mut collector, &CancelToken::new())
        .unwrap_err();
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Error { .. }))
            .count(),
        1,
        "a terminal failure must surface exactly one Error event"
    );
}

/// Spec §20/§21: the routing budget bounds total attempts even when the retry
/// cap would allow more.
#[test]
fn routing_budget_bounds_total_attempts() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::ServiceUnavailable)],
    );
    let service = gateway(
        vec![instance("kira-main", "kira", KIRA_A, vec![])],
        Arc::clone(&port),
        5,
        default_policy().health,
        RoutingBudgetPolicy {
            max_total_attempts: 2,
            max_provider_switches: 1,
            max_model_switches: 1,
        },
    );
    let error = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.exhausted);
    assert_eq!(port.calls("kira-main"), 2);
    assert_eq!(error.attempts.len(), 2);
}

/// Spec §38: a transient failure may retry the same route once and then
/// recovers; health returns to healthy.
#[test]
fn transient_failure_retries_same_route_then_recovers() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![
            Behavior::Failure(ProviderErrorKind::ServiceUnavailable),
            Behavior::Success,
        ],
    );
    let service = gateway(
        vec![instance("kira-main", "kira", KIRA_A, vec![])],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    );
    let outcome = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("retry succeeds");
    assert_eq!(outcome.response.text, "ok");
    assert_eq!(port.calls("kira-main"), 2);
    let snapshot = service
        .health()
        .snapshot(
            &health_key(&service, "kira-main"),
            wind_model::routing::now_ms(),
        )
        .expect("health exists after a failure");
    assert_eq!(snapshot.state, wind_model::routing::HealthState::Healthy);
    assert_eq!(snapshot.consecutive_failures, 0);
}

/// Spec §15: a fallback that cannot satisfy the required capabilities is never
/// dispatched.
#[test]
fn capability_incompatible_fallback_is_never_dispatched() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "scripted-main-instance",
        vec![Behavior::Failure(ProviderErrorKind::Connection)],
    );
    port.script("scripted-fallback-instance", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance(
                "scripted-main-instance",
                "scripted",
                SCRIPTED,
                vec!["scripted/text-only"],
            ),
            instance(
                "scripted-fallback-instance",
                "scripted",
                "scripted/text-only",
                vec![],
            ),
        ],
        Arc::clone(&port),
        1,
        default_policy().health,
        default_policy().budget,
    );
    let mut request = request(SCRIPTED);
    request.required_capabilities = vec![ModelCapability::Text, ModelCapability::Tools];
    let error = service
        .stream(&request, &mut Collector::default(), &CancelToken::new())
        .unwrap_err();
    assert!(error.exhausted);
    assert_eq!(
        port.calls("scripted-fallback-instance"),
        0,
        "a model without TOOLS must never receive a tools request"
    );
    assert_eq!(error.attempts.len(), 1);
}

/// A RequestSent vs StreamStarted distinction: reasoning-only failures stay
/// retryable and never commit.
#[test]
fn reasoning_only_failure_phase_is_stream_started() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::ReasoningThenFail, Behavior::Success],
    );
    let service = gateway(
        vec![instance("kira-main", "kira", KIRA_A, vec![])],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(&request(KIRA_A), &mut collector, &CancelToken::new())
        .expect("retry succeeds");
    assert_eq!(outcome.attempts.len(), 1);
    assert_eq!(
        outcome.attempts[0].phase,
        Some(FailurePhase::StreamStarted),
        "the port always emits Started before failing"
    );
    assert!(!outcome.attempts[0].committed);
}

/// Baseline regression: two providers can share the OpenAI-compatible protocol
/// without sharing an adapter endpoint or credential route. Before the fix the
/// protocol-keyed registry kept only the last adapter, so the Kira instance
/// sent its credential to the OpenRouter endpoint.
#[test]
fn same_protocol_providers_keep_their_own_adapter() {
    let kira_port = Arc::new(ScriptedPort::with_provider("kira"));
    kira_port.script(
        "kira-main",
        vec![Behavior::RateLimited {
            retry_after_ms: None,
        }],
    );
    let or_port = Arc::new(ScriptedPort::with_provider("openrouter"));
    or_port.script("or-main", vec![Behavior::Success]);
    let service = gateway_with_ports(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        vec![Arc::clone(&kira_port), Arc::clone(&or_port)],
        2,
        default_policy().health,
        default_policy().budget,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(&request(KIRA_A), &mut collector, &CancelToken::new())
        .expect("fallback provider succeeds");
    assert_eq!(outcome.instance_id, "or-main");
    assert_eq!(
        kira_port.calls("kira-main"),
        1,
        "the Kira instance must use the Kira adapter"
    );
    assert_eq!(
        or_port.calls("or-main"),
        1,
        "the OpenRouter instance must use its own adapter"
    );
    assert_eq!(
        outcome.response.provider.provider, "or-main",
        "the stream provider metadata comes from the instance that produced it"
    );
}

/// Sanity: a fully healthy single-attempt request records no attempts.
#[test]
fn healthy_request_records_no_failed_attempts() {
    let port = Arc::new(ScriptedPort::new());
    port.script("kira-main", vec![Behavior::Success]);
    let service = gateway(
        vec![instance("kira-main", "kira", KIRA_A, vec![])],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    );
    let outcome = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap();
    assert!(outcome.attempts.is_empty());
    assert_eq!(
        service
            .health()
            .snapshot(
                &health_key(&service, "kira-main"),
                wind_model::routing::now_ms()
            )
            .map(|snapshot| snapshot.state),
        Some(wind_model::routing::HealthState::Healthy)
    );
}

/// The exhaustion diagnostics survive the runtime boundary without leaking
/// credentials (regression guard for `to_runtime_error`).
#[test]
fn exhausted_error_reports_skipped_routes() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::RateLimited {
            retry_after_ms: Some(60_000),
        }],
    );
    port.script(
        "or-main",
        vec![Behavior::Failure(ProviderErrorKind::ServiceUnavailable)],
    );
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        1,
        default_policy().health,
        default_policy().budget,
    );
    // First request rate-limits Kira and fails OpenRouter; the second request
    // must show Kira as skipped.
    let _ = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    let error = service
        .stream(
            &request(KIRA_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.attempts.iter().any(|attempt| attempt.skipped
        && attempt.instance_id == "kira-main"
        && attempt.error.is_none()));
    assert!(error.exhausted);
}

/// Struct-level check that the breaker's cooldown expires and the provider is
/// retried through a half-open probe (unit-level, with explicit time).
#[test]
fn cooldown_expiry_is_reported_as_a_probe() {
    let policy = HealthPolicy {
        rate_limit_cooldown_ms: 50,
        ..default_policy().health
    };
    let tracker = wind_model::routing::ProviderHealthTracker::new(policy);
    let now = wind_model::routing::now_ms();
    tracker.record_failure("kira-main", ProviderErrorKind::RateLimit, None, now);
    assert_eq!(
        tracker.acquire("kira-main", now),
        wind_model::routing::RouteAvailability::Cooling
    );
    assert_eq!(
        tracker.acquire("kira-main", now + 60),
        wind_model::routing::RouteAvailability::Probe
    );
}

/// A half-open probe is a borrowed slot, not a permit: when the dispatch is
/// abandoned before any outcome can be recorded (here: the routing budget
/// refuses the attempt) the slot must be given back. A leaked slot bricks the
/// provider — with `half_open_probes: 1` every later `acquire` for that health
/// key reads as `CircuitOpen` for the lifetime of the record.
#[test]
fn budget_rejected_probe_does_not_leak_the_half_open_slot() {
    let port = Arc::new(ScriptedPort::new());
    // The OpenRouter route burns the whole routing budget (its dispatch plus the
    // same-route retry), so the Kira fallback is refused by the ledger — and
    // Kira is just out of cooldown, so that refusal lands on a borrowed probe.
    port.script("or-main", vec![Behavior::Timeout]);
    port.script("kira-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("or-main", "openrouter", OR_A, vec![KIRA_A]),
            instance("kira-main", "kira", KIRA_A, vec![]),
        ],
        Arc::clone(&port),
        2,
        default_policy().health,
        RoutingBudgetPolicy {
            max_total_attempts: 2,
            max_provider_switches: 3,
            max_model_switches: 3,
        },
    );
    let key = health_key(&service, "kira-main");
    // Kira's cooldown has just elapsed, so the next dispatch of that scope is a
    // half-open probe.
    service.health().store().store(
        &key,
        &wind_model::routing::HealthRecord {
            state: wind_model::routing::HealthState::RateLimited,
            cooldown_until_ms: Some(wind_model::routing::now_ms().saturating_sub(1)),
            ..wind_model::routing::HealthRecord::healthy()
        },
    );

    let error = service
        .stream(
            &request(OR_A),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.exhausted);
    assert_eq!(
        port.calls("or-main"),
        2,
        "one dispatch plus its same-route retry"
    );
    assert_eq!(
        port.calls("kira-main"),
        0,
        "the routing budget refused the probe before any dispatch"
    );
    assert_eq!(
        service
            .health()
            .acquire(&key, wind_model::routing::now_ms()),
        wind_model::routing::RouteAvailability::Probe,
        "the probe slot was returned to the store, so the provider is still probeable"
    );
}

/// Trips a request's cancel token the first time the health gate re-evaluates a
/// scope that already carries a failure record, and reports that scope as
/// cooling. That is the dispatch loop parked between two candidates with the
/// token tripped: the failed attempt is finished, nothing is in flight, and no
/// attempt will ever observe the token for this request.
#[derive(Debug)]
struct CancelOnHealthRetry {
    inner: InMemoryProviderHealthStore,
    cancel: CancelToken,
    armed: AtomicBool,
}

impl CancelOnHealthRetry {
    fn new(cancel: CancelToken) -> Self {
        Self {
            inner: InMemoryProviderHealthStore::new(),
            cancel,
            armed: AtomicBool::new(true),
        }
    }
}

impl ProviderHealthStore for CancelOnHealthRetry {
    fn load(&self, key: &str) -> Option<HealthRecord> {
        self.inner.load(key)
    }

    fn store(&self, key: &str, record: &HealthRecord) {
        self.inner.store(key, record);
    }

    fn remove(&self, key: &str) {
        self.inner.remove(key);
    }

    fn keys(&self) -> Vec<String> {
        self.inner.keys()
    }

    fn update(
        &self,
        key: &str,
        apply: &mut dyn FnMut(Option<&HealthRecord>) -> Option<HealthRecord>,
    ) -> Option<HealthRecord> {
        let current = self.inner.load(key);
        // An existing record that is not cooling means the gate is re-reading
        // it, which the loop only does on the same-route retry: one attempt has
        // already been tried and the next one is about to be dispatched.
        let trip = current.is_some_and(|record| record.cooldown_until_ms.is_none())
            && self.armed.swap(false, Ordering::SeqCst);
        let current = if trip {
            self.cancel.cancel();
            let mut record = current.expect("trip requires a record");
            record.state = HealthState::RateLimited;
            record.cooldown_until_ms = Some(wind_model::routing::now_ms() + 60_000);
            Some(record)
        } else {
            current
        };
        match apply(current.as_ref()) {
            Some(record) => {
                self.inner.store(key, &record);
                Some(record)
            }
            None => {
                self.inner.remove(key);
                None
            }
        }
    }
}

/// Spec §23, cancelled variant: a request cancelled while the dispatch loop sits
/// between two candidates surfaces exactly one terminal event — never zero
/// (a client watching the stream would wait forever) and never two.
#[test]
fn cancellation_between_candidates_surfaces_exactly_one_terminal_event() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::ServiceUnavailable)],
    );
    port.script("or-main", vec![Behavior::Success]);
    let cancel = CancelToken::new();
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        2,
        default_policy().health,
        default_policy().budget,
    )
    .with_health_store(Arc::new(CancelOnHealthRetry::new(cancel.clone())));

    let mut collector = Collector::default();
    let error = service
        .stream(&request(KIRA_A), &mut collector, &cancel)
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::Cancelled);
    assert!(
        !error.exhausted,
        "a cancelled request is not the deterministic exhaustion outcome"
    );
    assert_eq!(
        port.calls("kira-main"),
        1,
        "one candidate was tried before the cancellation"
    );
    assert_eq!(
        port.calls("or-main"),
        0,
        "the next candidate is never dispatched once the token is tripped"
    );
    assert_eq!(
        collector.terminal(),
        1,
        "a cancelled request surfaces exactly one terminal event, got {:?}",
        collector.events
    );
    assert_eq!(
        collector.cancelled(),
        1,
        "the single terminal event of a cancelled request is `Cancelled`"
    );
}
