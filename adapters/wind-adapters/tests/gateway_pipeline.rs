//! G03-05/G03-08/G03-09/G03-10 gateway pipeline tests.
//!
//! These tests prove the critical invariants without any network:
//! capability/budget/option rejection before dispatch, bounded retry, fallback
//! only before commitment, no stitching after commitment, cancellation,
//! timeout, bounded buffers and usage reconciliation.

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use wind_adapters::providers::{
    AdapterRequest, ProviderAdapter, ScriptedAdapter, ScriptedScenario, ScriptedStep, StreamSink,
};
use wind_fixtures::DeterministicIds;
use wind_kernel::IdSource;
use wind_model::application::{
    ConsumeOutcome, GatewayConfig, GatewayConsumer, GatewayError, GatewayLimits,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CommitmentReason, ContentBlock, CredentialError,
    CredentialMaterial, CredentialReference, FinishReason, ModelCapability, ModelRequest,
    ModelStreamEvent, ProviderError, ProviderErrorKind, ProviderInstanceId, ProviderOptions,
    RequestTimeouts, TokenBudget, Usage,
};
use wind_model::ports::CredentialResolver;

/// No configured instance in this suite declares a credential reference; any
/// resolution attempt is an explicit failure.
struct NoCredentialResolver;

impl CredentialResolver for NoCredentialResolver {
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
    fail_on_stop: bool,
}

impl GatewayConsumer for Collector {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        self.events.push(event.clone());
        if self.fail_on_stop && matches!(event, ModelStreamEvent::Committed { .. }) {
            return Ok(ConsumeOutcome::Stop);
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn instance(id: &str, model: &str, fallbacks: Vec<&str>) -> ProviderInstanceConfig {
    ProviderInstanceConfig {
        instance_id: ProviderInstanceId::new(id),
        provider_id: "scripted".to_string(),
        protocol: ProviderProtocol::Scripted,
        endpoint: None,
        credential_ref: None,
        model_id: model.to_string(),
        fallback_model_ids: fallbacks.into_iter().map(str::to_string).collect(),
        timeouts: RequestTimeouts::default(),
        max_output_tokens: None,
    }
}

fn request(model: &str) -> ModelRequest {
    ModelRequest {
        request_id: "mreq_gateway_test".to_string(),
        session_id: wind_kernel::SessionId::new("ses_gateway").unwrap(),
        turn_id: wind_kernel::TurnId::new("trn_gateway").unwrap(),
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
        token_budget: TokenBudget::default(),
        correlation_id: "corr_gateway".to_string(),
    }
}

fn gateway(
    instances: Vec<ProviderInstanceConfig>,
    adapters: Vec<Arc<dyn wind_adapters::providers::ProviderAdapter>>,
    limits: GatewayLimits,
    retry: RetryPolicy,
    fallback_enabled: bool,
    buffer_events: usize,
) -> ModelGatewayService {
    ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances,
            default_instance_id: None,
            limits,
            retry,
            fallback_enabled,
            buffer_events,
            reliability: wind_model::routing::ReliabilityPolicy::default(),
            access: wind_model::routing::ModelAccessPolicy::default(),
        },
        adapters,
        Arc::new(NoCredentialResolver),
        Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>,
    )
}

fn limits() -> GatewayLimits {
    GatewayLimits {
        max_input_tokens: Some(100_000),
        max_output_tokens: Some(4_096),
        max_request_duration_ms: 5_000,
        max_concurrent_requests: 2,
        acquire_timeout_ms: 500,
        max_estimated_cost_usd: None,
    }
}

fn no_retry() -> RetryPolicy {
    RetryPolicy {
        max_attempts: 1,
        base_backoff_ms: 1,
        max_backoff_ms: 2,
    }
}

#[test]
fn capability_rejection_happens_before_any_provider_call() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/text-only", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        64,
    );
    let mut request = request("scripted/text-only");
    request.required_capabilities.push(ModelCapability::Vision);
    let mut collector = Collector::default();
    let error = service
        .stream(&request, &mut collector, &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::CapabilityUnsupported);
    assert_eq!(adapter.call_count(), 0, "provider must not be called");
    assert!(error.attempts.is_empty());
}

#[test]
fn unknown_provider_option_is_rejected_before_dispatch() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        64,
    );
    let mut request = request("scripted/main");
    let mut options = ProviderOptions::new("openrouter");
    options.values.insert(
        "magic_undocumented_flag".to_string(),
        serde_json::json!(true),
    );
    request.provider_options = Some(options);
    let mut collector = Collector::default();
    let error = service
        .stream(&request, &mut collector, &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::InvalidRequest);
    assert_eq!(adapter.call_count(), 0);
}

