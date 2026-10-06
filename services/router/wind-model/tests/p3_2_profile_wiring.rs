//! P3.2 — the model profile is fed by real model calls, not by tests calling
//! `record()`.
//!
//! Every test here drives [`ModelGatewayService::stream`] — the single
//! production entry point (`application/gateway.rs`) — against a real
//! [`ProviderPort`] implementation, and then reads the tracker the gateway
//! wrote. A test that called `tracker.record(...)` itself would pass even with
//! the dispatch loop entirely uninstrumented; these fail the moment the
//! `record_attempt` calls in `application/dispatch.rs` are removed, because the
//! only way the numbers appear is a request that actually reached the adapter.
//!
//! The companion runtime-level test lives in
//! `runtime/wind-runtime/tests/p3_2_profile_runtime_wiring.rs` and proves the
//! same thing one layer up, through `agent.model = "scripted/main"`.

mod support;

use std::sync::Arc;
use support::{InvariantPort, Step};
use wind_kernel::{IdKind, IdSource};
use wind_model::application::{
    ConsumeOutcome, GatewayConsumer, GatewayLimits, ModelGatewayService,
    ModelProfileInstrumentation, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, CredentialMaterial, ModelRequest, ModelStreamEvent, ProviderError,
    ProviderInstanceId, RequestTimeouts,
};
use wind_model::ports::{AdapterRequest, ProviderPort, StreamSink};
use wind_model::routing::model_profile::ModelOutcome;

const MODEL: &str = "scripted/main";

/// Collecting consumer; it accepts everything, so the request runs to a verdict.
#[derive(Default)]
struct Collect;

impl GatewayConsumer for Collect {
    fn on_event(&mut self, _event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        Ok(ConsumeOutcome::Continue)
    }
}

/// A provider whose script depends on which physical attempt it is serving, so
/// a retry can succeed after a failure without needing two instances.
///
/// The event sequence is delegated to [`InvariantPort`], the harness's own
/// canonical emitter, so this fake cannot drift from what the rest of the suite
/// treats as a well-formed provider stream.
struct PerAttempt {
    /// One script per attempt; the last entry replays for any attempt beyond it.
    by_attempt: Vec<Vec<Step>>,
}

impl ProviderPort for PerAttempt {
    fn provider_id(&self) -> &str {
        "scripted"
    }

    fn protocol(&self) -> ProviderProtocol {
        ProviderProtocol::Scripted
    }

