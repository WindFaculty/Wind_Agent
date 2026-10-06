//! P3.4 — the caller can state who it is, and stating it changes nothing else.
//!
//! The gap this closes is narrow and specific. `SampleIdentity`
//! (`routing/model_profile/identity.rs`) has split populations on
//! `agent_version` and `tool_schema_version` since P3.4, and the dispatch path
//! has recorded every physical attempt since P3.2 — but nothing connected the
//! two: `ModelRequest` carries no identity and the gateway had no parameter for
//! it. The components existed, the observations existed, the link did not.
//!
//! What arrived is deliberately small:
//!
//! * [`CallerProvenance`] — optional, all fields default, names only. It is a
//!   separate argument to `stream_with_provenance` rather than a field on
//!   `ModelRequest`, because the request is the frozen provider-facing protocol
//!   and this is a diagnostic.
//! * `ModelAttemptEvent::provenance` — the same value copied onto the raw fact.
//!   Skipped while serializing when absent, so an event that declares nothing
//!   serializes to exactly the field set it had before.
//!
//! What did **not** arrive, and is asserted below rather than assumed: no new
//! profile key, no second set of statistics, no prompt or request content, and no
//! routing, retry, health or timeout decision that can see the new value. The
//! profile still accumulates under the bare `model_id` key exactly as before, so
//! `identity_snapshots` stays empty — the raw fact carries the identity, and the
//! identity-keyed record remains the open item the roadmap already names.
//!
//! Offline by construction: the `scripted` protocol never opens a socket.

mod support;

use std::sync::Arc;
use support::{InvariantPort, Step};
use wind_kernel::{IdKind, IdSource};
use wind_model::application::{
    ConsumeOutcome, GatewayConfig, GatewayConsumer, GatewayError, GatewayLimits, GatewayOutcome,
    ModelAttemptEvent, ModelGatewayService, ModelProfileInstrumentation, ProviderInstanceConfig,
    RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CallerProvenance, CancelToken, ModelRequest, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderInstanceId, RequestTimeouts,
};
use wind_model::ports::ProviderPort;
use wind_model::routing::model_profile::ModelOutcome;

const MODEL: &str = "scripted/main";

/// Consumer that accepts everything, so the request runs to a verdict.
#[derive(Default)]
struct Collect;

impl GatewayConsumer for Collect {
    fn on_event(&mut self, _event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        Ok(ConsumeOutcome::Continue)
    }
}

struct CountingIds(std::sync::atomic::AtomicU64);

impl IdSource for CountingIds {
    fn next_id(&self, kind: IdKind) -> String {
        let next = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        format!("{}{next}", kind.prefix())
    }
}

/// One scripted instance, with `max_attempts` same-route retries allowed.
fn gateway(port: Arc<dyn ProviderPort>, max_attempts: u32) -> ModelGatewayService {
    ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances: vec![ProviderInstanceConfig {
                instance_id: ProviderInstanceId::new("scripted-main"),
                provider_id: "scripted".to_string(),
                protocol: ProviderProtocol::Scripted,
                endpoint: None,
                credential_ref: None,
                model_id: MODEL.to_string(),
                fallback_model_ids: Vec::new(),
                timeouts: RequestTimeouts::default(),
                max_output_tokens: None,
            }],
            default_instance_id: None,
            limits: GatewayLimits {
                max_input_tokens: Some(100_000),
                max_output_tokens: Some(4_096),
                max_request_duration_ms: 5_000,
                max_concurrent_requests: 2,
                acquire_timeout_ms: 500,
                max_estimated_cost_usd: None,
            },
            retry: RetryPolicy {
                max_attempts,
                base_backoff_ms: 1,
                max_backoff_ms: 2,
            },
            fallback_enabled: false,
            buffer_events: 64,
            reliability: wind_model::routing::ReliabilityPolicy::default(),
            access: wind_model::routing::ModelAccessPolicy::default().with_pricing_ttl_ms(None),
        },
        vec![port],
        Arc::new(support::NoCredentials),
        Arc::new(CountingIds(std::sync::atomic::AtomicU64::new(0))),
    )
}

fn ok_port() -> Arc<dyn ProviderPort> {
    Arc::new(InvariantPort {
        steps: vec![Step::Text("hello".to_string()), Step::Complete],
    })
}

fn failing_port() -> Arc<dyn ProviderPort> {
    Arc::new(InvariantPort {
        steps: vec![Step::Fail(ProviderError::new(
            ProviderErrorKind::ServiceUnavailable,
            "provider is down",
        ))],
    })
}

