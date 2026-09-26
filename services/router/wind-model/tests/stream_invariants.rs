//! P05 stream invariants (G04 #2 and #5).
//!
//! * Reasoning deltas count as stream activity: a reasoning-only stream must
//!   not trip the first-token timeout while hidden reasoning is flowing.
//! * Exactly one terminal stream outcome is surfaced per logical request,
//!   including a post-commitment failure.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use wind_kernel::{IdKind, IdSource};
use wind_model::application::{
    ConsumeOutcome, GatewayConfig, GatewayConsumer, GatewayLimits, ModelGatewayService,
    ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, CredentialError, CredentialMaterial, CredentialReference,
    FinishReason, ModelRequest, ModelStreamEvent, ProviderError, ProviderErrorKind,
    ProviderInstanceId, RequestTimeouts, ToolCallStatus, Usage,
};
use wind_model::ports::{AdapterRequest, CredentialResolver, ProviderPort, StreamSink};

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
enum Step {
    Reasoning(String),
    Text(String),
    ToolStart {
        index: u32,
        provider_call_id: Option<String>,
        name: String,
    },
    ToolDelta {
        index: u32,
        delta: String,
    },
    Fail(ProviderError),
    Complete,
    CompleteWithUsage(Usage),
}

struct InvariantPort {
    steps: Vec<Step>,
}

impl ProviderPort for InvariantPort {
    fn provider_id(&self) -> &str {
        "scripted"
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
        sink.emit(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: "scripted".to_string(),
            model_id: request.model_id.clone(),
            attempt: request.attempt,
            at: wind_model::domain::Timestamp::now_utc(),
        })?;
        for step in &self.steps {
            if cancel.is_cancelled() {
                return Err(ProviderError::cancelled());
            }
            match step {
                Step::Reasoning(text) => {
                    std::thread::sleep(Duration::from_millis(25));
                    sink.emit(ModelStreamEvent::ReasoningDelta { text: text.clone() })?;
                }
                Step::Text(text) => {
                    sink.emit(ModelStreamEvent::TextDelta { text: text.clone() })?;
                }
                Step::ToolStart {
                    index,
                    provider_call_id,
                    name,
                } => {
                    sink.emit(ModelStreamEvent::ToolCallStarted {
                        index: *index,
                        provider_call_id: provider_call_id.clone(),
                        tool_name: Some(name.clone()),
                    })?;
                }
                Step::ToolDelta { index, delta } => {
                    sink.emit(ModelStreamEvent::ToolCallArgumentsDelta {
                        index: *index,
                        arguments_delta: delta.clone(),
                    })?;
                }
                Step::Fail(error) => return Err(error.clone()),
                Step::Complete => {
                    sink.emit(ModelStreamEvent::Completed {
                        finish_reason: FinishReason::Stop,
                        usage: Usage::default(),
                        provider_request_id: Some("invariant".to_string()),
                    })?;
                }
                Step::CompleteWithUsage(usage) => {
                    sink.emit(ModelStreamEvent::Completed {
                        finish_reason: FinishReason::Stop,
                        usage: usage.clone(),
                        provider_request_id: Some("invariant".to_string()),
                    })?;
                }
            }
        }
        Ok(())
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

fn request(timeouts: RequestTimeouts) -> ModelRequest {
    ModelRequest {
        request_id: "mreq_invariant".to_string(),
        session_id: wind_kernel::SessionId::new("ses_invariant").unwrap(),
        turn_id: wind_kernel::TurnId::new("trn_invariant").unwrap(),
        model: "scripted/main".to_string(),
        required_capabilities: vec![],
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
        timeouts,
        token_budget: Default::default(),
        correlation_id: "corr_invariant".to_string(),
    }
}

fn gateway(port: Arc<InvariantPort>) -> ModelGatewayService {
    gateway_with_cap(port, 5_000)
}

fn gateway_with_cap(port: Arc<InvariantPort>, cap_ms: u64) -> ModelGatewayService {
    ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances: vec![ProviderInstanceConfig {
                instance_id: ProviderInstanceId::new("scripted-main"),
                provider_id: "scripted".to_string(),
                protocol: ProviderProtocol::Scripted,
                endpoint: None,
                credential_ref: None,
                model_id: "scripted/main".to_string(),
                fallback_model_ids: Vec::new(),
                timeouts: RequestTimeouts::default(),
                max_output_tokens: None,
            }],
            default_instance_id: None,
            limits: GatewayLimits {
                max_input_tokens: Some(100_000),
                max_output_tokens: Some(4_096),
                max_request_duration_ms: cap_ms,
                max_concurrent_requests: 2,
                acquire_timeout_ms: 500,
                max_estimated_cost_usd: None,
            },
            retry: RetryPolicy {
                max_attempts: 1,
                base_backoff_ms: 1,
                max_backoff_ms: 2,
            },
            fallback_enabled: false,
            buffer_events: 64,
            reliability: wind_model::routing::ReliabilityPolicy::default(),
            // Data age is out of scope here — see provider_reliability.rs.
            access: wind_model::routing::ModelAccessPolicy::default().with_pricing_ttl_ms(None),
        },
        vec![port],
        Arc::new(NoCredentials),
        Arc::new(FixedIds(AtomicU64::new(0))),
    )
}

