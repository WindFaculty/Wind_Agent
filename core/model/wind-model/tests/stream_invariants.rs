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
    ProviderInstanceId, RequestTimeouts, Usage,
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
    Fail(ProviderError),
    Complete,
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
                Step::Fail(error) => return Err(error.clone()),
                Step::Complete => {
                    sink.emit(ModelStreamEvent::Completed {
                        finish_reason: FinishReason::Stop,
                        usage: Usage::default(),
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
                max_request_duration_ms: 5_000,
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
            access: wind_model::routing::ModelAccessPolicy::default(),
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
