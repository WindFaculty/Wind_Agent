//! G4 — failure classification at route exhaustion.
//!
//! A request that lost every route must report the error that actually caused
//! the loss. Three defects motivated these tests, all observed in
//! `benchmark_runs` and reproduced here deterministically:
//!
//! * G4.1 — the same-route retry branch `continue`d before recording the
//!   failure, so a later budget veto left the loop with no cause at all and it
//!   fabricated `provider routes exhausted: ...`.
//! * G4.2 — the budget rejection outranked the root cause in the message even
//!   when a real attempt failure was on hand.
//! * G4.4 — a provider gateway `504` is transient infrastructure, but the
//!   adapter's fail-closed policy marks it `retryable = false`, so the loop
//!   ended the request without spending a single further attempt.
//!
//! The scripted ports here are the same shape as `provider_reliability.rs`,
//! with three additions: `FailureWith` for an exact error instance,
//! `GatewayTimeout` for the adapter-shaped 504, and `Hang` so the request
//! deadline can fire while an attempt is in flight.

#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use wind_kernel::{IdKind, IdSource};
use wind_model::application::{
    ConsumeOutcome, GatewayConfig, GatewayConsumer, GatewayLimits, ModelGatewayService,
    ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, ContentBlock, CredentialError, CredentialMaterial,
    CredentialReference, FinishReason, ModelCapability, ModelRequest, ModelStreamEvent,
    ProviderError, ProviderErrorKind, ProviderInstanceId, RequestTimeouts, Usage,
};
use wind_model::ports::{AdapterRequest, CredentialResolver, ProviderPort, StreamSink};
use wind_model::routing::{HealthPolicy, ReliabilityPolicy, RoutingBudgetPolicy};

const KIRA_A: &str = "kira/deepseek-v4-flash-free";
const OR_A: &str = "openrouter/thinkingmachines/inkling:free";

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
    /// Fail with an exact error instance so the test controls `retryable` and
    /// `http_status` the way a real adapter does.
    FailureWith(ProviderError),
    /// The provider's own gateway gave up on the upstream after 60 s.
    ///
    /// `openrouter::fail_closed` clears `retryable` for every kind outside its
    /// allow-list, and `Timeout` is not on that list — so this is the exact
    /// error shape that reaches the dispatch loop from that adapter.
    GatewayTimeout,
    /// Never answer, so the request deadline fires while the attempt is live.
    Hang,
}

/// One port serving every instance; behavior is scripted per instance id and
/// the last entry repeats.
struct ScriptedPort {
    behaviors: Mutex<BTreeMap<String, VecDeque<Behavior>>>,
    calls: Mutex<BTreeMap<String, u64>>,
}

impl ScriptedPort {
    fn new() -> Self {
        Self {
            behaviors: Mutex::new(BTreeMap::new()),
            calls: Mutex::new(BTreeMap::new()),
        }
    }

    fn script(&self, instance_id: &str, behaviors: Vec<Behavior>) {
        self.behaviors
            .lock()
            .unwrap()
            .insert(instance_id.to_string(), behaviors.into());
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
        "g4-scripted"
    }

    fn protocol(&self) -> ProviderProtocol {
        ProviderProtocol::Scripted
    }