    fn stream(
        &self,
        request: &AdapterRequest,
        credential: Option<&CredentialMaterial>,
        sink: &mut dyn StreamSink,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError> {
        let index = (request.attempt as usize).saturating_sub(1);
        let steps = self
            .by_attempt
            .get(index)
            .or_else(|| self.by_attempt.last())
            .cloned()
            .unwrap_or_default();
        InvariantPort { steps }.stream(request, credential, sink, cancel)
    }
}

struct CountingIds(std::sync::atomic::AtomicU64);

impl IdSource for CountingIds {
    fn next_id(&self, kind: IdKind) -> String {
        let next = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        format!("{}{next}", kind.prefix())
    }
}

fn gateway(port: Arc<dyn ProviderPort>, max_attempts: u32) -> ModelGatewayService {
    ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        wind_model::application::GatewayConfig {
            instances: vec![wind_model::application::ProviderInstanceConfig {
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

fn request(request_id: &str) -> ModelRequest {
    let mut request = support::request(RequestTimeouts::default());
    request.request_id = request_id.to_string();
    request
}

fn stream(
    gateway: &ModelGatewayService,
    request_id: &str,
) -> Result<wind_model::application::GatewayOutcome, Box<wind_model::application::GatewayError>> {
    gateway
        .stream(&request(request_id), &mut Collect, &CancelToken::new())
        .map_err(Box::new)
}

fn ok_port() -> Arc<dyn ProviderPort> {
    Arc::new(InvariantPort {
        steps: vec![
            Step::Text("hello".to_string()),
            Step::CompleteWithUsage(wind_model::domain::Usage {
                input_tokens: Some(11),
                output_tokens: Some(7),
                ..Default::default()
            }),
        ],
    })
}

/// A successful model call is measured: sample count, latency and usage all
/// come from the request that really went out.
#[test]
fn a_real_success_is_recorded() {
    let gateway = gateway(ok_port(), 1);
    let mut consumer = Collect;
    let outcome = gateway
        .stream(&request("req_success"), &mut consumer, &CancelToken::new())
        .expect("stream succeeds");

    let profiles = gateway.profiles();
    let snapshot = profiles.snapshot(MODEL).expect("the model was observed");

    assert_eq!(snapshot.sample_count, 1, "one physical attempt, one sample");
    assert_eq!(
        snapshot.error_rate_ema,
        Some(0.0),
        "a delivered response is a success, not an absent measurement"
    );
    assert!(
        snapshot.latency_ema.expect("latency was measured") >= 0.0,
        "latency is a measured number"
    );
    assert_eq!(profiles.tracker().latency_sample_count(MODEL), 1);

    // The raw event carries the same facts, so a reader can audit the EMA
    // instead of trusting a smoothed number.
    let events = profiles.events();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.request_id, "req_success");
    assert_eq!(event.model_id, MODEL);
    assert_eq!(event.provider_id, "scripted");
    assert_eq!(event.instance_id, "scripted-main");
    assert_eq!(event.request_attempt, 1);
    assert!(!event.is_retry());
    assert_eq!(
        event.outcome,
        ModelOutcome::Success {
            tool_args_invalid: false
        }
    );
    assert_eq!(
        event.usage.as_ref().and_then(|u| u.input_tokens),
        Some(11),
        "usage comes from the delivered response, not from a guess"
    );
    assert_eq!(outcome.instance_id, "scripted-main");
}

/// A failed model call is recorded as a failure and contributes NO tool-argument
/// sample — the fail-closed rule. A provider outage must never make a model
/// look like one that writes bad tool arguments.
#[test]
fn a_real_failure_is_recorded_without_a_tool_sample() {
    let port: Arc<dyn ProviderPort> = Arc::new(InvariantPort {
        steps: vec![Step::Fail(ProviderError::new(
            wind_model::domain::ProviderErrorKind::ServiceUnavailable,
            "provider is down",
        ))],
    });
    let gateway = gateway(port, 1);

    let error = stream(&gateway, "req_failure").expect_err("the request fails");
    assert!(error.error.message_safe.contains("provider is down"));

    let profiles = gateway.profiles();
    let snapshot = profiles.snapshot(MODEL).expect("the model was observed");
    assert_eq!(snapshot.sample_count, 1);
    assert_eq!(
        snapshot.error_rate_ema,
        Some(1.0),
        "a failed call is a measured 100% error rate, not a missing one"
    );
    assert_eq!(
        snapshot.invalid_tool_arg_rate, None,
        "a failure emitted no tool arguments, so there is no denominator"
    );
    assert_eq!(profiles.tracker().sample_count(MODEL), 1);

    let events = profiles.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].outcome, ModelOutcome::Failure);
    assert_eq!(
        events[0].error_kind.as_deref(),
        Some("SERVICE_UNAVAILABLE"),
        "the canonical error kind rides along for triage"
    );
}

/// A retry is two real calls, so it is two samples — and the raw events say so.
/// Collapsing them into one success would erase the flakiness the profile
/// exists to measure.
#[test]
fn a_retry_records_both_attempts() {
    let port = Arc::new(PerAttempt {
        by_attempt: vec![
            // Attempt 1 fails before any token, so the retry stays legal.
            vec![Step::Fail(ProviderError::new(
                wind_model::domain::ProviderErrorKind::ServiceUnavailable,
                "transient",
            ))],
            vec![Step::Text("recovered".to_string()), Step::Complete],
        ],
    });
    let gateway = gateway(port, 2);

    stream(&gateway, "req_retry").expect("the retry succeeds");

    let profiles = gateway.profiles();
    let snapshot = profiles.snapshot(MODEL).expect("the model was observed");
    assert_eq!(
        snapshot.sample_count, 2,
        "two physical attempts, two observations"
    );
    // alpha 0.2 seeded by the failure, then 0.2*0 + 0.8*1.0.
    let error_rate = snapshot.error_rate_ema.expect("a verdict exists");
    assert!(
        (error_rate - 0.8).abs() < 1e-9,
        "expected the EMA to retain the first failure, got {error_rate}"
    );

    let events = profiles.events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].outcome, ModelOutcome::Failure);
    assert_eq!(
        events[1].outcome,
        ModelOutcome::Success {
            tool_args_invalid: false
        }
    );
    assert_eq!(events[0].request_id, "req_retry");
    assert_eq!(events[1].request_id, "req_retry");
    assert_eq!(events[0].request_attempt, 1);
    assert_eq!(
        events[1].request_attempt, 2,
        "the second attempt is flagged as a retry of the same request"
    );
    assert!(!events[0].is_retry());
    assert!(events[1].is_retry());
    assert_eq!(
        events[1].route_attempt, 2,
        "the gateway's own counter agrees"
    );
}

