//! Phase 1 router contract tests (ADR-017 §3.2, invariants ROUTER-01..ROUTER-10).
//!
//! The five mandatory contracts are exercised end-to-end over real HTTP/SSE:
//!
//! 1. idempotency      — replay with the same key/payload creates no new attempt
//! 2. conflict         — same key, different payload -> 409
//! 3. reconnect        — abort mid-SSE, resume with `after_seq`, no new attempt
//! 4. serialization    — text/reasoning/tool-call fragments survive the wire
//! 5. cancel           — cancel reaches `Cancelled` and the stream ends safely
//!
//! Plus: `RouterModelPort` (the `ModelPort` client) end-to-end and its
//! client-side cancel forwarding, and the local-token gate.

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_adapters::providers::{ScriptedAdapter, ScriptedScenario, ScriptedStep};
use wind_agent::ports::model_port::{ConsumeOutcome, ModelPort, ModelStreamConsumer};
use wind_kernel::{IdSource, SessionId, TurnId};
use wind_model::application::{
    GatewayConfig, GatewayLimits, ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, ContentBlock, CredentialError, CredentialMaterial,
    CredentialReference, GenerationOptions, ModelRequest, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderInstanceId, RequestTimeouts, TokenBudget, ToolCallStatus, Usage,
};
use wind_model::ports::CredentialResolver;
use wind_model::routing::{ModelAccessPolicy, ReliabilityPolicy};
use wind_router::{
    CreateRequest, RequestBudget, RequestState, RouterClient, RouterClientError, RouterIdSource,
    RouterModelPort, RouterService, SseControl,
};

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
struct Collector {
    events: Vec<ModelStreamEvent>,
}

impl ModelStreamConsumer for Collector {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        self.events.push(event.clone());
        Ok(ConsumeOutcome::Continue)
    }
}

fn gateway(adapter: Arc<ScriptedAdapter>) -> Arc<ModelGatewayService> {
    let instance = ProviderInstanceConfig {
        instance_id: ProviderInstanceId::new("scripted-main"),
        provider_id: "scripted".to_string(),
        protocol: ProviderProtocol::Scripted,
        endpoint: None,
        credential_ref: None,
        model_id: "scripted/main".to_string(),
        fallback_model_ids: Vec::new(),
        timeouts: RequestTimeouts::default(),
        max_output_tokens: None,
    };
    Arc::new(ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances: vec![instance],
            default_instance_id: None,
            limits: GatewayLimits {
                max_input_tokens: Some(100_000),
                max_output_tokens: Some(4_096),
                max_request_duration_ms: 10_000,
                max_concurrent_requests: 4,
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
            reliability: ReliabilityPolicy::default(),
            access: ModelAccessPolicy::default(),
        },
        vec![adapter],
        Arc::new(NoCredentials),
        Arc::new(RouterIdSource::new()) as Arc<dyn IdSource>,
    ))
}

/// Background HTTP server for one test. The runtime thread is intentionally
/// leaked; the OS reclaims it when the test process exits.
struct TestRouter {
    base_url: String,
    token: String,
}

fn start_router(gateway: Arc<ModelGatewayService>) -> TestRouter {
    let token = "test-router-token".to_string();
    let service = Arc::new(RouterService::with_gateway(gateway, Some(token.clone())));
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build server runtime");
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind ephemeral port");
            let addr = listener.local_addr().expect("local addr");
            let _ = addr_tx.send(addr);
            let _ = wind_router::http::serve_listener(service, listener).await;
        });
    });

    let addr = addr_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("router bound an ephemeral port");
    let base_url = format!("http://{addr}");
    wait_until_listening(addr.port());
    TestRouter { base_url, token }
}

fn wait_until_listening(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        assert!(Instant::now() < deadline, "router did not start listening");
        std::thread::sleep(Duration::from_millis(20));
    }
}

static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn next_request_id() -> String {
    format!(
        "mreq_{}",
        REQUEST_COUNTER.fetch_add(1, Ordering::SeqCst) + 1
    )
}

