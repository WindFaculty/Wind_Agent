//! P36 model cost / access policy tests (COST-01..COST-12).
//!
//! Deterministic scripted ports prove the access gate without any network:
//! free-only defaults, explicit provider+model authorization, free-before-paid
//! ranking, unknown-cost denial, snapshot determinism and the reliability
//! non-bypass invariants (retry / fallback / cooldown / circuit / budget).

#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use wind_kernel::{IdKind, IdSource};
use wind_model::application::{
    AttemptRecord, ConsumeOutcome, GatewayConfig, GatewayConsumer, GatewayLimits,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{
    ModelRecord, ProviderProtocol, ProviderRecord, ResolvedModel, StaticModelCatalog,
};
use wind_model::domain::{
    AccessDecision, CancelToken, CapabilitySupport, ChatMessage, ChatRole, ContentBlock,
    CostRoutingMode, CredentialError, CredentialMaterial, CredentialReference, FinishReason,
    ModelAccessSkipReason, ModelCapability, ModelCapabilitySet, ModelCostClass, ModelRequest,
    ModelStreamEvent, PaidModelAuthorization, ProviderError, ProviderErrorKind, ProviderInstanceId,
    RequestTimeouts, UnknownCostPolicy, Usage,
};
use wind_model::ports::{AdapterRequest, CredentialResolver, ProviderPort, StreamSink};
use wind_model::routing::{
    HealthPolicy, InMemoryProviderHealthStore, ModelAccessPolicy, ModelAccessPolicyHandle,
    ProviderHealthStore, RoutingBudgetPolicy,
};

// Canonical builtin models.
const KIRA_FREE_A: &str = "kira/deepseek-v4-flash-free";
const KIRA_FREE_B: &str = "kira/glm-5.3-free";
const KIRA_UNKNOWN: &str = "kira/glm-5.3-flash";
const OR_FREE: &str = "openrouter/thinkingmachines/inkling:free";
const OR_PAID: &str = "openrouter/openai/gpt-4o-mini";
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

#[derive(Clone)]
enum Behavior {
    Success,
    Failure(ProviderErrorKind),
    RateLimited,
    /// Publish a new access-policy revision, then fail the attempt.
    UpdatePolicyThenFail(ModelAccessPolicy),
}

/// One port serving every instance; behavior is scripted per instance id and
/// the last queue entry repeats.
struct ScriptedPort {
    behaviors: Mutex<BTreeMap<String, VecDeque<Behavior>>>,
    calls: Mutex<BTreeMap<String, u64>>,
    access: Mutex<Option<Arc<ModelAccessPolicyHandle>>>,
}

impl ScriptedPort {
    fn new() -> Self {
        Self {
            behaviors: Mutex::new(BTreeMap::new()),
            calls: Mutex::new(BTreeMap::new()),
            access: Mutex::new(None),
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

    fn observe_access(&self, handle: Arc<ModelAccessPolicyHandle>) {
        *self.access.lock().unwrap() = Some(handle);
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
        "p36-scripted"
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
                    provider_request_id: Some(format!("p36-{instance_id}")),
                })?;
                Ok(())
            }
            Behavior::Failure(kind) => Err(ProviderError::new(kind, format!("scripted {kind:?}"))),
            Behavior::RateLimited => Err(ProviderError::new(
                ProviderErrorKind::RateLimit,
                "scripted rate limit",
            )),
            Behavior::UpdatePolicyThenFail(policy) => {
                if let Some(handle) = self.access.lock().unwrap().clone() {
                    handle.replace(policy);
                }
                Err(ProviderError::new(
                    ProviderErrorKind::Connection,
                    "scripted connection reset",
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
    fn error_events(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Error { .. }))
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

struct GatewayOptions {
    retry_attempts: u32,
    fallback_enabled: bool,
    health: HealthPolicy,
    budget: RoutingBudgetPolicy,
    access: ModelAccessPolicy,
    catalog: Arc<StaticModelCatalog>,
}

impl Default for GatewayOptions {
    fn default() -> Self {
        Self {
            retry_attempts: 1,
            fallback_enabled: true,
            health: HealthPolicy::default(),
            budget: RoutingBudgetPolicy::default(),
            // Data age is out of scope for this suite: it asserts access
            // DECISIONS (who may dispatch, what a skip costs), not how old the
            // shipped price snapshot is. Leaving the production TTL in place
            // coupled every one of these tests to the wall clock, so they broke
            // the day the catalog evidence aged past `DEFAULT_PRICING_TTL_MS`
            // rather than when the access logic changed. Freshness has its own
            // test in `catalog_tests::test_pricing_evidence_ttl_still_denies_a_stale_record`.
            access: ModelAccessPolicy::free_only().with_pricing_ttl_ms(None),
            catalog: Arc::new(StaticModelCatalog::builtin()),
        }
    }
}

fn gateway(
    instances: Vec<ProviderInstanceConfig>,
    port: Arc<ScriptedPort>,
    options: GatewayOptions,
) -> ModelGatewayService {
    gateway_with_store(instances, port, options, None)
}

/// Gateway variant with an explicit shared provider-health store (P37).
fn gateway_with_store(
    instances: Vec<ProviderInstanceConfig>,
    port: Arc<ScriptedPort>,
    options: GatewayOptions,
    health_store: Option<Arc<dyn ProviderHealthStore>>,
) -> ModelGatewayService {
    let service = ModelGatewayService::new(
        options.catalog,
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
                max_attempts: options.retry_attempts,
                base_backoff_ms: 1,
                max_backoff_ms: 5,
            },
            fallback_enabled: options.fallback_enabled,
            buffer_events: 64,
            reliability: wind_model::routing::ReliabilityPolicy {
                health: options.health,
                budget: options.budget,
            },
            access: options.access,
        },
        vec![port as Arc<dyn ProviderPort>],
        Arc::new(NoCredentials),
        Arc::new(FixedIds(AtomicU64::new(0))) as Arc<dyn IdSource>,
    );
    match health_store {
        Some(store) => service.with_health_store(store),
        None => service,
    }
}

fn request(model: &str) -> ModelRequest {
    ModelRequest {
        request_id: "mreq_p36".to_string(),
        session_id: wind_kernel::SessionId::new("ses_p36").unwrap(),
        turn_id: wind_kernel::TurnId::new("trn_p36").unwrap(),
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
        correlation_id: "corr_p36".to_string(),
    }
}

fn stream(
    service: &ModelGatewayService,
    model: &str,
) -> (
    Result<wind_model::application::GatewayOutcome, wind_model::application::GatewayError>,
    Collector,
) {
    let mut collector = Collector::default();
    let outcome = service.stream(&request(model), &mut collector, &CancelToken::new());
    (outcome, collector)
}

fn skip_reason(attempts: &[AttemptRecord], instance_id: &str) -> Option<ModelAccessSkipReason> {
    attempts
        .iter()
        .find(|attempt| attempt.instance_id == instance_id)
        .and_then(|attempt| attempt.access_skip_reason)
}

fn paid_authorized(model: &str) -> ModelAccessPolicy {
    ModelAccessPolicy::new(
        CostRoutingMode::AuthorizedPaidFallback,
        UnknownCostPolicy::Deny,
        vec![PaidModelAuthorization::new("openrouter", model)],
    )
    // Same reason as `GatewayOptions::default`: see the note there. This suite
    // decides authorization, it does not audit price freshness.
    .with_pricing_ttl_ms(None)
}

// ---------------------------------------------------------------------------
// Group A — ModelCostClass normalization (unit-level assertions over the
// canonical catalog; serialization roundtrips live in `domain::access`).
// ---------------------------------------------------------------------------

#[test]
fn cost01_builtin_catalog_classes_are_canonical() {
    let catalog = StaticModelCatalog::builtin();
    let class = |needle: &str| catalog.model(needle).unwrap().cost_class;
    // Provider-declared free tiers and verified zero pricing.
    assert_eq!(class(KIRA_FREE_A), ModelCostClass::Free);
    assert_eq!(class(KIRA_FREE_B), ModelCostClass::Free);
    assert_eq!(class(OR_FREE), ModelCostClass::Free);
    assert_eq!(class(SCRIPTED), ModelCostClass::Free);
    // Verified positive pricing.
    assert_eq!(class(OR_PAID), ModelCostClass::Paid);
    // VND price fields are not verified USD pricing: unknown, not free.
    assert_eq!(class(KIRA_UNKNOWN), ModelCostClass::Unknown);
}

// ---------------------------------------------------------------------------
// Group B — default policy (no cost config).
// ---------------------------------------------------------------------------

#[test]
fn cost01_default_mode_is_free_only_and_denies_paid_and_unknown() {
    // Data age is out of scope here — see `GatewayOptions::default`.
    let policy = ModelAccessPolicy::default().with_pricing_ttl_ms(None);
    assert_eq!(policy.mode(), CostRoutingMode::FreeOnly);
    assert_eq!(policy.unknown_cost_policy(), UnknownCostPolicy::Deny);
    assert!(policy.authorized_paid_models().is_empty());

    let catalog = StaticModelCatalog::builtin();
    assert_eq!(
        policy.decide(catalog.model(KIRA_FREE_A).unwrap()),
        AccessDecision::Eligible
    );
    assert_eq!(
        policy.decide(catalog.model(OR_PAID).unwrap()),
        AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized)
    );
    assert_eq!(
        policy.decide(catalog.model(KIRA_UNKNOWN).unwrap()),
        AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost)
    );
}