#[test]
fn output_budget_is_rejected_before_dispatch() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        64,
    );
    let mut request = request("scripted/main");
    request.generation.max_output_tokens = Some(100_000);
    let mut collector = Collector::default();
    let error = service
        .stream(&request, &mut collector, &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::InvalidRequest);
    assert_eq!(adapter.call_count(), 0);
}

#[test]
fn success_path_commits_once_and_reconciles_usage() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        64,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request("scripted/main"),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome.response.text, "Hello from WindAgent");
    assert!(outcome.committed);
    assert!(matches!(
        outcome.response.commitment,
        wind_model::domain::CommitmentState::Committed {
            reason: CommitmentReason::UserVisibleContent,
            ..
        }
    ));
    let committed_count = collector
        .events
        .iter()
        .filter(|event| matches!(event, ModelStreamEvent::Committed { .. }))
        .count();
    assert_eq!(committed_count, 1);
    assert_eq!(adapter.call_count(), 1);
}

#[test]
fn retry_before_commitment_is_bounded_and_can_succeed() {
    let adapter = Arc::new(ScriptedAdapter::with_sequence(
        "scripted",
        vec![
            ScriptedScenario::new("fail", vec![ScriptedStep::ConnectionReset]),
            ScriptedScenario::builtin("text-basic").unwrap(),
        ],
    ));
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        RetryPolicy {
            max_attempts: 2,
            base_backoff_ms: 1,
            max_backoff_ms: 2,
        },
        false,
        64,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request("scripted/main"),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome.response.text, "Hello from WindAgent");
    assert_eq!(adapter.call_count(), 2);
    assert_eq!(outcome.attempts.len(), 1);
}

#[test]
fn fallback_before_commitment_uses_candidate_once() {
    let adapter = Arc::new(ScriptedAdapter::with_sequence(
        "scripted",
        vec![
            ScriptedScenario::new("fail", vec![ScriptedStep::ConnectionReset]),
            ScriptedScenario::builtin("text-basic").unwrap(),
        ],
    ));
    let service = gateway(
        vec![
            instance("scripted-main", "scripted/main", vec!["scripted/fallback"]),
            instance("scripted-fallback", "scripted/fallback", vec![]),
        ],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        true,
        64,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request("scripted/main"),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome.response.text, "Hello from WindAgent");
    assert_eq!(adapter.call_count(), 2);
    // Exactly one logical stream is committed to the consumer.
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Committed { .. }))
            .count(),
        1
    );
}

#[test]
fn failure_after_commitment_is_not_stitched_with_a_fallback() {
    let adapter = Arc::new(ScriptedAdapter::with_sequence(
        "scripted",
        vec![
            ScriptedScenario::builtin("interrupt-after-text").unwrap(),
            ScriptedScenario::builtin("text-basic").unwrap(),
        ],
    ));
    let service = gateway(
        vec![
            instance("scripted-main", "scripted/main", vec!["scripted/fallback"]),
            instance("scripted-fallback", "scripted/fallback", vec![]),
        ],
        vec![adapter.clone()],
        limits(),
        RetryPolicy {
            max_attempts: 3,
            base_backoff_ms: 1,
            max_backoff_ms: 2,
        },
        true,
        64,
    );
    let mut collector = Collector::default();
    let error = service
        .stream(
            &request("scripted/main"),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.committed);
    assert_eq!(error.error.kind, ProviderErrorKind::StreamInterrupted);
    assert_eq!(
        adapter.call_count(),
        1,
        "after commitment there must be no retry or fallback"
    );
    let text: String = collector
        .events
        .iter()
        .filter_map(|event| match event {
            ModelStreamEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Partial");
    let error_events = collector
        .events
        .iter()
        .filter(|event| matches!(event, ModelStreamEvent::Error { .. }))
        .count();
    assert_eq!(
        error_events, 1,
        "a post-commitment failure must surface exactly one terminal Error event"
    );
}

#[test]
fn timeout_terminates_and_releases_the_worker() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("timeout-before-token").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        8,
    );
    let mut request = request("scripted/main");
    request.timeouts.overall_timeout_ms = Some(300);
    let mut collector = Collector::default();
    let started = std::time::Instant::now();
    let error = service
        .stream(&request, &mut collector, &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::Timeout);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(adapter.call_count(), 1);
}

#[test]
fn cancellation_aborts_the_provider_stream() {
    let adapter = Arc::new(ScriptedAdapter::new(
        "scripted",
        ScriptedScenario::slow("slow"),
    ));
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        8,
    );
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let timer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        token.cancel();
    });
    let mut collector = Collector::default();
    let started = std::time::Instant::now();
    let error = service
        .stream(&request("scripted/main"), &mut collector, &cancel)
        .unwrap_err();
    timer.join().unwrap();
    assert_eq!(error.error.kind, ProviderErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(adapter.call_count(), 1);
}