fn request(request_id: &str) -> ModelRequest {
    let mut request = support::request(RequestTimeouts::default());
    request.request_id = request_id.to_string();
    request
}

fn declared() -> CallerProvenance {
    CallerProvenance::new()
        .with_agent_version("wind-agent/0.1.0")
        .with_tool_schema_version("tools/3")
        .with_task_class("coding")
        .with_workflow("coding_loop")
        .with_prompt_version("prompt/9")
}

/// Drive one request through the production entry point and hand back whatever
/// it produced. `sink` is the [`GatewayConsumer`] side of the gateway.
fn run(
    gateway: &ModelGatewayService,
    id: &str,
    prov: Option<&CallerProvenance>,
) -> Result<GatewayOutcome, Box<GatewayError>> {
    let mut sink = Collect;
    let token = CancelToken::new();
    let req = request(id);
    gateway
        .stream_with_provenance(&req, prov, &mut sink, &token)
        .map_err(Box::new)
}

/// A caller that knows who it is gets that identity onto the raw fact of every
/// physical attempt it makes — through the production entry point, against a
/// real provider port.
#[test]
fn a_declared_identity_reaches_the_raw_attempt_fact() {
    let gateway = gateway(ok_port(), 1);
    let declared = declared();

    let outcome = run(&gateway, "req_declared", Some(&declared));
    assert!(outcome.is_ok(), "the request reaches the provider");

    let events = gateway.profiles().events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].provenance.as_ref(),
        Some(&declared),
        "the declared identity must survive the dispatch path verbatim"
    );
    assert_eq!(events[0].request_id, "req_declared");
    assert_eq!(events[0].model_id, MODEL);
}

/// The pre-existing entry point declares nothing, and an event without
/// provenance serializes to exactly the field set it had before: the durable
/// sinks map these fields onto columns, so a new key would be a contract change.
#[test]
fn the_existing_entry_point_declares_nothing_and_serializes_as_before() {
    let gateway = gateway(ok_port(), 1);
    let req = request("req_legacy");
    let mut sink = Collect;
    let token = CancelToken::new();

    let legacy = gateway.stream(&req, &mut sink, &token);
    assert!(legacy.is_ok(), "the legacy entry point still works");

    let events = gateway.profiles().events();
    assert_eq!(
        events[0].provenance, None,
        "a caller that passes no identity must not acquire one"
    );

    let json = serde_json::to_value(&events[0]).expect("serializes");
    let object = json.as_object().expect("an object");
    // The fifteen fields this event carried before provenance existed.
    assert_eq!(object.len(), 15, "an absent provenance adds no field");
    for field in ["request_id", "model_id", "recorded_at_ms"] {
        assert!(object.contains_key(field), "legacy field {field} stays");
    }
    assert!(
        !object.contains_key("provenance"),
        "an absent identity is omitted, not written as null"
    );

    // And a payload written before the field existed still parses.
    let restored: ModelAttemptEvent = serde_json::from_value(json).expect("legacy parses");
    assert_eq!(restored.provenance, None);
    assert_eq!(restored.request_id, "req_legacy");
}

/// A blank value is not an identity. Storing one would produce a record whose
/// agent version exists and is empty — exactly the kind of fabricated component
/// that splits populations for no reason.
#[test]
fn a_blank_claim_is_recorded_as_absent_rather_than_as_an_empty_string() {
    let gateway = gateway(ok_port(), 1);
    let blanks = CallerProvenance::new()
        .with_agent_version("   ")
        .with_tool_schema_version("")
        .with_task_class("\t");

    let blank = run(&gateway, "req_blank", Some(&blanks));
    assert!(blank.is_ok(), "the request still succeeds");

    let events = gateway.profiles().events();
    assert_eq!(
        events[0].provenance, None,
        "provenance that names nothing is the same as no provenance at all"
    );

    // A real claim beside a blank one: the real one survives, the blank does not
    // pollute it.
    let mixed = CallerProvenance::new()
        .with_agent_version("wind-agent/0.1.0")
        .with_task_class("  ");
    let second = run(&gateway, "req_mixed", Some(&mixed));
    assert!(second.is_ok(), "the request still succeeds");

    let stated = gateway.profiles().events()[1].provenance.clone();
    let stated = stated.expect("the real claim survives");
    assert_eq!(stated.agent_version.as_deref(), Some("wind-agent/0.1.0"));
    // A blank class is absent rather than an empty class.
    assert_eq!(stated.task_class, None);
}