    fn stream(
        &self,
        request: &AdapterRequest,
        _credential: Option<&CredentialMaterial>,
        sink: &mut dyn StreamSink,
        cancel: &CancelToken,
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
                let _ = sink.emit(ModelStreamEvent::Completed {
                    finish_reason: FinishReason::Stop,
                    usage: Usage::default(),
                    provider_request_id: Some(format!("g4-{instance_id}")),
                });
                Ok(())
            }
            Behavior::FailureWith(error) => Err(error),
            Behavior::GatewayTimeout => {
                let mut error = ProviderError::from_http_status(504, None);
                error.retryable = false;
                Err(error)
            }
            Behavior::Hang => {
                // Stay live past the request deadline in short cancellable
                // slices, then return. The gateway must have given up on this
                // attempt long before the port does.
                for _ in 0..100 {
                    if cancel.is_cancelled() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(ProviderError::new(
                    ProviderErrorKind::Timeout,
                    "port returned after the request deadline",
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
    /// Events that end the logical stream. Exactly one must reach the consumer.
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
    max_total_attempts: u32,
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
            reliability: ReliabilityPolicy {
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
                    max_total_attempts,
                    max_provider_switches: 3,
                    max_model_switches: 3,
                },
            },
            // P36: the reliability loop must never bypass cost/access policy.
            // The builtin price snapshot ageing past its TTL would deny every
            // route before dispatch and hide the behaviour under test.
            access: wind_model::routing::ModelAccessPolicy::default().with_pricing_ttl_ms(None),
        },
        vec![port as Arc<dyn ProviderPort>],
        Arc::new(NoCredentials),
        Arc::new(FixedIds(AtomicU64::new(0))),
    )
}

fn request(model: &str, overall_timeout_ms: Option<u64>) -> ModelRequest {
    ModelRequest {
        request_id: "mreq_g4".to_string(),
        session_id: wind_kernel::SessionId::new("ses_g4").unwrap(),
        turn_id: wind_kernel::TurnId::new("trn_g4").unwrap(),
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
        timeouts: RequestTimeouts {
            overall_timeout_ms,
            ..RequestTimeouts::default()
        },
        token_budget: Default::default(),
        correlation_id: "corr_g4".to_string(),
    }
}

fn run(
    service: &ModelGatewayService,
    model: &str,
    overall_timeout_ms: Option<u64>,
) -> (
    Result<wind_model::application::GatewayOutcome, wind_model::application::GatewayError>,
    Collector,
) {
    let mut consumer = Collector::default();
    let result = service.stream(
        &request(model, overall_timeout_ms),
        &mut consumer,
        &CancelToken::new(),
    );
    (result, consumer)
}

/// G4.1 — the retry branch must not swallow the failure it is retrying.
///
/// One route, a retry still allowed, but a total-attempt ceiling of 1: the
/// ledger refuses the retry. The refusal is a consequence of the first
/// attempt, so the reported error must still be that attempt's cause.
#[test]
fn g4_1_exhaustion_reports_the_failure_that_caused_it() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::FailureWith(ProviderError::new(
            ProviderErrorKind::ServiceUnavailable,
            "upstream pool exhausted",
        ))],
    );
    let service = gateway(
        vec![instance("kira-main", "kira", KIRA_A, vec![])],
        Arc::clone(&port),
        2,
        1,
    );

    let (result, consumer) = run(&service, KIRA_A, None);
    let error = result.unwrap_err();

    assert_eq!(
        error.error.kind,
        ProviderErrorKind::ServiceUnavailable,
        "the exhaustion error must be the attempt's own failure"
    );
    assert_eq!(error.error.message_safe, "upstream pool exhausted");
    assert!(
        !error.error.message_safe.contains("routes exhausted"),
        "a fabricated summary must not replace a known cause: {}",
        error.error.message_safe
    );
    assert_eq!(error.attempts.len(), 1, "one physical attempt was made");
    assert_eq!(port.total_calls(), 1);
    assert_eq!(consumer.terminal(), 1, "exactly one terminal event");
}