/// Invariant #2: reasoning proves the stream is alive even before any
/// user-visible token arrives.
#[test]
fn reasoning_deltas_count_as_stream_activity() {
    let port = Arc::new(InvariantPort {
        steps: vec![
            Step::Reasoning("thinking 1".to_string()),
            Step::Reasoning("thinking 2".to_string()),
            Step::Reasoning("thinking 3".to_string()),
            Step::Text("done".to_string()),
            Step::Complete,
        ],
    });
    let service = gateway(port);
    // First-token timeout is far shorter than the reasoning phase; if
    // reasoning did not refresh activity the gateway would time out.
    let timeouts = RequestTimeouts {
        first_token_timeout_ms: Some(40),
        idle_timeout_ms: Some(500),
        overall_timeout_ms: Some(2_000),
        ..RequestTimeouts::default()
    };
    let mut collector = Collector::default();
    let outcome = service
        .stream(&request(timeouts), &mut collector, &CancelToken::new())
        .expect("reasoning keeps the stream alive");
    assert_eq!(outcome.response.text, "done");
    assert_eq!(outcome.response.reasoning, "thinking 1thinking 2thinking 3");
    assert_eq!(collector.terminal_count(), 1);
}

/// Invariant #6 (P40): `gateway.max_request_duration_ms` CLAMPS the requested
/// overall deadline. The qwen3.8-flash campaign configured a 600s per-instance
/// deadline under a 120s gateway cap, so every request was cut at 120s
/// (`elapsed_ms=120005`) and 28 of 49 tasks failed as `FAIL_MODEL_LATENCY` on a
/// healthy stream. The cap is a correct safety limit; what must never happen
/// again is it silently deciding the deadline, so the precedence is pinned here
/// and the gateway logs `gateway.overall_timeout_capped` when it bites.
#[test]
fn gateway_cap_clamps_an_explicit_longer_request_deadline() {
    // 20 reasoning steps x 25ms = ~500ms of healthy streaming that produces no
    // visible token. Under the 150ms cap the request must die at the cap; with
    // the requested 60s deadline honoured it would have completed.
    let steps = (0..20)
        .map(|index| Step::Reasoning(format!("thinking {index}")))
        .chain(std::iter::once(Step::Text("done".to_string())))
        .chain(std::iter::once(Step::Complete))
        .collect();
    let service = gateway_with_cap(Arc::new(InvariantPort { steps }), 150);
    let timeouts = RequestTimeouts {
        overall_timeout_ms: Some(60_000),
        ..RequestTimeouts::default()
    };
    let mut collector = Collector::default();
    let started = std::time::Instant::now();
    let result = service.stream(&request(timeouts), &mut collector, &CancelToken::new());
    let elapsed = started.elapsed();
    assert!(
        result.is_err(),
        "the 150ms gateway cap must fire before the port's ~500ms of work finishes"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(2_000),
        "the cap must end the request promptly, took {elapsed:?}"
    );
}

/// Invariant #5 (success path): exactly one terminal event.
#[test]
fn successful_stream_has_exactly_one_terminal_outcome() {
    let port = Arc::new(InvariantPort {
        steps: vec![Step::Text("hello".to_string()), Step::Complete],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome.response.text, "hello");
    assert_eq!(collector.terminal_count(), 1);
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Completed { .. }))
            .count(),
        1
    );
}

/// Invariant #5 (post-commitment failure): exactly one terminal Error, no
/// Completed, and the failure is not stitched with a fallback.
#[test]
fn post_commitment_failure_has_exactly_one_terminal_outcome() {
    let port = Arc::new(InvariantPort {
        steps: vec![
            Step::Text("Partial".to_string()),
            Step::Fail(ProviderError::new(
                ProviderErrorKind::StreamInterrupted,
                "scripted stream interrupted",
            )),
        ],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let error = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.committed);
    assert_eq!(error.error.kind, ProviderErrorKind::StreamInterrupted);
    assert_eq!(collector.terminal_count(), 1);
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Error { .. }))
            .count(),
        1
    );
}