/// The gate for "no routing decision reads the new value".
///
/// Two calls to the same model through two gateways sharing one instrumentation,
/// one declaring an identity and one not. Had declaring identity changed
/// behaviour, the two would diverge: a different instance, a different attempt
/// count, a split profile record, or an identity-keyed row appearing out of
/// nowhere. They must be indistinguishable except for the declared field.
#[test]
fn declaring_an_identity_changes_no_routing_decision_and_no_profile_key() {
    let shared = Arc::new(ModelProfileInstrumentation::new());
    let one = gateway(ok_port(), 1).with_profiles(Arc::clone(&shared));
    let two = gateway(ok_port(), 1).with_profiles(Arc::clone(&shared));
    let declared = declared();

    let first = run(&one, "req_a", Some(&declared));
    let second = run(&two, "req_b", None);
    assert!(first.is_ok() && second.is_ok(), "both calls succeed");

    let first = first.expect("first call reached a provider");
    let second = second.expect("second call reached a provider");
    assert_eq!(first.instance_id, second.instance_id);
    assert_eq!(first.committed, second.committed);
    assert_eq!(first.attempts.len(), second.attempts.len());

    // Same profile record: the legacy bare-model_id key is untouched.
    let snapshot = shared.snapshot(MODEL).expect("the model was observed");
    assert_eq!(
        snapshot.sample_count, 2,
        "both calls accumulate into the same profile, as they did before"
    );
    assert_eq!(snapshot.error_rate_ema, Some(0.0));
    assert_eq!(shared.snapshots().len(), 1, "one record, not two");
    assert_eq!(shared.tracker().tool_call_sample_count(MODEL), 0);

    // No identity-keyed row was invented, and the observability counters are
    // untouched by the new argument.
    assert!(
        shared.tracker().identity_snapshots(1).is_empty(),
        "declaring an identity must not switch the profile onto the identity key"
    );
    let completeness = shared.observability_snapshot();
    assert_eq!(completeness.observed_attempts, 2);
    assert_eq!(completeness.unconfigured_attempts, 2);
    assert_eq!(completeness.persisted_attempts, 0);

    // The only difference between the two raw facts is the declared identity.
    let events = shared.events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].provenance.as_ref(), Some(&declared));
    assert_eq!(events[1].provenance, None);
}

/// Identity is not a success-only decoration: a failed attempt is exactly the one
/// a reader most needs to attribute.
#[test]
fn a_failed_attempt_carries_the_same_identity() {
    let gateway = gateway(failing_port(), 1);
    let declared = declared();

    let failed = run(&gateway, "req_failed", Some(&declared));
    assert!(failed.is_err(), "the request fails");

    let events = gateway.profiles().events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].outcome, ModelOutcome::Failure);
    assert_eq!(
        events[0].error_kind.as_deref(),
        Some("SERVICE_UNAVAILABLE"),
        "the canonical kind rides along for triage"
    );
    assert_eq!(
        events[0].provenance.as_ref(),
        Some(&declared),
        "a failure is still an observation, and it belongs to the same caller"
    );

    // The failure still counts exactly as before: one verdict, no tool sample.
    let snapshot = gateway.profiles().snapshot(MODEL).unwrap();
    assert_eq!(snapshot.sample_count, 1);
    assert_eq!(snapshot.error_rate_ema, Some(1.0));
    assert_eq!(snapshot.invalid_tool_arg_rate, None);
}

/// One logical request, two physical attempts: identity is stamped per attempt,
/// so a retry group stays attributable to the caller that issued it.
#[test]
fn every_attempt_of_a_retried_request_carries_the_request_identity() {
    let gateway = gateway(failing_port(), 2);
    let declared = declared();

    let retried = run(&gateway, "req_retried", Some(&declared));
    assert!(retried.is_err(), "both attempts fail");

    let events = gateway.profiles().events();
    assert_eq!(
        events.len(),
        2,
        "the retry is a second physical attempt of the same request"
    );
    assert!(events[0].provenance.as_ref() == Some(&declared));
    assert!(
        events
            .iter()
            .all(|event| event.provenance.as_ref() == Some(&declared)),
        "no attempt of the request may lose the identity"
    );
    assert_eq!(events[0].request_attempt, 1);
    assert_eq!(events[1].request_attempt, 2);
    let snapshot = gateway.profiles().snapshot(MODEL).unwrap();
    assert_eq!(snapshot.sample_count, 2);
}