/// G4.2 — a budget veto after a failure reports the failure, not the veto.
///
/// The request deadline fires while the attempt is live, so the attempt fails
/// with a timeout; the retry the loop schedules is then refused by the ledger
/// on deadline grounds. "Overall request deadline exceeded" is a description
/// of the *consequence*; the timeout is the *cause*, and the cause is what a
/// caller and the failure ledger need to see.
#[test]
fn g4_2_budget_veto_does_not_overwrite_the_root_error() {
    let port = Arc::new(ScriptedPort::new());
    port.script("kira-main", vec![Behavior::Hang]);
    let service = gateway(
        vec![instance("kira-main", "kira", KIRA_A, vec![])],
        Arc::clone(&port),
        2,
        6,
    );

    let (result, consumer) = run(&service, KIRA_A, Some(60));
    let error = result.unwrap_err();

    assert_eq!(
        error.error.kind,
        ProviderErrorKind::Timeout,
        "the root cause is the attempt timeout, got {:?} / {}",
        error.error.kind,
        error.error.message_safe
    );
    assert_ne!(
        error.error.kind.public_code(),
        wind_kernel::ErrorCode::ProviderInternal,
        "a request timeout must not be recorded as an internal provider error"
    );
    assert!(
        !error.error.message_safe.contains("deadline exceeded"),
        "the budget veto must not overwrite the root error: {}",
        error.error.message_safe
    );
    assert!(
        !error.error.message_safe.contains("routes exhausted"),
        "a fabricated summary must not replace a known cause: {}",
        error.error.message_safe
    );
    assert_eq!(consumer.terminal(), 1, "exactly one terminal event");
}

/// G4.4 — a provider gateway 504 is transient infrastructure.
///
/// `phase=request_sent`, 60 s elapsed, and the loop went straight to
/// `routes_exhausted` without scheduling anything. The next candidate must
/// get its attempt.
#[test]
fn g4_4_gateway_504_attempts_the_next_candidate() {
    let port = Arc::new(ScriptedPort::new());
    port.script("kira-main", vec![Behavior::GatewayTimeout]);
    port.script("or-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-main", "kira", KIRA_A, vec![OR_A]),
            instance("or-main", "openrouter", OR_A, vec![]),
        ],
        Arc::clone(&port),
        1,
        6,
    );

    let (result, _consumer) = run(&service, KIRA_A, None);
    let outcome = result.expect("a transient gateway timeout must not end the request");

    assert_eq!(outcome.instance_id, "or-main");
    assert_eq!(port.calls("kira-main"), 1);
    assert_eq!(
        port.calls("or-main"),
        1,
        "the next candidate must be attempted at least once"
    );
}

/// G4.4 — when there is no next candidate, the 504 must still not consume the
/// request's only attempt. This is the shape the benchmark hit: one eligible
/// route, a gateway 504, and a request that ended with a single physical
/// attempt and no retry scheduled.
#[test]
fn g4_4_gateway_504_gets_a_further_attempt_on_a_lone_route() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "kira-main",
        vec![Behavior::GatewayTimeout, Behavior::Success],
    );
    let service = gateway(
        vec![instance("kira-main", "kira", KIRA_A, vec![])],
        Arc::clone(&port),
        3,
        6,
    );

    let (result, _consumer) = run(&service, KIRA_A, None);
    let outcome = result.expect("a lone route must not die on the first gateway 504");

    assert_eq!(outcome.instance_id, "kira-main");
    assert!(
        port.calls("kira-main") >= 2,
        "the router must grant a further attempt, got {}",
        port.calls("kira-main")
    );
}

/// G4.4 — if every attempt is a 504, the 504 itself is what the caller must
/// see. Not a budget error, not an internal error.
#[test]
fn g4_4_persistent_gateway_504_is_reported_as_the_504() {
    let port = Arc::new(ScriptedPort::new());
    port.script("kira-main", vec![Behavior::GatewayTimeout]);
    let service = gateway(
        vec![instance("kira-main", "kira", KIRA_A, vec![])],
        Arc::clone(&port),
        2,
        6,
    );

    let (result, consumer) = run(&service, KIRA_A, None);
    let error = result.unwrap_err();

    assert_eq!(error.error.kind, ProviderErrorKind::Timeout);
    assert_eq!(error.error.http_status, Some(504));
    assert_eq!(error.error.message_safe, "provider returned HTTP 504");
    assert!(
        !error.error.message_safe.contains("routes exhausted"),
        "the 504 must survive as the reported cause: {}",
        error.error.message_safe
    );
    assert!(
        port.total_calls() >= 2,
        "a transient infrastructure failure deserves more than one attempt, got {}",
        port.total_calls()
    );
    assert_eq!(consumer.terminal(), 1, "exactly one terminal event");
}