#[test]
fn bounded_buffers_do_not_lose_events_with_a_slow_consumer() {
    struct SlowConsumer {
        inner: Collector,
    }
    impl GatewayConsumer for SlowConsumer {
        fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
            std::thread::sleep(Duration::from_millis(1));
            self.inner.on_event(event)
        }
    }
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        1,
    );
    let mut consumer = SlowConsumer {
        inner: Collector::default(),
    };
    let outcome = service
        .stream(
            &request("scripted/main"),
            &mut consumer,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome.response.text, "Hello from WindAgent");
}

#[test]
fn tool_calls_are_normalized_and_not_dispatched() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("tool-call-fragmented").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        64,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request("scripted/main"),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome.response.tool_calls.len(), 1);
    let call = &outcome.response.tool_calls[0];
    assert_eq!(call.tool_name, "read_file");
    assert_eq!(call.status, wind_model::domain::ToolCallStatus::Validated);
    assert_eq!(call.arguments["path"], "README.md");
    // No executor exists at G03: the response only carries normalized calls.
    assert!(collector
        .events
        .iter()
        .any(|event| matches!(event, ModelStreamEvent::ToolCallCompleted { .. })));
}

#[test]
fn partial_usage_is_never_zero_filled() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("usage-partial").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        64,
    );
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request("scripted/main"),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome.response.usage.input_tokens, Some(9));
    assert_eq!(outcome.response.usage.output_tokens, None);
    assert_eq!(outcome.response.usage.total_tokens, None);
}

#[test]
fn unknown_model_is_rejected_before_dispatch() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        64,
    );
    let error = service
        .stream(
            &request("does/not-exist"),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::InvalidRequest);
    assert_eq!(adapter.call_count(), 0);
}

/// Adapter that deliberately ignores the cancellation token and stays alive
/// past the gateway join grace window. Used to prove that the concurrency slot
/// is retained until the provider worker actually terminates.
struct StubbornAdapter {
    stubborn_calls: AtomicU64,
    stubborn_ms: u64,
    calls: AtomicU64,
    completed: AtomicU64,
    live: AtomicU64,
    peak_live: AtomicU64,
}

impl StubbornAdapter {
    fn new(stubborn_calls: u64, stubborn_ms: u64) -> Self {
        Self {
            stubborn_calls: AtomicU64::new(stubborn_calls),
            stubborn_ms,
            calls: AtomicU64::new(0),
            completed: AtomicU64::new(0),
            live: AtomicU64::new(0),
            peak_live: AtomicU64::new(0),
        }
    }

    fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    fn completed(&self) -> u64 {
        self.completed.load(Ordering::SeqCst)
    }

    fn peak_live(&self) -> u64 {
        self.peak_live.load(Ordering::SeqCst)
    }
}

impl ProviderAdapter for StubbornAdapter {
    fn provider_id(&self) -> &str {
        "stubborn"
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
        self.calls.fetch_add(1, Ordering::SeqCst);
        let live = self.live.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_live.fetch_max(live, Ordering::SeqCst);
        sink.emit(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: "stubborn".to_string(),
            model_id: request.model_id.clone(),
            attempt: request.attempt,
            at: wind_kernel::Timestamp::now_utc(),
        })?;
        let is_stubborn = self
            .stubborn_calls
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                remaining.checked_sub(1)
            })
            .is_ok();
        if is_stubborn {
            // Intentionally ignores `_cancel`: simulates a transport whose
            // in-flight work cannot be aborted promptly.
            let mut remaining = self.stubborn_ms;
            while remaining > 0 {
                std::thread::sleep(Duration::from_millis(10));
                remaining -= 10;
            }
        }
        let _ = sink.emit(ModelStreamEvent::Completed {
            finish_reason: FinishReason::Stop,
            usage: Usage::default(),
            provider_request_id: Some("stubborn".to_string()),
        });
        self.live.fetch_sub(1, Ordering::SeqCst);
        self.completed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn concurrency_limit_does_not_spawn_unbounded_requests() {
    let adapter = Arc::new(ScriptedAdapter::new(
        "scripted",
        ScriptedScenario::slow("slow"),
    ));
    let mut gateway_limits = limits();
    gateway_limits.max_concurrent_requests = 1;
    gateway_limits.acquire_timeout_ms = 50;
    let service = Arc::new(gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        gateway_limits,
        no_retry(),
        false,
        8,
    ));
    let cancel_first = CancelToken::new();
    let first = {
        let service = Arc::clone(&service);
        let cancel = cancel_first.clone();
        std::thread::spawn(move || {
            let mut collector = Collector::default();
            service
                .stream(&request("scripted/main"), &mut collector, &cancel)
                .map(|_| ())
        })
    };
    std::thread::sleep(Duration::from_millis(100));
    let second = service
        .stream(
            &request("scripted/main"),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(second.error.retryable);
    assert!(second.error.message_safe.contains("concurrency"));
    cancel_first.cancel();
    let _ = first.join().unwrap();
}