#[test]
fn cost02_default_gateway_dispatches_free_and_denies_paid_without_network() {
    let port = Arc::new(ScriptedPort::new());
    port.script("free-main", vec![Behavior::Success]);
    port.script("paid-main", vec![Behavior::Success]);
    port.script("unknown-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("free-main", "openrouter", OR_FREE, vec![]),
            instance("paid-main", "openrouter", OR_PAID, vec![]),
            instance("unknown-main", "kira", KIRA_UNKNOWN, vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions::default(),
    );

    let (outcome, _) = stream(&service, OR_FREE);
    assert!(outcome.is_ok());
    assert_eq!(port.calls("free-main"), 1);

    let (paid, collector) = stream(&service, OR_PAID);
    let paid = paid.unwrap_err();
    assert_eq!(paid.error.kind, ProviderErrorKind::ModelAccessDenied);
    assert!(paid.exhausted);
    assert_eq!(port.calls("paid-main"), 0, "COST-02: no paid dispatch");
    assert_eq!(
        skip_reason(&paid.attempts, "paid-main"),
        Some(ModelAccessSkipReason::PaidNotAuthorized)
    );
    assert_eq!(
        collector.error_events(),
        1,
        "exactly one terminal Error event"
    );

    let (unknown, _) = stream(&service, KIRA_UNKNOWN);
    let unknown = unknown.unwrap_err();
    assert_eq!(unknown.error.kind, ProviderErrorKind::ModelAccessDenied);
    assert_eq!(
        port.calls("unknown-main"),
        0,
        "COST-03: no unknown dispatch"
    );
    assert_eq!(
        skip_reason(&unknown.attempts, "unknown-main"),
        Some(ModelAccessSkipReason::UnknownModelCost)
    );
}

// ---------------------------------------------------------------------------
// Group C — free-only routing: paid fallback is never called.
// ---------------------------------------------------------------------------

#[test]
fn cost02_free_routes_exhaust_then_paid_is_skipped() {
    let port = Arc::new(ScriptedPort::new());
    port.script("kira-a", vec![Behavior::RateLimited]);
    port.script(
        "or-free",
        vec![Behavior::Failure(ProviderErrorKind::ServiceUnavailable)],
    );
    port.script("or-paid", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("kira-a", "kira", KIRA_FREE_A, vec![OR_FREE, OR_PAID]),
            instance("or-free", "openrouter", OR_FREE, vec![]),
            instance("or-paid", "openrouter", OR_PAID, vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions::default(),
    );

    let (outcome, _) = stream(&service, KIRA_FREE_A);
    let error = outcome.unwrap_err();
    assert!(error.exhausted);
    assert_eq!(port.calls("kira-a"), 1, "429 never retries the same route");
    assert_eq!(port.calls("or-free"), 1);
    assert_eq!(
        port.calls("or-paid"),
        0,
        "COST-02: paid C was never dispatched"
    );
    assert_eq!(
        skip_reason(&error.attempts, "or-paid"),
        Some(ModelAccessSkipReason::PaidNotAuthorized)
    );
    let runtime = error.to_runtime_error("corr_p36");
    let routes = runtime.details_safe.as_ref().unwrap()["routes"]
        .as_array()
        .unwrap();
    let paid = routes
        .iter()
        .find(|route| route["instance"] == "or-paid")
        .expect("paid route is visible in the exhaustion summary");
    assert_eq!(paid["cost_class"], "paid");
    assert_eq!(paid["access_skip_reason"], "paid_not_authorized");
    assert_eq!(paid["skipped"], true);
    assert_eq!(paid["attempt"], 0);
}

// ---------------------------------------------------------------------------
// Group D/E — explicit paid authorization.
// ---------------------------------------------------------------------------

#[test]
fn cost07_paid_fallback_requires_explicit_authorization() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "free-a",
        vec![Behavior::Failure(ProviderErrorKind::Connection)],
    );
    port.script("paid-b", vec![Behavior::Success]);
    port.script("paid-c", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance(
                "free-a",
                "openrouter",
                OR_FREE,
                vec![OR_PAID, "openrouter/anthropic/claude-sonnet-5"],
            ),
            instance("paid-b", "openrouter", OR_PAID, vec![]),
            instance(
                "paid-c",
                "openrouter",
                "openrouter/anthropic/claude-sonnet-5",
                vec![],
            ),
        ],
        Arc::clone(&port),
        GatewayOptions {
            access: paid_authorized(OR_PAID),
            ..GatewayOptions::default()
        },
    );

    let (outcome, _) = stream(&service, OR_FREE);
    let outcome = outcome.expect("authorized paid fallback serves the request");
    assert_eq!(outcome.instance_id, "paid-b");
    assert_eq!(port.calls("free-a"), 1);
    assert_eq!(port.calls("paid-b"), 1);
    assert_eq!(
        port.calls("paid-c"),
        0,
        "COST-02: unauthorized paid C must not be dispatched"
    );
}

