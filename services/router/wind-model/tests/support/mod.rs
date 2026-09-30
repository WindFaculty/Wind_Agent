//! Shared harness for the gateway stream tests: scripted providers, a
//! collecting consumer, and the gateway wiring they all run against.
//!
//! Split out of `stream_invariants.rs` so that file carries only invariants.
//! The rule is that this module holds every fake and every constructor, and the
//! test file holds nothing but `#[test]` functions — so a reader who wants the
//! invariant reads the test file, and a reader who wants the plumbing reads
//! this one. The gateway wiring alone is 44 of the 60 lines the two gateway
//! constructors need, and it is not what any invariant is *about*.

// Each test binary compiles this whole module and uses part of it — the
// commitment tests never touch the silence ports, the timeout tests never touch
// `Step::CompleteWithUsage`. That is the cost of one harness instead of two
// near-identical ones, and a dead_code warning per unused fake is not worth
// restructuring around.
#![allow(dead_code)]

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
    FinishReason, ModelRequest, ModelStreamEvent, ProviderError, ProviderInstanceId,
    RequestTimeouts, Usage,
};
use wind_model::ports::{AdapterRequest, CredentialResolver, ProviderPort, StreamSink};

pub struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        Err(CredentialError::NotFound(reference.name().to_string()))
    }
}

pub struct FixedIds(AtomicU64);

impl IdSource for FixedIds {
    fn next_id(&self, kind: IdKind) -> String {
        let next = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{}{next}", kind.prefix())
    }
}

#[derive(Clone)]
pub enum Step {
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

pub struct InvariantPort {
    pub steps: Vec<Step>,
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
pub struct Collector {
    pub events: Vec<ModelStreamEvent>,
}

impl GatewayConsumer for Collector {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        self.events.push(event.clone());
        Ok(ConsumeOutcome::Continue)
    }
}

impl Collector {
    pub fn terminal_count(&self) -> usize {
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

pub fn request(timeouts: RequestTimeouts) -> ModelRequest {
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

pub fn gateway(port: Arc<InvariantPort>) -> ModelGatewayService {
    gateway_with_cap(port, 5_000)
}

pub fn gateway_with_cap(port: Arc<InvariantPort>, cap_ms: u64) -> ModelGatewayService {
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

/// A provider that accepts the request (`Started`) and then never emits
/// anything again. `InvariantPort` cannot express this: every scripted step
/// either produces a content event or returns, and an empty script ends the
/// stream (`RecvTimeoutError::Disconnected`) instead of leaving it silent.
pub struct SilentPort;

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

/// A provider that thinks and then goes quiet: `Started`, a few reasoning
/// deltas, then silence forever. This is the stream the first-token gate is
/// actually for, and `InvariantPort` cannot script it — a finished script ends
/// the stream (`RecvTimeoutError::Disconnected`), which is a different failure
/// from one that stops talking.
pub struct ReasoningThenSilentPort {
    pub reasoning_steps: usize,
}

impl ProviderPort for ReasoningThenSilentPort {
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
        for index in 0..self.reasoning_steps {
            std::thread::sleep(Duration::from_millis(25));
            sink.emit(ModelStreamEvent::ReasoningDelta {
                text: format!("thinking {index}"),
            })?;
        }
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(ProviderError::cancelled())
    }
}

/// A provider that answers with a tool call and then goes quiet. A tool call is
/// visible output, so the first-token wait is discharged and the idle budget is
/// what must eventually fire.
pub struct ToolThenSilentPort;

impl ProviderPort for ToolThenSilentPort {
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
        sink.emit(ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: Some("call_read".to_string()),
            tool_name: Some("read_file".to_string()),
        })?;
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(ProviderError::cancelled())
    }
}

/// Same gateway wiring as `gateway_with_cap`, but for an arbitrary port: the
/// silence this test needs cannot be scripted through `InvariantPort`.
pub fn gateway_of(port: Arc<dyn ProviderPort>) -> ModelGatewayService {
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