#[test]
fn non_cooperative_adapter_cannot_exceed_bounded_concurrency() {
    let adapter = Arc::new(StubbornAdapter::new(1, 1_800));
    let mut gateway_limits = limits();
    gateway_limits.max_concurrent_requests = 1;
    gateway_limits.acquire_timeout_ms = 50;
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        gateway_limits,
        no_retry(),
        false,
        8,
    );
    let mut request = request("scripted/main");
    request.timeouts.overall_timeout_ms = Some(100);

    let started = std::time::Instant::now();
    let first = service
        .stream(&request, &mut Collector::default(), &CancelToken::new())
        .unwrap_err();
    assert_eq!(first.error.kind, ProviderErrorKind::Timeout);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the gateway must return instead of hanging on the stuck worker"
    );
    assert_eq!(
        adapter.completed(),
        0,
        "the non-cooperative worker is still running after the grace window"
    );

    // While the detached worker is alive the concurrency slot is retained, so
    // the second request is rejected before any new provider call happens.
    let second = service
        .stream(&request, &mut Collector::default(), &CancelToken::new())
        .unwrap_err();
    assert!(second.error.retryable);
    assert!(second.error.message_safe.contains("concurrency"));
    assert_eq!(
        adapter.calls(),
        1,
        "no new provider call while the slot is held"
    );
    assert_eq!(
        adapter.peak_live(),
        1,
        "live provider workers must never exceed the bound"
    );

    // The slot is returned only after the non-cooperative worker terminates.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut outcome = None;
    while std::time::Instant::now() < deadline {
        match service.stream(&request, &mut Collector::default(), &CancelToken::new()) {
            Ok(value) => {
                outcome = Some(value);
                break;
            }
            Err(error) => {
                assert!(error.error.message_safe.contains("concurrency"));
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
    let outcome = outcome.expect("slot must be released after the worker terminates");
    assert_eq!(outcome.response.finish_reason, FinishReason::Stop);
    assert_eq!(adapter.calls(), 2);
    assert_eq!(adapter.completed(), 2);
    assert_eq!(adapter.peak_live(), 1);
}

#[test]
fn fallback_with_mismatched_provider_options_is_rejected() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("fail-before-token").unwrap());
    let mut fallback = instance(
        "openrouter-fallback",
        "openrouter/openai/gpt-4o-mini",
        vec![],
    );
    fallback.protocol = ProviderProtocol::OpenRouter;
    fallback.provider_id = "openrouter".to_string();
    let service = gateway(
        vec![
            instance(
                "scripted-main",
                "scripted/main",
                vec!["openrouter/openai/gpt-4o-mini"],
            ),
            fallback,
        ],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        true,
        64,
    );
    let mut request = request("scripted/main");
    request.provider_options = Some(ProviderOptions::new("scripted"));
    let error = service
        .stream(&request, &mut Collector::default(), &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.error.kind, ProviderErrorKind::InvalidRequest);
    assert!(error.error.message_safe.contains("does not match"));
    assert_eq!(
        adapter.call_count(),
        1,
        "the fallback candidate must not receive another protocol's options"
    );
    assert_eq!(error.attempts.len(), 2);
    assert!(error.attempts[1].fallback);
    assert_eq!(
        error.attempts[1].error.as_ref().unwrap().kind,
        ProviderErrorKind::InvalidRequest
    );
}

#[test]
fn finish_reason_unknown_is_preserved_end_to_end() {
    let adapter = Arc::new(ScriptedAdapter::new(
        "scripted",
        ScriptedScenario::new(
            "unknown-finish",
            vec![
                ScriptedStep::text("done"),
                ScriptedStep::Finish {
                    reason: "brand_new_reason".to_string(),
                },
            ],
        ),
    ));
    let service = gateway(
        vec![instance("scripted-main", "scripted/main", vec![])],
        vec![adapter.clone()],
        limits(),
        no_retry(),
        false,
        64,
    );
    let outcome = service
        .stream(
            &request("scripted/main"),
            &mut Collector::default(),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(
        outcome.response.finish_reason,
        FinishReason::Unknown("brand_new_reason".to_string())
    );
}

#[test]
fn gateway_error_details_do_not_contain_credentials() {
    let error = GatewayError::new(ProviderError::new(
        ProviderErrorKind::Authentication,
        "credential reference could not be resolved",
    ));
    let runtime = error.to_runtime_error("corr_test");
    let serialized = serde_json::to_string(&runtime).unwrap();
    assert!(!serialized.to_lowercase().contains("bearer"));
    assert_eq!(runtime.code, wind_kernel::ErrorCode::ProviderAuthentication);
}