#[test]
fn cost04_free_candidate_succeeds_so_paid_stays_unused() {
    let port = Arc::new(ScriptedPort::new());
    port.script("free-a", vec![Behavior::Success]);
    port.script("paid-b", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("free-a", "openrouter", OR_FREE, vec![OR_PAID]),
            instance("paid-b", "openrouter", OR_PAID, vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            access: paid_authorized(OR_PAID),
            ..GatewayOptions::default()
        },
    );
    let (outcome, _) = stream(&service, OR_FREE);
    assert!(outcome.is_ok());
    assert_eq!(port.calls("free-a"), 1);
    assert_eq!(
        port.calls("paid-b"),
        0,
        "COST-04: an authorized paid route never precedes a free one"
    );
}

#[test]
fn authorized_paid_never_precedes_a_free_candidate() {
    let port = Arc::new(ScriptedPort::new());
    port.script("free-a", vec![Behavior::Success]);
    port.script("paid-b", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("free-a", "openrouter", OR_FREE, vec![]),
            instance("paid-b", "openrouter", OR_PAID, vec![OR_FREE]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            access: ModelAccessPolicy::new(
                CostRoutingMode::AuthorizedPaidFallback,
                UnknownCostPolicy::Deny,
                vec![PaidModelAuthorization::new("openrouter", OR_PAID)],
            )
            .with_pricing_ttl_ms(None), // data age out of scope: see GatewayOptions::default
            ..GatewayOptions::default()
        },
    );
    // The request is pinned to the authorized paid model whose configured
    // fallback is a free model. Even with authorization present, the eligible
    // free fallback must be tried before the paid primary.
    let (outcome, _) = stream(&service, OR_PAID);
    let outcome = outcome.expect("an eligible route serves the request");
    assert_eq!(outcome.instance_id, "free-a");
    assert_eq!(port.calls("free-a"), 1);
    assert_eq!(
        port.calls("paid-b"),
        0,
        "an authorized paid route never precedes a free candidate"
    );
}