/// Invariant #2 (commitment): hidden reasoning alone never commits the stream.
#[test]
fn reasoning_only_response_stays_uncommitted() {
    let port = Arc::new(InvariantPort {
        steps: vec![Step::Reasoning("only thinking".to_string()), Step::Complete],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert!(!outcome.committed);
    assert!(outcome.response.text.is_empty());
    assert_eq!(outcome.response.reasoning, "only thinking");
    assert_eq!(collector.terminal_count(), 1);
}

/// Multi-tool streaming invariant: fragmented arguments for two distinct tool
/// calls are assembled per index without losing events or fabricating the
/// missing arguments of either call.
#[test]
fn multi_tool_calls_streaming_assembled_and_not_lost() {
    let port = Arc::new(InvariantPort {
        steps: vec![
            Step::ToolStart {
                index: 0,
                provider_call_id: Some("call_read".to_string()),
                name: "read_file".to_string(),
            },
            Step::ToolDelta {
                index: 0,
                delta: "{\"path\":\"src/".to_string(),
            },
            Step::ToolDelta {
                index: 0,
                delta: "main.rs\"}".to_string(),
            },
            Step::ToolStart {
                index: 1,
                provider_call_id: Some("call_write".to_string()),
                name: "write_file".to_string(),
            },
            Step::ToolDelta {
                index: 1,
                delta: "{\"path\":\"out.txt\",".to_string(),
            },
            Step::ToolDelta {
                index: 1,
                delta: "\"contents\":\"hello\"}".to_string(),
            },
            Step::CompleteWithUsage(Usage::default()),
        ],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .expect("both tool calls are assembled");

    assert_eq!(
        outcome.response.tool_calls.len(),
        2,
        "both distinct tool calls must survive assembly"
    );
    let read = &outcome.response.tool_calls[0];
    assert_eq!(read.tool_name, "read_file");
    assert_eq!(read.provider_call_id.as_deref(), Some("call_read"));
    assert_eq!(read.status, ToolCallStatus::Validated);
    assert_eq!(read.arguments["path"], "src/main.rs");

    let write = &outcome.response.tool_calls[1];
    assert_eq!(write.tool_name, "write_file");
    assert_eq!(write.provider_call_id.as_deref(), Some("call_write"));
    assert_eq!(write.status, ToolCallStatus::Validated);
    assert_eq!(write.arguments["path"], "out.txt");
    assert_eq!(write.arguments["contents"], "hello");

    let completed = collector
        .events
        .iter()
        .filter(|event| matches!(event, ModelStreamEvent::ToolCallCompleted { .. }))
        .count();
    assert_eq!(
        completed, 2,
        "each tool call surfaces exactly one completion"
    );
    assert_eq!(collector.terminal_count(), 1);
}

/// Usage reconciliation invariant: non-zero token usage (input, output,
/// reasoning, cache read) is preserved verbatim on the response and the
/// terminal event, and an unknown field (cache write) stays UNKNOWN rather
/// than being zero-filled.
#[test]
fn usage_reconciliation_preserves_tokens_without_zero_fill() {
    let usage = Usage {
        input_tokens: Some(150),
        output_tokens: Some(42),
        cache_read_tokens: Some(25),
        cache_write_tokens: None,
        reasoning_tokens: Some(80),
        total_tokens: Some(272),
        cost_usd: None,
        cost_source: None,
    };
    let port = Arc::new(InvariantPort {
        steps: vec![
            Step::Text("answered".to_string()),
            Step::CompleteWithUsage(usage.clone()),
        ],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .expect("usage is preserved");

    assert_eq!(outcome.response.usage, usage);
    assert_eq!(outcome.response.usage.cache_write_tokens, None);
    assert_eq!(outcome.response.usage.total_tokens, Some(272));

    let completed = collector
        .events
        .iter()
        .find_map(|event| match event {
            ModelStreamEvent::Completed { usage, .. } => Some(usage.clone()),
            _ => None,
        })
        .expect("exactly one Completed event");
    assert_eq!(completed, usage);
    assert_eq!(completed.cache_write_tokens, None);
    assert_eq!(completed.reasoning_tokens, Some(80));
}

/// Graceful cancel invariant: cancelling the token mid-stream stops the
/// dispatch with a `Cancelled` provider error and surfaces exactly one
/// terminal `ModelStreamEvent::Cancelled` — never a spurious completion.
#[test]
fn graceful_stream_cancel_yields_cancelled_event() {
    let port = Arc::new(InvariantPort {
        steps: (0..20)
            .map(|step| Step::Reasoning(format!("thinking {step}")))
            .collect(),
    });
    let service = gateway(port);
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let handle = std::thread::spawn(move || {
        let mut collector = Collector::default();
        let result = service.stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &cancel,
        );
        (result, collector)
    });
    std::thread::sleep(Duration::from_millis(60));
    trigger.cancel();
    let (result, collector) = handle.join().expect("gateway thread does not panic");

    let error = result.expect_err("cancelled stream returns an error");
    assert_eq!(error.error.kind, ProviderErrorKind::Cancelled);
    assert_eq!(
        collector.terminal_count(),
        1,
        "cancellation is exactly one terminal outcome"
    );
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Cancelled))
            .count(),
        1,
        "exactly one Cancelled event is emitted"
    );
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Completed { .. }))
            .count(),
        0,
        "cancellation must not surface a spurious completion"
    );
}