/// Tool-argument rejections are read off the delivered response, so a model
/// that emits a well-formed call is not counted as a rejection, and one that
/// emits a malformed call is counted exactly once per response.
#[test]
fn malformed_tool_arguments_are_counted_from_the_real_response() {
    let port: Arc<dyn ProviderPort> = Arc::new(InvariantPort {
        steps: vec![
            Step::ToolStart {
                index: 0,
                provider_call_id: Some("call_1".to_string()),
                name: "edit_file".to_string(),
            },
            // Truncated JSON: the assembler marks this call `Invalid`.
            Step::ToolDelta {
                index: 0,
                delta: r#"{"path":"bug.txt","#.to_string(),
            },
            Step::Complete,
        ],
    });
    let gateway = gateway(port, 1);

    stream(&gateway, "req_bad_args").expect("the response is delivered");

    let profiles = gateway.profiles();
    let snapshot = profiles.snapshot(MODEL).expect("the model was observed");
    assert_eq!(
        snapshot.invalid_tool_arg_rate,
        Some(1.0),
        "the delivered tool call had unparseable arguments"
    );
    let events = profiles.events();
    assert_eq!(
        events[0].outcome,
        ModelOutcome::Success {
            tool_args_invalid: true
        },
        "a delivered response with a rejected argument is still a success; \
         folding it into Failure would double-count it in the error rate"
    );
    assert_eq!(
        snapshot.error_rate_ema,
        Some(0.0),
        "an argument-shape fault is not a provider failure"
    );
}

/// A model that was never called is absent, not present with zeros. This is
/// the "no request is not zero" gate, and it holds because the snapshot only
/// exists once an attempt created the record.
#[test]
fn an_uncalled_model_has_no_profile() {
    let gateway = gateway(ok_port(), 1);

    assert_eq!(gateway.profiles().snapshot("scripted/text-only"), None);
    assert!(
        gateway.profiles().snapshots().is_empty(),
        "constructing a gateway must not invent profiles"
    );

    stream(&gateway, "req_only_main").expect("stream succeeds");

    assert_eq!(
        gateway.profiles().snapshot("scripted/text-only"),
        None,
        "another model stays unmeasured after one model was called"
    );
    assert_eq!(gateway.profiles().snapshots().len(), 1);
}

/// Two successful calls: the second is a distinct request, so the counts must
/// add up. Guards the wiring against double-recording one request.
#[test]
fn each_request_is_recorded_once() {
    let gateway = gateway(ok_port(), 1);

    stream(&gateway, "req_a").expect("stream succeeds");
    stream(&gateway, "req_b").expect("stream succeeds");

    let profiles = gateway.profiles();
    assert_eq!(profiles.tracker().sample_count(MODEL), 2);
    assert_eq!(profiles.events().len(), 2);
    assert_eq!(profiles.events_for_request("req_a").len(), 1);
    assert_eq!(profiles.events_for_request("req_b").len(), 1);
    assert!(
        profiles
            .events()
            .iter()
            .all(|event| event.usage.as_ref().and_then(|u| u.input_tokens) == Some(11)),
        "each event carries the usage its own response reported"
    );
}

/// A provider that reported no usage is recorded as UNKNOWN, not as zero
/// tokens. `scripted/main` has no catalog pricing, so the assembler has nothing
/// to estimate from and the null block is dropped rather than zero-filled.
#[test]
fn unreported_usage_is_recorded_as_unknown_not_zero() {
    let port: Arc<dyn ProviderPort> = Arc::new(InvariantPort {
        steps: vec![Step::Text("hi".to_string()), Step::Complete],
    });
    let gateway = gateway(port, 1);

    stream(&gateway, "req_no_usage").expect("stream succeeds");

    let events = gateway.profiles().events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].usage, None,
        "no measurement must not become a zero-token row"
    );
}