// ---------------------------------------------------------------------------
// Group F — unknown cost.
// ---------------------------------------------------------------------------

#[test]
fn cost03_unknown_cost_is_denied_without_network_dispatch() {
    let port = Arc::new(ScriptedPort::new());
    port.script("mystery", vec![Behavior::Success]);
    let service = gateway(
        vec![instance("mystery", "kira", KIRA_UNKNOWN, vec![])],
        Arc::clone(&port),
        GatewayOptions::default(),
    );
    let (outcome, _) = stream(&service, KIRA_UNKNOWN);
    let error = outcome.unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::ModelAccessDenied);
    assert_eq!(
        port.total_calls(),
        0,
        "COST-03: unknown cost never dispatches"
    );
    assert_eq!(
        skip_reason(&error.attempts, "mystery"),
        Some(ModelAccessSkipReason::UnknownModelCost)
    );
}

// ---------------------------------------------------------------------------
// Group G — reliability cannot bypass authorization (COST-04/05/06).
// ---------------------------------------------------------------------------

#[test]
fn cost04_reliability_failures_cannot_reach_an_unauthorized_paid_route() {
    for failure in [
        ProviderErrorKind::RateLimit,
        ProviderErrorKind::ServiceUnavailable,
        ProviderErrorKind::Timeout,
        ProviderErrorKind::Connection,
    ] {
        let port = Arc::new(ScriptedPort::new());
        port.script("free-a", vec![Behavior::Failure(failure)]);
        port.script("paid-b", vec![Behavior::Success]);
        let service = gateway(
            vec![
                instance("free-a", "openrouter", OR_FREE, vec![OR_PAID]),
                instance("paid-b", "openrouter", OR_PAID, vec![]),
            ],
            Arc::clone(&port),
            GatewayOptions {
                retry_attempts: 3,
                ..GatewayOptions::default()
            },
        );
        let (outcome, _) = stream(&service, OR_FREE);
        let error = outcome.unwrap_err();
        assert!(error.exhausted, "{failure:?}");
        assert_eq!(
            port.calls("paid-b"),
            0,
            "{failure:?}: reliability must not bypass paid authorization"
        );
        assert_eq!(
            skip_reason(&error.attempts, "paid-b"),
            Some(ModelAccessSkipReason::PaidNotAuthorized)
        );
    }
}

#[test]
fn cost06_circuit_open_cannot_reach_an_unauthorized_paid_route() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "free-a",
        vec![Behavior::Failure(ProviderErrorKind::ServiceUnavailable)],
    );
    port.script("paid-b", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("free-a", "openrouter", OR_FREE, vec![OR_PAID]),
            instance("paid-b", "openrouter", OR_PAID, vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            health: HealthPolicy {
                failure_threshold: 1,
                failure_window_ms: 30_000,
                cooldown_ms: 60_000,
                ..HealthPolicy::default()
            },
            ..GatewayOptions::default()
        },
    );

    let (first, _) = stream(&service, OR_FREE);
    let first = first.unwrap_err();
    assert_eq!(port.calls("free-a"), 1, "circuit trips after one failure");
    assert_eq!(port.calls("paid-b"), 0);
    let (second, _) = stream(&service, OR_FREE);
    let second = second.unwrap_err();
    assert!(second.exhausted);
    assert_eq!(
        port.calls("free-a"),
        1,
        "the open circuit must not be retried"
    );
    assert_eq!(
        port.calls("paid-b"),
        0,
        "COST-06: an open circuit cannot bypass paid authorization"
    );
    assert_eq!(first.error.kind, ProviderErrorKind::ServiceUnavailable);
}

// ---------------------------------------------------------------------------
// Group H — skipped candidates do not consume the physical-attempt budget.
// ---------------------------------------------------------------------------

#[test]
fn cost11_skipped_paid_candidates_do_not_consume_attempt_budget() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "free-a",
        vec![Behavior::Failure(ProviderErrorKind::Connection)],
    );
    port.script("paid-b", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("free-a", "openrouter", OR_FREE, vec![OR_PAID]),
            instance("paid-b", "openrouter", OR_PAID, vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            retry_attempts: 2,
            budget: RoutingBudgetPolicy {
                max_total_attempts: 1,
                max_provider_switches: 1,
                max_model_switches: 1,
            },
            ..GatewayOptions::default()
        },
    );
    let (outcome, _) = stream(&service, OR_FREE);
    let error = outcome.unwrap_err();
    assert!(error.exhausted);
    // G4.2: the reported error is the free route's own failure, not the budget
    // refusal that followed it. This assertion used to require the fabricated
    // "total attempt budget" summary, which is exactly what the exhaustion
    // branch no longer reports. The Group H claim — a skipped candidate
    // consumed no budget — is proved by the dispatch counts and the attempt
    // record below, which this test still asserts unchanged.
    assert_eq!(
        error.error.kind,
        ProviderErrorKind::Connection,
        "the refusal is a consequence of the free route's failure, not the cause: {}",
        error.error.message_safe
    );
    assert_eq!(port.calls("free-a"), 1, "exactly one physical dispatch");
    assert_eq!(port.calls("paid-b"), 0);
    let paid = error
        .attempts
        .iter()
        .find(|attempt| attempt.instance_id == "paid-b")
        .unwrap();
    assert!(paid.skipped);
    assert_eq!(paid.attempt, 0, "candidate considered, not dispatched");
    assert_eq!(paid.cost_class, Some(ModelCostClass::Paid));
    assert_eq!(
        paid.access_skip_reason,
        Some(ModelAccessSkipReason::PaidNotAuthorized)
    );
}

