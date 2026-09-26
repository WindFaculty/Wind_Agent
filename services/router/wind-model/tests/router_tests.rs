//! FX02-W7: live error classification and dynamic reload integration tests.
//!
//! Verifies that canonical provider-error classification (network, auth,
//! quota and 5xx) maps to the correct failure scope, retry directive and
//! circuit-breaker inclusion; that credential and rate-limit failures are
//! isolated to the affected provider scope; and that re-instantiating or
//! dynamically updating gateway configuration picks up new instances while
//! preserving existing handles and shared health state.

#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use wind_kernel::{IdKind, IdSource, SessionId, TurnId};
use wind_model::application::{
    ConsumeOutcome, GatewayConfig, GatewayConsumer, GatewayLimits, ModelGatewayService,
    ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, ContentBlock, CredentialError, CredentialMaterial,
    CredentialReference, FailureScope, FinishReason, ModelCapability, ModelRequest,
    ModelStreamEvent, ProviderError, ProviderErrorKind, ProviderInstanceId, RequestTimeouts,
    RetryDirective, Timestamp, Usage,
};
use wind_model::ports::{AdapterRequest, CredentialResolver, ProviderPort, StreamSink};
use wind_model::routing::{
    now_ms, HealthPolicy, HealthState, InMemoryProviderHealthStore, ModelAccessPolicy,
    ProviderHealthStore, ReliabilityPolicy, RouteAvailability, RoutingBudgetPolicy,
    INITIAL_POLICY_REVISION,
};

const KIRA_FREE: &str = "kira/deepseek-v4-flash-free";
const OR_FREE: &str = "openrouter/thinkingmachines/inkling:free";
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

#[derive(Default)]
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
    /// Emits a `Completed` marker and then fails: the provider committed to an
    /// answer and *still* returned an error.
    CompletedThenFailure(ProviderErrorKind),
}

/// One scripted port serving every instance of a scripted protocol; behavior is
/// scripted per instance id and the last entry repeats.
struct ScriptedPort {
    provider_id: String,
    behaviors: Mutex<BTreeMap<String, VecDeque<Behavior>>>,
    calls: Mutex<BTreeMap<String, u64>>,
}