fn create_request(idempotency_key: &str, text: &str) -> CreateRequest {
    CreateRequest {
        request_id: next_request_id(),
        session_id: SessionId::new("ses_router_contract").unwrap(),
        turn_id: TurnId::new("trn_router_contract").unwrap(),
        idempotency_key: idempotency_key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: None,
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: RequestBudget::default(),
        routing_profile: None,
        correlation_id: "corr_router_contract".to_string(),
    }
    .with_computed_hash()
}

fn model_request(request_id: &str, text: &str) -> ModelRequest {
    ModelRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_router_port").unwrap(),
        turn_id: TurnId::new("trn_router_port").unwrap(),
        model: "scripted/main".to_string(),
        required_capabilities: Vec::new(),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        }],
        tools: Vec::new(),
        structured_output: None,
        generation: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        token_budget: TokenBudget::default(),
        correlation_id: "corr_router_port".to_string(),
    }
}

async fn wait_terminal(
    client: &RouterClient,
    request_id: &str,
) -> wind_router::RequestStatusResponse {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = client.status(request_id).await.expect("status");
        if status.state.is_terminal() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "request never reached terminal state"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn text_of(events: &[(u64, ModelStreamEvent)]) -> String {
    events
        .iter()
        .filter_map(|(_, event)| match event {
            ModelStreamEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Idempotency
// ---------------------------------------------------------------------------

#[tokio::test]
async fn empty_payload_hash_is_rejected_before_dispatch() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let router = start_router(gateway(Arc::clone(&adapter)));
    let client = RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();
    let mut request = create_request("idem-empty-hash", "hello");
    request.payload_hash.clear();

    assert_eq!(
        client.submit(&request).await,
        Err(RouterClientError::HttpStatus(400))
    );
    assert_eq!(adapter.call_count(), 0);
}

#[tokio::test]
async fn idempotent_submit_replays_without_a_second_attempt() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let router = start_router(gateway(Arc::clone(&adapter)));
    let client = RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();

    let request = create_request("idem-1", "hello");
    let first = client.submit(&request).await.expect("first submit");
    let second = client.submit(&request).await.expect("replay submit");

    assert_eq!(first.request_id, second.request_id, "same logical request");
    let terminal = wait_terminal(&client, &first.request_id).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(
        terminal.attempts_count, 1,
        "replaying must not create a second physical attempt"
    );
    assert_eq!(
        adapter.call_count(),
        1,
        "provider must be called exactly once for one logical request"
    );
}

// ---------------------------------------------------------------------------
// 2. Conflict
// ---------------------------------------------------------------------------

#[tokio::test]
async fn same_key_different_payload_is_a_conflict() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let router = start_router(gateway(Arc::clone(&adapter)));
    let client = RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();

    let first = create_request("idem-conflict", "payload one");
    let second = create_request("idem-conflict", "payload two");

    let admitted = client.submit(&first).await.expect("first submit");
    let error = client
        .submit(&second)
        .await
        .expect_err("different payload must conflict");
    assert_eq!(error, RouterClientError::Conflict);
    // The first logical request still runs exactly once; wait for its runner so
    // the provider-call assertion is not racing the async dispatch.
    let terminal = wait_terminal(&client, &admitted.request_id).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(adapter.call_count(), 1);
}

// ---------------------------------------------------------------------------
// 3. Reconnect (SSE resume)
// ---------------------------------------------------------------------------

fn delayed_text_scenario() -> ScriptedScenario {
    ScriptedScenario::new(
        "reconnect",
        vec![
            ScriptedStep::TextDelta {
                text: "A".to_string(),
                delay_ms: 0,
            },
            ScriptedStep::TextDelta {
                text: "B".to_string(),
                delay_ms: 80,
            },
            ScriptedStep::TextDelta {
                text: "C".to_string(),
                delay_ms: 80,
            },
            ScriptedStep::Finish {
                reason: "stop".to_string(),
            },
        ],
    )
}

#[tokio::test]
async fn reconnect_resumes_from_after_seq_without_a_new_attempt() {
    let adapter = Arc::new(ScriptedAdapter::new("scripted", delayed_text_scenario()));
    let router = start_router(gateway(Arc::clone(&adapter)));
    let client = RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();

    let request = create_request("reconnect-1", "stream please");
    let admitted = client.submit(&request).await.expect("submit");
    let request_id = admitted.request_id;
    let mut collected: Vec<(u64, ModelStreamEvent)> = Vec::new();

    // First read aborts as soon as the first text delta arrives.
    let first = {
        let mut sink = |seq: u64, event: &ModelStreamEvent| {
            collected.push((seq, event.clone()));
            if matches!(event, ModelStreamEvent::TextDelta { .. }) {
                SseControl::Stop
            } else {
                SseControl::Continue
            }
        };
        client
            .stream_once(&request_id, 0, &mut sink)
            .await
            .expect("first read")
    };
    assert!(first.stopped, "the consumer stopped mid-stream");
    assert!(first.last_seq > 0);

    // Reconnect from the last seen sequence and drain the remainder.
    let connected_at = Instant::now();
    let second = {
        let mut sink = |seq: u64, event: &ModelStreamEvent| {
            collected.push((seq, event.clone()));
            SseControl::Continue
        };
        client
            .stream_until_terminal(&request_id, first.last_seq, &mut sink)
            .await
            .expect("resume read")
    };
    assert!(!second.stopped);
    let _ = connected_at;

    assert_eq!(
        text_of(&collected),
        "ABC",
        "all deltas received exactly once"
    );

    // No duplicate sequences across the two connections.
    let mut sequences: Vec<u64> = collected.iter().map(|(seq, _)| *seq).collect();
    sequences.sort_unstable();
    let mut deduped = sequences.clone();
    deduped.dedup();
    assert_eq!(sequences, deduped, "sequence numbers must not repeat");

    let terminal = wait_terminal(&client, &request_id).await;
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(terminal.attempts_count, 1);
    assert_eq!(
        adapter.call_count(),
        1,
        "reconnecting must never create a new physical attempt"
    );
}

// ---------------------------------------------------------------------------
// 4. Serialization integrity
// ---------------------------------------------------------------------------

fn integrity_scenario() -> ScriptedScenario {
    ScriptedScenario::new(
        "integrity",
        vec![
            ScriptedStep::ReasoningDelta {
                text: "think-1".to_string(),
                delay_ms: 0,
            },
            ScriptedStep::ReasoningDelta {
                text: " think-2".to_string(),
                delay_ms: 0,
            },
            ScriptedStep::TextDelta {
                text: "Xin chào ".to_string(),
                delay_ms: 0,
            },
            ScriptedStep::TextDelta {
                text: "🌏 WindAgent".to_string(),
                delay_ms: 0,
            },
            ScriptedStep::ToolCallStart {
                index: 0,
                provider_call_id: Some("call_ser".to_string()),
                tool_name: "read_file".to_string(),
            },
            ScriptedStep::ToolCallArguments {
                index: 0,
                delta: "{\"path\":\"RE".to_string(),
            },
            ScriptedStep::ToolCallArguments {
                index: 0,
                delta: "ADME.md\"}".to_string(),
            },
            ScriptedStep::ToolCallEnd { index: 0 },
            ScriptedStep::Usage {
                usage: Usage {
                    input_tokens: Some(12),
                    output_tokens: Some(7),
                    ..Usage::default()
                },
            },
            ScriptedStep::Finish {
                reason: "tool_calls".to_string(),
            },
        ],
    )
}

#[tokio::test]
async fn wire_protocol_preserves_text_reasoning_and_tool_fragments() {
    let adapter = Arc::new(ScriptedAdapter::new("scripted", integrity_scenario()));
    let router = start_router(gateway(Arc::clone(&adapter)));
    let client = RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();

    let request = create_request("integrity-1", "please run");
    let admitted = client.submit(&request).await.expect("submit");
    let request_id = admitted.request_id;

    let mut collected: Vec<(u64, ModelStreamEvent)> = Vec::new();
    {
        let mut sink = |seq: u64, event: &ModelStreamEvent| {
            collected.push((seq, event.clone()));
            SseControl::Continue
        };
        client
            .stream_until_terminal(&request_id, 0, &mut sink)
            .await
            .expect("stream");
    }

    assert_eq!(text_of(&collected), "Xin chào 🌏 WindAgent");
    let reasoning: String = collected
        .iter()
        .filter_map(|(_, event)| match event {
            ModelStreamEvent::ReasoningDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, "think-1 think-2");

    let started = collected.iter().find_map(|(_, event)| match event {
        ModelStreamEvent::ToolCallStarted {
            tool_name,
            provider_call_id,
            ..
        } => Some((tool_name.clone(), provider_call_id.clone())),
        _ => None,
    });
    assert_eq!(
        started,
        Some((Some("read_file".to_string()), Some("call_ser".to_string())))
    );

    let fragments: Vec<String> = collected
        .iter()
        .filter_map(|(_, event)| match event {
            ModelStreamEvent::ToolCallArgumentsDelta {
                arguments_delta, ..
            } => Some(arguments_delta.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(fragments, vec!["{\"path\":\"RE", "ADME.md\"}"]);

    let completed = collected.iter().find_map(|(_, event)| match event {
        ModelStreamEvent::ToolCallCompleted {
            tool_name,
            arguments,
            status,
            ..
        } => Some((tool_name.clone(), arguments.clone(), *status)),
        _ => None,
    });
    let (name, arguments, status) = completed.expect("tool call completed");
    assert_eq!(name, "read_file");
    assert_eq!(arguments["path"], "README.md");
    assert_eq!(status, ToolCallStatus::Validated);

    // Every received event survives a serialize/deserialize round trip.
    for (_, event) in &collected {
        let encoded = serde_json::to_string(event).unwrap();
        let decoded: ModelStreamEvent = serde_json::from_str(&encoded).unwrap();
        assert_eq!(&decoded, event, "event must round-trip without loss");
    }

    let terminal = wait_terminal(&client, &request_id).await;
    let response = terminal.final_response.expect("final response");
    assert_eq!(response.text, "Xin chào 🌏 WindAgent");
    assert_eq!(response.reasoning, "think-1 think-2");
    assert_eq!(response.tool_calls.len(), 1);
    assert_eq!(response.usage.input_tokens, Some(12));
}

// ---------------------------------------------------------------------------
// 5. Cancel
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cancel_transitions_to_cancelled_and_ends_the_stream() {
    let adapter = Arc::new(ScriptedAdapter::new(
        "scripted",
        ScriptedScenario::slow("slow"),
    ));
    let router = start_router(gateway(Arc::clone(&adapter)));
    let client = RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();

    let request = create_request("cancel-1", "long running");
    let admitted = client.submit(&request).await.expect("submit");
    let request_id = admitted.request_id;

    // Wait until the first visible content has committed, then cancel.
    let committed_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = client.status(&request_id).await.unwrap();
        if status.last_seq >= 2 {
            break;
        }
        assert!(Instant::now() < committed_deadline, "request never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    client.cancel(&request_id).await.expect("cancel");

    let mut collected: Vec<(u64, ModelStreamEvent)> = Vec::new();
    {
        let mut sink = |seq: u64, event: &ModelStreamEvent| {
            collected.push((seq, event.clone()));
            SseControl::Continue
        };
        client
            .stream_until_terminal(&request_id, 0, &mut sink)
            .await
            .expect("stream after cancel");
    }

    let terminal = wait_terminal(&client, &request_id).await;
    assert_eq!(terminal.state, RequestState::Cancelled);
    assert!(terminal.final_response.is_none());
    assert!(
        !collected
            .iter()
            .any(|(_, event)| matches!(event, ModelStreamEvent::Completed { .. })),
        "a cancelled stream must not emit a completion marker"
    );

    // Idempotent: cancelling again keeps the terminal Cancelled state.
    let again = client.cancel(&request_id).await.expect("second cancel");
    assert_eq!(again.state, RequestState::Cancelled);
    assert_eq!(adapter.call_count(), 1);
}

// ---------------------------------------------------------------------------
// RouterModelPort (ModelPort client) + auth gate
// ---------------------------------------------------------------------------

#[test]
fn router_model_port_runs_a_logical_request_end_to_end() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let router = start_router(gateway(Arc::clone(&adapter)));
    let port = RouterModelPort::new(router.base_url.clone(), Some(router.token.clone())).unwrap();

    let request = model_request("mreq_port_ok", "hello");
    let mut consumer = Collector::default();
    let outcome = port
        .stream(&request, &mut consumer, &CancelToken::new())
        .expect("port stream");
    assert_eq!(outcome.response.text, "Hello from WindAgent");
    assert!(outcome.committed);
    assert_eq!(adapter.call_count(), 1);
    assert!(consumer
        .events
        .iter()
        .any(|event| matches!(event, ModelStreamEvent::TextDelta { .. })));
}

#[test]
fn router_model_port_forwards_cancellation_to_the_service() {
    let adapter = Arc::new(ScriptedAdapter::new(
        "scripted",
        ScriptedScenario::slow("slow"),
    ));
    let router = start_router(gateway(Arc::clone(&adapter)));
    let port = Arc::new(
        RouterModelPort::new(router.base_url.clone(), Some(router.token.clone())).unwrap(),
    );

    let cancel = CancelToken::new();
    let cancel_trigger = cancel.clone();
    let handle = {
        let port = Arc::clone(&port);
        std::thread::spawn(move || {
            let request = model_request("mreq_port_cancel", "hello");
            let mut consumer = Collector::default();
            port.stream(&request, &mut consumer, &cancel)
        })
    };
    std::thread::sleep(Duration::from_millis(250));
    cancel_trigger.cancel();

    let error = handle.join().unwrap().expect_err("cancelled port stream");
    assert_eq!(error.error.kind, ProviderErrorKind::Cancelled);
}

#[tokio::test]
async fn local_token_is_required_for_v1_endpoints() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let router = start_router(gateway(Arc::clone(&adapter)));

    let anonymous = RouterClient::new(router.base_url.clone(), None).unwrap();
    let request = create_request("auth-1", "hello");
    let error = anonymous
        .submit(&request)
        .await
        .expect_err("token required");
    assert_eq!(error, RouterClientError::HttpStatus(401));

    let wrong = RouterClient::new(router.base_url.clone(), Some("nope".to_string())).unwrap();
    let error = wrong.submit(&request).await.expect_err("wrong token");
    assert_eq!(error, RouterClientError::HttpStatus(401));

    let authorized =
        RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();
    authorized
        .submit(&request)
        .await
        .expect("authorized submit");
}

// ---------------------------------------------------------------------------
// Phase 7 hardening: version handshake + metrics surface
// ---------------------------------------------------------------------------

#[tokio::test]
async fn meta_and_metrics_expose_version_and_counters() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let router = start_router(gateway(Arc::clone(&adapter)));
    let client = RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();

    let meta = client.meta().await.expect("meta");
    assert_eq!(meta.api_version, wind_router::API_VERSION);
    assert!(!meta.service_version.is_empty());

    let request = create_request("metrics-1", "hello");
    let admitted = client.submit(&request).await.expect("submit");
    let mut sink = |_seq: u64, _event: &ModelStreamEvent| SseControl::Continue;
    client
        .stream_until_terminal(&admitted.request_id, 0, &mut sink)
        .await
        .expect("terminal stream");

    let text = client.metrics_text().await.expect("metrics");
    assert!(
        text.contains("wind_router_requests_total{outcome=\"submitted\"} 1"),
        "{text}"
    );
    assert!(
        text.contains("wind_router_requests_total{outcome=\"succeeded\"} 1"),
        "{text}"
    );
    assert!(
        text.contains("wind_router_attempts_total{outcome=\"opened\"} 1"),
        "{text}"
    );
    assert!(text.contains("wind_router_transport_capacity"), "{text}");
}

#[tokio::test]
async fn a_mismatched_api_version_is_rejected_with_426() {
    let adapter = Arc::new(ScriptedAdapter::from_scenario_id("text-basic").unwrap());
    let router = start_router(gateway(Arc::clone(&adapter)));

    let response = reqwest::Client::new()
        .post(format!("{}/v1/model-requests", router.base_url))
        .bearer_auth(&router.token)
        .header("x-wind-router-api", "99")
        .json(&create_request("version-1", "hello"))
        .send()
        .await
        .expect("raw response");
    assert_eq!(response.status().as_u16(), 426);
    let body = response.text().await.expect("body");
    assert!(body.contains("api_version_mismatch"), "{body}");
    assert_eq!(adapter.call_count(), 0, "no dispatch on version mismatch");

    // The typed client declares the current version and is admitted.
    let client = RouterClient::new(router.base_url.clone(), Some(router.token.clone())).unwrap();
    client.meta().await.expect("matching version is accepted");
}