// ---------------------------------------------------------------------------
// Group I/J — policy snapshot per logical request, revocation.
// ---------------------------------------------------------------------------

#[test]
fn cost08_policy_is_snapshotted_per_logical_request() {
    let port = Arc::new(ScriptedPort::new());
    // Request 1: free A publishes revision 2 (paid B authorized) mid-attempt,
    // then fails. The running request must still deny B.
    // Request 2: A fails again, but B is now authorized and must be used.
    port.script(
        "free-a",
        vec![
            Behavior::UpdatePolicyThenFail(paid_authorized(OR_PAID)),
            Behavior::Failure(ProviderErrorKind::Connection),
        ],
    );
    port.script("paid-b", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("free-a", "openrouter", OR_FREE, vec![OR_PAID]),
            instance("paid-b", "openrouter", OR_PAID, vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            // Revision 1: paid B is NOT authorized.
            access: ModelAccessPolicy::new(
                CostRoutingMode::AuthorizedPaidFallback,
                UnknownCostPolicy::Deny,
                Vec::new(),
            )
            .with_pricing_ttl_ms(None), // data age out of scope: see GatewayOptions::default
            ..GatewayOptions::default()
        },
    );
    port.observe_access(service.access_handle());
    assert_eq!(service.access_policy().revision(), 1);

    let (first, _) = stream(&service, OR_FREE);
    let first = first.unwrap_err();
    assert!(first.exhausted);
    assert_eq!(
        port.calls("paid-b"),
        0,
        "COST-08: the in-flight request keeps revision 1"
    );
    assert_eq!(
        skip_reason(&first.attempts, "paid-b"),
        Some(ModelAccessSkipReason::PaidNotAuthorized)
    );
    assert_eq!(service.access_policy().revision(), 2);

    let (second, _) = stream(&service, OR_FREE);
    let second = second.expect("the new request sees revision 2");
    assert_eq!(second.instance_id, "paid-b");
    assert_eq!(port.calls("paid-b"), 1);
}

#[test]
fn cost02_revoked_authorization_applies_to_new_requests() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "free-a",
        vec![Behavior::Failure(ProviderErrorKind::Connection)],
    );
    port.script("paid-b", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("free-a", "openrouter", OR_FREE, vec![OR_PAID]),
            instance("paid-b", "openrouter", OR_PAID, vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            access: paid_authorized(OR_PAID),
            ..GatewayOptions::default()
        },
    );

    let (first, _) = stream(&service, OR_FREE);
    assert_eq!(
        first.expect("authorized at revision 1").instance_id,
        "paid-b"
    );
    assert_eq!(port.calls("paid-b"), 1);

    let handle = service.access_handle();
    handle.revoke_paid("openrouter", OR_PAID);
    let (second, _) = stream(&service, OR_FREE);
    let second = second.unwrap_err();
    assert!(second.exhausted);
    assert_eq!(
        port.calls("paid-b"),
        1,
        "the revoked paid route must not be dispatched again"
    );
    assert_eq!(
        skip_reason(&second.attempts, "paid-b"),
        Some(ModelAccessSkipReason::PaidNotAuthorized)
    );
}

// ---------------------------------------------------------------------------
// Group K/L/M — catalog transition, provider scoping, extensibility.
// ---------------------------------------------------------------------------

fn provider_record(id: &str) -> ProviderRecord {
    ProviderRecord {
        provider_id: id.to_string(),
        protocol: ProviderProtocol::Scripted,
        display_name: id.to_string(),
        default_endpoint: None,
    }
}

fn model_record(provider_id: &str, id: &str, cost_class: ModelCostClass) -> ModelRecord {
    model_record_with(provider_id, id, id, cost_class)
}

/// Record with an explicit provider-facing id. `validate()` rejects two records
/// that share a `provider_model_id` (the chosen provider would be an accident of
/// ordering), so a fixture that needs the same model id under two providers must
/// give them distinct upstream ids.
fn model_record_with(
    provider_id: &str,
    id: &str,
    provider_model_id: &str,
    cost_class: ModelCostClass,
) -> ModelRecord {
    ModelRecord {
        model_id: format!("{provider_id}/{id}"),
        provider_id: provider_id.to_string(),
        provider_model_id: provider_model_id.to_string(),
        display_name: id.to_string(),
        // Aliases are catalog-global; the provider-facing id is enough.
        aliases: Vec::new(),
        capabilities: ModelCapabilitySet::new()
            .supported(ModelCapability::Text)
            .supported(ModelCapability::Streaming),
        context_limit: Some(8_192),
        max_output_tokens: Some(2_048),
        pricing: None,
        cost_class,
        cost_evidence: Some(wind_model::domain::ModelCostEvidence::new(
            "model-access-policy-test-fixture",
            wind_kernel::Timestamp::now_utc(),
        )),
    }
}