impl ScriptedPort {
    fn new() -> Self {
        Self {
            provider_id: "w7-scripted".to_string(),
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
            at: Timestamp::now_utc(),
        })?;
        match self.next(&instance_id) {
            Behavior::Success => {
                sink.emit(ModelStreamEvent::TextDelta {
                    text: "ok".to_string(),
                })?;
                sink.emit(ModelStreamEvent::Completed {
                    finish_reason: FinishReason::Stop,
                    usage: Usage::default(),
                    provider_request_id: Some(format!("w7-{instance_id}")),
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
            Behavior::CompletedThenFailure(kind) => {
                sink.emit(ModelStreamEvent::TextDelta {
                    text: "ok".to_string(),
                })?;
                sink.emit(ModelStreamEvent::Completed {
                    finish_reason: FinishReason::Stop,
                    usage: Usage::default(),
                    provider_request_id: Some(format!("w7-{instance_id}")),
                })?;
                Err(ProviderError::new(
                    kind,
                    format!("scripted {kind:?} after completion"),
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
    /// Events that end the stream. A consumer must see at most one of them per
    /// logical request; a second one means the gateway double-reported the
    /// outcome.
    fn terminal_count(&self) -> usize {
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

fn config(instances: Vec<ProviderInstanceConfig>, health: HealthPolicy) -> GatewayConfig {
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
            max_attempts: 2,
            base_backoff_ms: 1,
            max_backoff_ms: 5,
        },
        fallback_enabled: true,
        buffer_events: 64,
        reliability: ReliabilityPolicy {
            health,
            budget: RoutingBudgetPolicy {
                max_total_attempts: 6,
                max_provider_switches: 3,
                max_model_switches: 3,
            },
        },
        // Data age is out of scope here — see provider_reliability.rs.
        access: ModelAccessPolicy::default().with_pricing_ttl_ms(None),
    }
}

fn service_with_health(
    instances: Vec<ProviderInstanceConfig>,
    port: Arc<ScriptedPort>,
    health: HealthPolicy,
) -> ModelGatewayService {
    ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        config(instances, health),
        vec![port as Arc<dyn ProviderPort>],
        Arc::new(NoCredentials),
        Arc::new(FixedIds::default()),
    )
}

fn gateway(instances: Vec<ProviderInstanceConfig>, port: Arc<ScriptedPort>) -> ModelGatewayService {
    service_with_health(instances, port, HealthPolicy::default())
}

fn service_with_store(
    instances: Vec<ProviderInstanceConfig>,
    port: Arc<ScriptedPort>,
    store: Arc<dyn ProviderHealthStore>,
) -> ModelGatewayService {
    service_with_health(instances, port, HealthPolicy::default()).with_health_store(store)
}

fn request(model: &str) -> ModelRequest {
    ModelRequest {
        request_id: format!("mreq_w7_{model}"),
        session_id: SessionId::new("ses_w7").unwrap(),
        turn_id: TurnId::new("trn_w7").unwrap(),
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
        correlation_id: "corr_w7".to_string(),
    }
}

/// A provider that emits `Completed` and then fails must not hand the consumer
/// two terminal events. The completion marker was already forwarded and already
/// ended the stream downstream, so the post-commitment error path must stay
/// quiet: exactly one terminal event per logical request.
#[test]
fn test_completed_then_error_yields_exactly_one_terminal_event() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "scripted-main",
        vec![Behavior::CompletedThenFailure(
            ProviderErrorKind::StreamInterrupted,
        )],
    );
    let service = gateway(
        vec![instance("scripted-main", "scripted", SCRIPTED, vec![])],
        Arc::clone(&port),
    );

    let mut collector = Collector::default();
    let failure = service
        .stream(&request(SCRIPTED), &mut collector, &CancelToken::new())
        .expect_err("the provider failed after the completion marker");
    assert!(
        failure.committed,
        "visible output was emitted before the failure, so the request is committed"
    );
    assert_eq!(
        port.calls("scripted-main"),
        1,
        "a committed stream is never retried"
    );

    assert_eq!(
        collector.terminal_count(),
        1,
        "the consumer must see exactly one terminal event, got {:?}",
        collector.events
    );
}

/// Canonical classification of HTTP 401/403/429/500/503/529 plus connection and
/// timeout failures: each maps to a deterministic scope, retry directive and
/// circuit-breaker inclusion.
#[test]
fn test_error_classification_network_auth_quota_5xx() {
    // (status, kind, scope, directive, counts_toward_circuit_breaker)
    let http_cases = [
        (
            401,
            ProviderErrorKind::Authentication,
            FailureScope::Credential,
            RetryDirective::NEVER,
            false,
        ),
        (
            403,
            ProviderErrorKind::Permission,
            FailureScope::Credential,
            RetryDirective::NEVER,
            false,
        ),
        (
            402,
            ProviderErrorKind::Quota,
            FailureScope::Credential,
            RetryDirective::NEVER,
            false,
        ),
        (
            429,
            ProviderErrorKind::RateLimit,
            FailureScope::Provider,
            RetryDirective::SWITCH_PROVIDER,
            false,
        ),
        (
            500,
            ProviderErrorKind::ProviderInternal,
            FailureScope::Provider,
            RetryDirective::RETRY_THEN_SWITCH,
            true,
        ),
        (
            503,
            ProviderErrorKind::ServiceUnavailable,
            FailureScope::Provider,
            RetryDirective::RETRY_THEN_SWITCH,
            true,
        ),
        (
            529,
            ProviderErrorKind::Overloaded,
            FailureScope::Provider,
            RetryDirective::RETRY_THEN_SWITCH,
            true,
        ),
    ];
    for (status, kind, scope, directive, counts) in http_cases {
        let error = ProviderError::from_http_status(status, None);
        assert_eq!(error.kind, kind, "HTTP {status} kind");
        assert_eq!(error.http_status, Some(status), "HTTP {status} status");
        assert_eq!(error.scope(), scope, "HTTP {status} scope");
        assert_eq!(
            error.retry_directive(),
            directive,
            "HTTP {status} directive"
        );
        assert_eq!(
            error.kind.counts_toward_circuit_breaker(),
            counts,
            "HTTP {status} circuit-breaker inclusion"
        );
    }

    // 5xx transient failures retry the same route once, then switch.
    for status in [500, 503, 529] {
        let directive = ProviderError::from_http_status(status, None).retry_directive();
        assert!(directive.same_route, "HTTP {status} retries the same route");
        assert!(
            directive.same_provider_other_model,
            "HTTP {status} may switch model"
        );
        assert!(
            directive.other_provider,
            "HTTP {status} may switch provider"
        );
        assert!(ProviderError::from_http_status(status, None).retryable);
    }

    // 429 switches provider without retrying the same route or provider pool.
    let rate = ProviderError::from_http_status(429, None).retry_directive();
    assert!(
        !rate.same_route,
        "a rate limit never retries the same route"
    );
    assert!(
        !rate.same_provider_other_model,
        "the provider shares one rate-limit pool"
    );
    assert!(rate.other_provider, "a rate limit switches provider");

    // Credential failures (auth/permission/quota) never retry and never reach
    // the circuit breaker.
    for status in [401, 403, 402] {
        let error = ProviderError::from_http_status(status, None);
        assert_eq!(error.scope(), FailureScope::Credential, "HTTP {status}");
        assert!(
            error.retry_directive().is_never(),
            "HTTP {status} must never retry"
        );
        assert!(
            !error.kind.counts_toward_circuit_breaker(),
            "HTTP {status} must not degrade provider health"
        );
    }

    // Connection and timeout (no HTTP status) are transient provider-scope
    // failures: retry then switch, and count toward the circuit breaker.
    for kind in [ProviderErrorKind::Connection, ProviderErrorKind::Timeout] {
        let error = ProviderError::new(kind, "transport failure");
        assert_eq!(error.scope(), FailureScope::Provider, "{kind:?} scope");
        assert_eq!(
            error.retry_directive(),
            RetryDirective::RETRY_THEN_SWITCH,
            "{kind:?} directive"
        );
        assert!(error.retryable, "{kind:?} is retryable");
        assert!(
            kind.counts_toward_circuit_breaker(),
            "{kind:?} counts toward the circuit breaker"
        );
    }

    // HTTP 408/504 are canonical timeouts with the same transient semantics.
    for status in [408, 504] {
        let error = ProviderError::from_http_status(status, None);
        assert_eq!(error.kind, ProviderErrorKind::Timeout, "HTTP {status}");
        assert_eq!(error.scope(), FailureScope::Provider, "HTTP {status}");
        assert!(error.kind.counts_toward_circuit_breaker(), "HTTP {status}");
    }
}

/// An authentication failure on provider A quarantines only A; provider B keeps
/// its Healthy state and continues to admit dispatch.
#[test]
fn test_auth_failure_quarantines_only_affected_provider() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::Failure(ProviderErrorKind::Authentication)],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_FREE, vec![OR_FREE]),
            instance("or-main", "openrouter", OR_FREE, vec![]),
        ],
        Arc::clone(&port),
    );

    let key_a = service.health_key_for("kira-main").unwrap();
    let key_b = service.health_key_for("or-main").unwrap();
    assert_ne!(key_a, key_b, "providers must not share a health scope");

    // Warm provider B so it holds an explicit Healthy record.
    let warm = service
        .stream(
            &request(OR_FREE),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("healthy provider B admits dispatch");
    assert_eq!(warm.instance_id, "or-main");
    assert_eq!(
        service.health().snapshot(&key_b, now_ms()).unwrap().state,
        HealthState::Healthy
    );

    // Provider A rejects the credential: terminal, no retry, no fallback.
    let error = service
        .stream(
            &request(KIRA_FREE),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::Authentication);
    assert_eq!(error.error.scope(), FailureScope::Credential);
    assert!(!error.committed);
    assert_eq!(
        port.calls("kira-main"),
        1,
        "credential failures are never retried"
    );
    assert_eq!(
        port.calls("or-main"),
        1,
        "an auth failure never falls back to another provider"
    );

    // Only provider A is quarantined.
    assert_eq!(
        service.health().snapshot(&key_a, now_ms()).unwrap().state,
        HealthState::AuthFailed
    );
    assert_eq!(
        service.health().snapshot(&key_b, now_ms()).unwrap().state,
        HealthState::Healthy
    );
    assert_eq!(
        service.health().acquire(&key_a, now_ms()),
        RouteAvailability::Cooling
    );
    assert_eq!(
        service.health().acquire(&key_b, now_ms()),
        RouteAvailability::Allowed,
        "provider B must still admit dispatch"
    );

    // Provider B keeps serving after A's quarantine.
    let after = service
        .stream(
            &request(OR_FREE),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("provider B is unaffected by provider A's auth failure");
    assert_eq!(after.instance_id, "or-main");
    assert_eq!(port.calls("or-main"), 2);

    // A stays auth-failed; B stays healthy.
    assert_eq!(
        service.health().snapshot(&key_a, now_ms()).unwrap().state,
        HealthState::AuthFailed
    );
    assert_eq!(
        service.health().snapshot(&key_b, now_ms()).unwrap().state,
        HealthState::Healthy
    );
}

/// A 429 places the provider in RateLimited, blocks concurrent dispatch for the
/// whole cooldown, then admits exactly one half-open probe.
#[test]
fn test_rate_limit_cooldown_and_probe_transition() {
    let health = HealthPolicy {
        rate_limit_cooldown_ms: 60_000,
        rate_limit_cooldown_max_ms: 120_000,
        ..HealthPolicy::default()
    };
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::RateLimited {
            retry_after_ms: None,
        }],
    );
    port.script("or-main", vec![Behavior::Success]);
    let service = service_with_health(
        vec![
            instance("kira-main", "kira", KIRA_FREE, vec![OR_FREE]),
            instance("or-main", "openrouter", OR_FREE, vec![]),
        ],
        Arc::clone(&port),
        health,
    );

    let key_a = service.health_key_for("kira-main").unwrap();

    let first = service
        .stream(
            &request(KIRA_FREE),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("the healthy fallback serves the request");
    assert_eq!(first.instance_id, "or-main");
    assert_eq!(
        port.calls("kira-main"),
        1,
        "429 does not retry the same route"
    );

    let snapshot = service
        .health()
        .snapshot(&key_a, now_ms())
        .expect("429 recorded");
    assert_eq!(snapshot.state, HealthState::RateLimited);
    assert!(snapshot.cooldown_remaining_ms.unwrap() > 0);

    // During the cooldown every dispatch is blocked, including a concurrent
    // worker's: a second request never touches the rate-limited provider.
    let now = now_ms();
    assert_eq!(
        service.health().acquire(&key_a, now),
        RouteAvailability::Cooling
    );
    let second = service
        .stream(
            &request(KIRA_FREE),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("fallback still serves during the cooldown");
    assert_eq!(second.instance_id, "or-main");
    assert_eq!(
        port.calls("kira-main"),
        1,
        "a cooling provider must not be dispatched"
    );
    assert!(second
        .attempts
        .iter()
        .any(|attempt| attempt.skipped && attempt.instance_id == "kira-main"));

    // Once the cooldown elapses exactly one half-open probe is admitted.
    let after_cooldown = now + 60_001;
    assert_eq!(
        service.health().acquire(&key_a, after_cooldown),
        RouteAvailability::Probe
    );
    assert_eq!(
        service.health().acquire(&key_a, after_cooldown),
        RouteAvailability::CircuitOpen,
        "only one half-open probe may run at a time"
    );

    // A successful probe recovers the provider.
    assert!(service.health().record_success(&key_a, after_cooldown));
    assert_eq!(
        service.health().acquire(&key_a, after_cooldown),
        RouteAvailability::Allowed
    );
    assert_eq!(
        service
            .health()
            .snapshot(&key_a, after_cooldown)
            .unwrap()
            .state,
        HealthState::Healthy
    );
}

/// Re-instantiating the gateway with new provider instances and publishing a
/// new policy revision lets subsequent requests pick up the new configuration
/// without disrupting existing handles or corrupting shared health state.
#[test]
fn test_dynamic_config_reconfiguration_preserves_running_requests() {
    let port = Arc::new(ScriptedPort::new());
    port.script("kira-main", vec![Behavior::Success]);
    port.script("or-main", vec![Behavior::Success]);
    port.script("scripted-main", vec![Behavior::Success]);

    let shared: Arc<dyn ProviderHealthStore> = Arc::new(InMemoryProviderHealthStore::new());

    // v1: the original configuration.
    let v1 = service_with_store(
        vec![
            instance("kira-main", "kira", KIRA_FREE, vec![OR_FREE]),
            instance("scripted-main", "scripted", SCRIPTED, vec![]),
        ],
        Arc::clone(&port),
        Arc::clone(&shared),
    );

    // Handles captured before any reconfiguration.
    let health_v1 = Arc::clone(v1.health());
    let access_v1 = v1.access_handle();
    let in_flight = access_v1.snapshot();

    // Perform a request.
    let first = v1
        .stream(
            &request(KIRA_FREE),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("v1 serves its configured provider");
    assert_eq!(first.instance_id, "kira-main");

    // A provider-scope failure lands in shared health.
    let key_a = v1.health_key_for("kira-main").unwrap();
    let failed_at = now_ms();
    health_v1.record_failure(&key_a, ProviderErrorKind::RateLimit, None, failed_at);
    assert_eq!(
        health_v1.snapshot(&key_a, failed_at).unwrap().state,
        HealthState::RateLimited
    );

    // Dynamic policy update through the existing handle: a new revision is
    // published while the in-flight snapshot stays immutable.
    assert_eq!(in_flight.revision(), INITIAL_POLICY_REVISION);
    let published = access_v1.replace(
        ModelAccessPolicy::default().with_pricing_ttl_ms(None), // data age out of scope: see below
    );
    assert!(published.revision() > in_flight.revision());
    assert_eq!(access_v1.revision(), published.revision());
    assert_eq!(v1.access_policy().revision(), published.revision());
    assert_eq!(
        in_flight.revision(),
        INITIAL_POLICY_REVISION,
        "an in-flight snapshot must not observe a later revision"
    );

    // Re-instantiate the gateway with a reconfigured instance set that adds a
    // new provider, sharing the same health store.
    let v2 = service_with_store(
        vec![
            instance("kira-main", "kira", KIRA_FREE, vec![OR_FREE]),
            instance("or-main", "openrouter", OR_FREE, vec![]),
            instance("scripted-main", "scripted", SCRIPTED, vec![]),
        ],
        Arc::clone(&port),
        Arc::clone(&shared),
    );

    // The new configuration exposes the new instance; the old one does not.
    assert!(v2.instance("or-main").is_some());
    assert!(v1.instance("or-main").is_none());

    // A subsequent request dispatches the newly configured instance.
    let second = v2
        .stream(
            &request(OR_FREE),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("v2 dispatches the newly configured provider");
    assert_eq!(second.instance_id, "or-main");

    // The original gateway and its handles remain functional: it still serves
    // its healthy instance after the reconfiguration.
    let third = v1
        .stream(
            &request(SCRIPTED),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .expect("the original gateway keeps working after reconfiguration");
    assert_eq!(third.instance_id, "scripted-main");

    // Shared health state is not corrupted: both gateways observe provider A
    // cooling down, and the original handle is not stranded.
    assert_eq!(v2.health_key_for("kira-main").unwrap(), key_a);
    for tracker in [v1.health(), v2.health()] {
        let snapshot = tracker
            .snapshot(&key_a, now_ms())
            .expect("shared record is visible");
        assert_eq!(snapshot.state, HealthState::RateLimited);
        assert_eq!(
            tracker.acquire(&key_a, now_ms()),
            RouteAvailability::Cooling
        );
    }
}