/// A provider that accepts the request (`Started`) and then never emits
/// anything again. `InvariantPort` cannot express this: every scripted step
/// either produces a content event or returns, and an empty script ends the
/// stream (`RecvTimeoutError::Disconnected`) instead of leaving it silent.
struct SilentPort;

impl ProviderPort for SilentPort {
    fn provider_id(&self) -> &str {
        "scripted"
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
        sink.emit(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: "scripted".to_string(),
            model_id: request.model_id.clone(),
            attempt: request.attempt,
            at: wind_model::domain::Timestamp::now_utc(),
        })?;
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(ProviderError::cancelled())
    }
}

/// Same gateway wiring as `gateway_with_cap`, but for an arbitrary port: the
/// silence this test needs cannot be scripted through `InvariantPort`.
fn gateway_of(port: Arc<dyn ProviderPort>) -> ModelGatewayService {
    ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances: vec![ProviderInstanceConfig {
                instance_id: ProviderInstanceId::new("scripted-main"),
                provider_id: "scripted".to_string(),
                protocol: ProviderProtocol::Scripted,
                endpoint: None,
                credential_ref: None,
                model_id: "scripted/main".to_string(),
                fallback_model_ids: Vec::new(),
                timeouts: RequestTimeouts::default(),
                max_output_tokens: None,
            }],
            default_instance_id: None,
            limits: GatewayLimits {
                max_output_tokens: Some(4_096),
                acquire_timeout_ms: 500,
                ..GatewayLimits::default()
            },
            // One physical attempt: a retried timeout would double the elapsed
            // time and blur the first-token/idle signature under test.
            retry: RetryPolicy {
                max_attempts: 1,
                ..RetryPolicy::default()
            },
            fallback_enabled: false,
            buffer_events: 64,
            reliability: wind_model::routing::ReliabilityPolicy::default(),
            // This test is about timeout selection, not pricing evidence: an
            // unbounded TTL keeps the scripted model's `Free` class trusted so
            // the request actually reaches a provider.
            access: wind_model::routing::ModelAccessPolicy::default().with_pricing_ttl_ms(None),
        },
        vec![port],
        Arc::new(NoCredentials),
        Arc::new(FixedIds(AtomicU64::new(0))),
    )
}

/// Invariant #7 (P03): `Started` is not stream activity. A provider that
/// accepted the request and then went silent must fail at
/// `first_token_timeout_ms`; treating `Started` as activity made it wait out
/// the whole (twice as large) `idle_timeout_ms` budget instead, so the
/// operator-configured first-token timeout never fired.
#[test]
fn first_token_timeout_fires_when_provider_starts_then_goes_silent() {
    const FIRST_TOKEN_MS: u64 = 60;
    const IDLE_MS: u64 = 1_200;
    let service = gateway_of(Arc::new(SilentPort));
    let timeouts = RequestTimeouts {
        first_token_timeout_ms: Some(FIRST_TOKEN_MS),
        idle_timeout_ms: Some(IDLE_MS),
        overall_timeout_ms: Some(5_000),
        ..RequestTimeouts::default()
    };
    let mut collector = Collector::default();
    let error = service
        .stream(&request(timeouts), &mut collector, &CancelToken::new())
        .expect_err("a provider that never produces content cannot succeed");

    assert_eq!(error.error.kind, ProviderErrorKind::Timeout);
    let attempt = error
        .attempts
        .first()
        .expect("the failed attempt is recorded in the error provenance");
    // Dispatch happened and the stream opened, but nothing was ever produced.
    assert_eq!(
        attempt.phase,
        Some(wind_model::application::FailurePhase::RequestSent)
    );
    assert!(
        attempt.elapsed_ms < IDLE_MS,
        "the request burned the {IDLE_MS}ms idle budget ({}) instead of failing at \
         the {FIRST_TOKEN_MS}ms first-token timeout: `Started` was counted as activity",
        attempt.elapsed_ms
    );
    assert_eq!(collector.terminal_count(), 1);
}