fn custom_catalog(providers: Vec<&str>, models: Vec<ModelRecord>) -> Arc<StaticModelCatalog> {
    Arc::new(
        StaticModelCatalog::new(providers.into_iter().map(provider_record).collect(), models)
            .unwrap(),
    )
}

#[test]
fn cost09_free_to_paid_catalog_transition_requires_authorization() {
    let port = Arc::new(ScriptedPort::new());
    port.script("acme-main", vec![Behavior::Success]);

    let free_catalog = custom_catalog(
        vec!["acme"],
        vec![model_record("acme", "model-x", ModelCostClass::Free)],
    );
    let free_service = gateway(
        vec![instance("acme-main", "acme", "acme/model-x", vec![])],
        Arc::clone(&port),
        GatewayOptions {
            catalog: free_catalog,
            ..GatewayOptions::default()
        },
    );
    let (outcome, _) = stream(&free_service, "acme/model-x");
    assert!(outcome.is_ok(), "a Free record is eligible by default");
    assert_eq!(port.calls("acme-main"), 1);

    // Catalog refresh: same provider+model id, now Paid, no authorization.
    let paid_catalog = custom_catalog(
        vec!["acme"],
        vec![model_record("acme", "model-x", ModelCostClass::Paid)],
    );
    let paid_service = gateway(
        vec![instance("acme-main", "acme", "acme/model-x", vec![])],
        Arc::clone(&port),
        GatewayOptions {
            catalog: paid_catalog,
            ..GatewayOptions::default()
        },
    );
    let (outcome, _) = stream(&paid_service, "acme/model-x");
    let error = outcome.unwrap_err();
    assert!(error.exhausted);
    assert_eq!(
        port.calls("acme-main"),
        1,
        "COST-09: FREE->PAID becomes denied without explicit authorization"
    );
    assert_eq!(
        skip_reason(&error.attempts, "acme-main"),
        Some(ModelAccessSkipReason::PaidNotAuthorized)
    );
}