/// A text-only response must not enter the tool-argument denominator.
///
/// This is the assertion that separates an honest emission fact from the
/// inference the tracker would otherwise apply ("every success is a tool
/// call"). Under the inference, three text-only calls leave the rate at `None`
/// — indistinguishable from "never measured" — and a single malformed call
/// among them reports a rate of 1/4, understating a real defect. Stating the
/// emission keeps the denominator at the number of calls that actually emitted.
#[test]
fn text_only_responses_stay_out_of_the_tool_argument_denominator() {
    let port: Arc<dyn ProviderPort> = Arc::new(InvariantPort {
        steps: vec![Step::Text("just prose".to_string()), Step::Complete],
    });
    let gateway = gateway(port, 1);

    for index in 0..3 {
        stream(&gateway, &format!("req_text_{index}")).expect("stream succeeds");
    }

    let snapshot = gateway
        .profiles()
        .snapshot(MODEL)
        .expect("the model was observed");
    assert_eq!(
        snapshot.sample_count, 3,
        "three calls were made and each is a verdict sample"
    );
    assert_eq!(
        snapshot.invalid_tool_arg_rate, None,
        "no call emitted a tool call, so there is no denominator — and `None` \
         is the honest reading, where the inference would have reported 0.0"
    );
    assert_eq!(
        snapshot.error_rate_ema,
        Some(0.0),
        "the calls were delivered; they simply carried no tool call"
    );
}

/// One malformed call among several, with text-only calls interleaved: the
/// rate must be the malformed share of *emitting* calls, not of all calls.
///
/// Under the inference the answer would be 1/3 instead of 1/2 — the exact
/// dilution that would let a flaky model's argument defects hide behind its
/// prose. The three calls run through three gateways sharing one
/// instrumentation, which is how a multi-worker process sees one profile.
#[test]
fn the_denominator_counts_only_calls_that_emitted_a_tool_call() {
    let shared = Arc::new(ModelProfileInstrumentation::new());

    let text_port = || -> Arc<dyn ProviderPort> {
        Arc::new(InvariantPort {
            steps: vec![Step::Text("just prose".to_string()), Step::Complete],
        })
    };
    let malformed_port = || -> Arc<dyn ProviderPort> {
        Arc::new(InvariantPort {
            steps: vec![
                Step::ToolStart {
                    index: 0,
                    provider_call_id: Some("call_1".to_string()),
                    name: "edit_file".to_string(),
                },
                Step::ToolDelta {
                    index: 0,
                    delta: r#"{"path":"bug.txt","#.to_string(),
                },
                Step::Complete,
            ],
        })
    };

    stream(
        &gateway(text_port(), 1).with_profiles(Arc::clone(&shared)),
        "req_text_a",
    )
    .expect("stream succeeds");
    stream(
        &gateway(malformed_port(), 1).with_profiles(Arc::clone(&shared)),
        "req_bad",
    )
    .expect("stream succeeds");
    stream(
        &gateway(text_port(), 1).with_profiles(Arc::clone(&shared)),
        "req_text_b",
    )
    .expect("stream succeeds");

    let snapshot = shared.snapshot(MODEL).expect("the model was observed");
    assert_eq!(snapshot.sample_count, 3);
    assert_eq!(
        snapshot.invalid_tool_arg_rate,
        Some(1.0),
        "one of the two calls that emitted a tool call was malformed; the two \
         text-only calls are outside the denominator"
    );
    assert_eq!(
        shared.tracker().sample_count(MODEL),
        3,
        "all three calls were observed, so all three remain error-rate samples"
    );

    let verdicts = shared
        .events()
        .iter()
        .map(|event| event.outcome)
        .collect::<Vec<_>>();
    assert_eq!(
        verdicts,
        vec![
            ModelOutcome::Success {
                tool_args_invalid: false
            },
            ModelOutcome::Success {
                tool_args_invalid: true
            },
            ModelOutcome::Success {
                tool_args_invalid: false
            },
        ],
        "the malformed call is the one the response marked Invalid; the text \
         responses rejected nothing because they never emitted anything"
    );
}