#[test]
fn cost07_authorization_is_provider_and_model_scoped() {
    let port = Arc::new(ScriptedPort::new());
    port.script("openrouter-main", vec![Behavior::Success]);
    port.script("kira-main", vec![Behavior::Success]);
    let catalog = custom_catalog(
        vec!["openrouter", "kira"],
        vec![
            // Same model id under two providers, distinct upstream ids: the
            // catalog forbids sharing a `provider_model_id`, and authorization
            // is matched on `model_id`, so scoping is still what is under test.
            model_record_with(
                "openrouter",
                "model-x",
                "openrouter/model-x",
                ModelCostClass::Paid,
            ),
            model_record_with("kira", "model-x", "kira/model-x", ModelCostClass::Paid),
        ],
    );
    let service = gateway(
        vec![
            instance(
                "openrouter-main",
                "openrouter",
                "openrouter/model-x",
                vec![],
            ),
            instance("kira-main", "kira", "kira/model-x", vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            catalog,
            access: ModelAccessPolicy::new(
                CostRoutingMode::AuthorizedPaidFallback,
                UnknownCostPolicy::Deny,
                vec![PaidModelAuthorization::new(
                    "openrouter",
                    "openrouter/model-x",
                )],
            ),
            ..GatewayOptions::default()
        },
    );

    let (openrouter, _) = stream(&service, "openrouter/model-x");
    assert!(openrouter.is_ok(), "authorized (openrouter, model-x)");
    assert_eq!(port.calls("openrouter-main"), 1);

    let (kira, _) = stream(&service, "kira/model-x");
    let kira = kira.unwrap_err();
    assert!(kira.exhausted);
    assert_eq!(
        port.calls("kira-main"),
        0,
        "COST-07: authorization is provider+model scoped"
    );
}

#[test]
fn cost10_third_provider_needs_no_core_change() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "acme-free",
        vec![Behavior::Failure(ProviderErrorKind::Connection)],
    );
    port.script("acme-paid", vec![Behavior::Success]);
    let catalog = custom_catalog(
        vec!["acme"],
        vec![
            model_record("acme", "free-x", ModelCostClass::Free),
            model_record("acme", "paid-y", ModelCostClass::Paid),
        ],
    );

    // Default policy: the third provider's free model works, paid is denied.
    let default_service = gateway(
        vec![
            instance("acme-free", "acme", "acme/free-x", vec!["acme/paid-y"]),
            instance("acme-paid", "acme", "acme/paid-y", vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            catalog: Arc::clone(&catalog),
            ..GatewayOptions::default()
        },
    );
    let (outcome, _) = stream(&default_service, "acme/free-x");
    let error = outcome.unwrap_err();
    assert!(error.exhausted);
    assert_eq!(
        port.calls("acme-paid"),
        0,
        "COST-10: paid denied by default"
    );
    assert_eq!(
        skip_reason(&error.attempts, "acme-paid"),
        Some(ModelAccessSkipReason::PaidNotAuthorized)
    );

    // Same core, explicit authorization: the paid route is used as fallback.
    let authorized_service = gateway(
        vec![
            instance("acme-free", "acme", "acme/free-x", vec!["acme/paid-y"]),
            instance("acme-paid", "acme", "acme/paid-y", vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            catalog,
            access: ModelAccessPolicy::new(
                CostRoutingMode::AuthorizedPaidFallback,
                UnknownCostPolicy::Deny,
                vec![PaidModelAuthorization::new("acme", "paid-y")],
            ),
            ..GatewayOptions::default()
        },
    );
    let (outcome, _) = stream(&authorized_service, "acme/free-x");
    assert_eq!(
        outcome
            .expect("authorized third-provider fallback")
            .instance_id,
        "acme-paid"
    );
}

// ---------------------------------------------------------------------------
// Cross-cutting: no credential/secret strings in access diagnostics.
// ---------------------------------------------------------------------------

#[test]
fn cost12_access_diagnostics_never_contain_credentials() {
    let port = Arc::new(ScriptedPort::new());
    port.script("paid-main", vec![Behavior::Success]);
    let service = gateway(
        vec![instance("paid-main", "openrouter", OR_PAID, vec![])],
        Arc::clone(&port),
        GatewayOptions::default(),
    );
    let (outcome, _) = stream(&service, OR_PAID);
    let error = outcome.unwrap_err();
    let serialized = serde_json::to_string(&error.to_runtime_error("corr_p36"))
        .unwrap()
        .to_lowercase();
    for forbidden in ["bearer", "api_key", "apikey", "authorization:", "sk-"] {
        assert!(
            !serialized.contains(forbidden),
            "access diagnostics leaked {forbidden}"
        );
    }
    assert!(serialized.contains("paid_not_authorized"));
}

// ---------------------------------------------------------------------------
// ModelDescriptor helpers used above stay canonical (guard against accidental
// RecordModel drift).
// ---------------------------------------------------------------------------

#[test]
fn resolved_models_expose_the_canonical_cost_class() {
    let catalog = StaticModelCatalog::builtin();
    let resolved: ResolvedModel = catalog.resolve(OR_PAID).unwrap();
    assert_eq!(resolved.model.cost_class, ModelCostClass::Paid);
    let resolved = catalog.resolve(KIRA_FREE_B).unwrap();
    assert_eq!(resolved.model.cost_class, ModelCostClass::Free);
}

// ---------------------------------------------------------------------------
// P37 — pricing freshness.
// ---------------------------------------------------------------------------

fn model_record_with_evidence(
    provider_id: &str,
    id: &str,
    cost_class: ModelCostClass,
    observed_at: wind_kernel::Timestamp,
    ttl_ms: Option<u64>,
) -> ModelRecord {
    let mut record = model_record(provider_id, id, cost_class);
    record.cost_evidence = Some(match ttl_ms {
        Some(ttl) => {
            wind_model::domain::ModelCostEvidence::new("p37-test-observation", observed_at)
                .with_ttl_ms(ttl)
        }
        None => wind_model::domain::ModelCostEvidence::new("p37-test-observation", observed_at),
    });
    record
}

#[test]
fn p37_fresh_free_is_allowed_and_stale_free_is_denied_without_network() {
    let port = Arc::new(ScriptedPort::new());
    port.script("stale-main", vec![Behavior::Success]);
    port.script("fresh-main", vec![Behavior::Success]);
    let now = wind_kernel::Timestamp::now_utc();
    let catalog = custom_catalog(
        vec!["acme"],
        vec![
            model_record_with_evidence(
                "acme",
                "stale",
                ModelCostClass::Free,
                now.plus_seconds(-3_600).unwrap(),
                Some(60_000),
            ),
            model_record_with_evidence("acme", "fresh", ModelCostClass::Free, now, Some(3_600_000)),
        ],
    );
    let service = gateway(
        vec![
            instance("stale-main", "acme", "acme/stale", vec![]),
            instance("fresh-main", "acme", "acme/fresh", vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            catalog,
            ..GatewayOptions::default()
        },
    );

    let (stale, _) = stream(&service, "acme/stale");
    let stale = stale.unwrap_err();
    assert!(stale.exhausted);
    assert_eq!(
        port.calls("stale-main"),
        0,
        "P37: stale Free evidence must not dispatch"
    );
    assert_eq!(
        skip_reason(&stale.attempts, "stale-main"),
        Some(ModelAccessSkipReason::UnknownModelCost)
    );

    let (fresh, _) = stream(&service, "acme/fresh");
    assert!(fresh.is_ok(), "fresh Free evidence stays eligible");
    assert_eq!(port.calls("fresh-main"), 1);
}

#[test]
fn p37_unknown_cost_is_denied_even_when_authorized() {
    let port = Arc::new(ScriptedPort::new());
    port.script("mystery-main", vec![Behavior::Success]);
    let catalog = custom_catalog(
        vec!["acme"],
        vec![model_record("acme", "mystery-x", ModelCostClass::Unknown)],
    );
    let service = gateway(
        vec![instance("mystery-main", "acme", "acme/mystery-x", vec![])],
        Arc::clone(&port),
        GatewayOptions {
            catalog,
            access: ModelAccessPolicy::new(
                CostRoutingMode::AuthorizedPaidFallback,
                UnknownCostPolicy::Deny,
                vec![PaidModelAuthorization::new("acme", "mystery-x")],
            ),
            ..GatewayOptions::default()
        },
    );
    let (outcome, _) = stream(&service, "acme/mystery-x");
    let error = outcome.unwrap_err();
    assert!(error.exhausted);
    assert_eq!(
        port.total_calls(),
        0,
        "P37: authorization never rescues unknown pricing"
    );
    assert_eq!(
        skip_reason(&error.attempts, "mystery-main"),
        Some(ModelAccessSkipReason::UnknownModelCost)
    );
    assert_eq!(
        service
            .metrics()
            .unknown_dispatch_count
            .load(Ordering::Relaxed),
        0
    );
}

#[test]
fn p37_free_only_invariant_counters_stay_zero() {
    let port = Arc::new(ScriptedPort::new());
    port.script("free-main", vec![Behavior::Success]);
    port.script("paid-main", vec![Behavior::Success]);
    port.script("unknown-main", vec![Behavior::Success]);
    let service = gateway(
        vec![
            instance("free-main", "openrouter", OR_FREE, vec![]),
            instance("paid-main", "openrouter", OR_PAID, vec![]),
            instance("unknown-main", "kira", KIRA_UNKNOWN, vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions::default(),
    );
    assert!(stream(&service, OR_FREE).0.is_ok());
    assert!(stream(&service, OR_PAID).0.is_err());
    assert!(stream(&service, KIRA_UNKNOWN).0.is_err());
    let metrics = service.metrics();
    assert_eq!(
        metrics.paid_dispatch_count.load(Ordering::Relaxed),
        0,
        "FREE_ONLY paid_dispatch_count must be 0"
    );
    assert_eq!(
        metrics.unknown_dispatch_count.load(Ordering::Relaxed),
        0,
        "unknown_dispatch_count must always be 0"
    );
    assert_eq!(metrics.rate_limit_events.load(Ordering::Relaxed), 0);
    assert_eq!(
        port.calls("free-main") + port.calls("paid-main") + port.calls("unknown-main"),
        1,
        "only the free route was physically dispatched"
    );
}

// ---------------------------------------------------------------------------
// P37 — tool-payload compatibility gate.
// ---------------------------------------------------------------------------

#[test]
fn p37_incompatible_tool_model_is_skipped_before_network_dispatch() {
    let port = Arc::new(ScriptedPort::new());
    port.script(
        "tool-primary",
        vec![Behavior::Failure(ProviderErrorKind::Connection)],
    );
    port.script("text-only-fallback", vec![Behavior::Success]);

    let mut tool_ok = model_record("acme", "tool-ok", ModelCostClass::Free);
    tool_ok.capabilities = tool_ok
        .capabilities
        .with(ModelCapability::Tools, CapabilitySupport::Supported);
    let mut text_only = model_record("acme", "text-only", ModelCostClass::Free);
    text_only.capabilities = text_only
        .capabilities
        .with(ModelCapability::Tools, CapabilitySupport::Unsupported);
    let catalog = custom_catalog(vec!["acme"], vec![tool_ok, text_only]);

    let service = gateway(
        vec![
            instance(
                "tool-primary",
                "acme",
                "acme/tool-ok",
                vec!["acme/text-only"],
            ),
            instance("text-only-fallback", "acme", "acme/text-only", vec![]),
        ],
        Arc::clone(&port),
        GatewayOptions {
            catalog,
            ..GatewayOptions::default()
        },
    );

    let mut tool_request = request("acme/tool-ok");
    tool_request.required_capabilities = vec![
        ModelCapability::Text,
        ModelCapability::Streaming,
        ModelCapability::Tools,
    ];
    let mut collector = Collector::default();
    let outcome = service.stream(&tool_request, &mut collector, &CancelToken::new());
    let error = outcome.unwrap_err();
    assert!(error.exhausted);
    assert_eq!(port.calls("tool-primary"), 1);
    assert_eq!(
        port.calls("text-only-fallback"),
        0,
        "P37: an incompatible tool model is rejected before dispatch"
    );
    assert!(
        error
            .attempts
            .iter()
            .all(|attempt| attempt.instance_id != "text-only-fallback"),
        "the capability gate skips the fallback entirely"
    );
}

// ---------------------------------------------------------------------------
// P37 — shared provider health across workers.
// ---------------------------------------------------------------------------

#[test]
fn p37_worker_b_skips_account_after_worker_a_receives_429() {
    let store: Arc<dyn ProviderHealthStore> = Arc::new(InMemoryProviderHealthStore::new());
    let port_a = Arc::new(ScriptedPort::new());
    port_a.script("shared-main", vec![Behavior::RateLimited]);
    let port_b = Arc::new(ScriptedPort::new());
    port_b.script("shared-main", vec![Behavior::Success]);

    let instances = || vec![instance("shared-main", "openrouter", OR_FREE, vec![])];
    let service_a = gateway_with_store(
        instances(),
        Arc::clone(&port_a),
        GatewayOptions::default(),
        Some(Arc::clone(&store)),
    );
    let service_b = gateway_with_store(
        instances(),
        Arc::clone(&port_b),
        GatewayOptions::default(),
        Some(Arc::clone(&store)),
    );

    let (first, _) = stream(&service_a, OR_FREE);
    let first = first.unwrap_err();
    assert!(first.exhausted);
    assert_eq!(port_a.calls("shared-main"), 1);
    assert_eq!(
        service_a
            .metrics()
            .rate_limit_events
            .load(Ordering::Relaxed),
        1
    );

    let (second, _) = stream(&service_b, OR_FREE);
    let second = second.unwrap_err();
    assert!(second.exhausted);
    assert_eq!(
        port_b.calls("shared-main"),
        0,
        "P37: worker B must not hammer the account worker A just rate limited"
    );
    assert_eq!(
        service_b.metrics().cooldown_skips.load(Ordering::Relaxed),
        1,
        "the skip is counted as a cooldown skip, not a dispatch"
    );
}
