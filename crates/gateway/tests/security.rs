//! Adversarial gateway security tests (P5): base URL/SSRF policy, redirect
//! key isolation, secret redaction across error/usage/diagnostics surfaces,
//! budget admission races and provider auth headers. Offline, loopback mocks
//! only.

mod common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::any;
use common::{RecordingSink, TempDir, collect};
use serde_json::{Value, json};
use tokio::sync::{Barrier, watch};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    AutoResolveInput, BudgetLedger, CatalogError, Gateway, GatewayConfig, GatewayError,
    GatewayPolicy, MemoryBudgetLedger, MemoryCredentials, ModelRequest, NoopUsageSink, Price,
    PriceTable, Provider, ToolChoice, UsageSink, parse_usd_micros,
    usd_per_token_to_micros_per_mtok,
};
use windagent_gateway_api::{
    AuthKind, AutoModelSettings, BreakerSettings, Budget, BudgetPeriod, BudgetScope, ModelTiers,
    Protocol, RoutingSettings,
};
use windagent_types::{CallId, ModelId, ModelRef, ProviderId, SafeU64};

// ---------------------------------------------------------------------------
// Loopback security mock: records every request and switches behaviour by path
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Captured {
    method: String,
    path: String,
    query: Option<String>,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Clone)]
struct MockState {
    captured: Arc<Mutex<Vec<Captured>>>,
    gate: watch::Sender<bool>,
    redirect_to: Option<String>,
}

struct SecurityMock {
    base_url: String,
    captured: Arc<Mutex<Vec<Captured>>>,
    gate: watch::Sender<bool>,
    _server: windagent_testkit::TestServer,
}

impl SecurityMock {
    fn captured(&self) -> Vec<Captured> {
        self.captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn release(&self) {
        // `send` drops the value when no call has reached the gate yet.
        self.gate.send_replace(true);
    }
}

async fn start_security_mock(redirect_to: Option<String>) -> SecurityMock {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let (gate, _) = watch::channel(false);
    let state = MockState {
        captured: Arc::clone(&captured),
        gate: gate.clone(),
        redirect_to,
    };
    let app = Router::new()
        .fallback(any(security_handler))
        .with_state(state);
    let server = windagent_testkit::TestServer::start(app).await;
    SecurityMock {
        base_url: server.base_url.clone(),
        captured,
        gate,
        _server: server,
    }
}

async fn security_handler(
    State(state): State<MockState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let mut auth_headers = HashMap::new();
    for name in [
        "authorization",
        "x-api-key",
        "x-goog-api-key",
        "anthropic-version",
    ] {
        if let Some(value) = headers.get(name).and_then(|value| value.to_str().ok()) {
            auth_headers.insert(name.to_string(), value.to_string());
        }
    }
    let path = uri.path().to_string();
    state
        .captured
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Captured {
            method: method.as_str().to_string(),
            path: path.clone(),
            query: uri.query().map(str::to_string),
            headers: auth_headers.clone(),
            body: String::from_utf8_lossy(&body).into_owned(),
        });
    let auth_value = auth_headers
        .get("authorization")
        .or_else(|| auth_headers.get("x-api-key"))
        .cloned()
        .unwrap_or_default();
    if path.contains("/redirect/") {
        return Response::builder()
            .status(StatusCode::FOUND)
            .header(
                header::LOCATION,
                state.redirect_to.clone().unwrap_or_default(),
            )
            .body(Body::empty())
            .unwrap();
    }
    if path.contains("/400-secrets/") {
        return secret_error(
            400,
            &format!(
                "bad key sk-test-secret-123456 nvapi-secret123 Bearer secret-token AIzaSecret echo {auth_value}"
            ),
        );
    }
    if path.contains("/401-secrets/") {
        return secret_error(
            401,
            &format!(
                "unauthorized sk-test-secret-123456 nvapi-secret123 Bearer secret-token AIzaSecret echo {auth_value}"
            ),
        );
    }
    if path.contains("/503-secrets/") {
        return secret_error(
            503,
            &format!(
                "overloaded sk-test-secret-123456 nvapi-secret123 Bearer secret-token AIzaSecret echo {auth_value}"
            ),
        );
    }
    if path.contains("/gated/") {
        let mut receiver = state.gate.subscribe();
        let _ = receiver.wait_for(|open| *open).await;
        return sse_response(chat_chunks());
    }
    if path.contains("/okmsg/") {
        return sse_response(messages_chunks());
    }
    sse_response(chat_chunks())
}

fn secret_error(status: u16, message: &str) -> Response {
    let body = json!({"error": {"message": message}});
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn sse_response(chunks: Vec<String>) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(chunks.concat()))
        .unwrap()
}

fn chat_chunks() -> Vec<String> {
    vec![
        "data: {\"id\":\"chatcmpl-sec\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n".to_string(),
        "data: {\"id\":\"chatcmpl-sec\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n".to_string(),
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":5,\"total_tokens\":8}}\n\n".to_string(),
        "data: [DONE]\n\n".to_string(),
    ]
}

fn messages_chunks() -> Vec<String> {
    vec![
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_sec\",\"model\":\"m\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n".to_string(),
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".to_string(),
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n".to_string(),
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n".to_string(),
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string(),
    ]
}

// ---------------------------------------------------------------------------
// Shared fixtures
// ---------------------------------------------------------------------------

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn request(model: ModelRef) -> ModelRequest {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    ModelRequest {
        call_id: CallId::new(format!(
            "sec-call-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        )),
        model,
        system: "You are terse.".to_string(),
        messages: Vec::new(),
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(128),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

fn model_json(provider: &str, model: &str, price: Option<(&str, &str)>) -> Value {
    let mut value = json!({
        "provider_id": provider,
        "model_id": model,
        "display_name": model,
        "context_window": 100_000,
        "supports_tools": true,
        "supports_reasoning": false,
    });
    if let Some((input, output)) = price {
        value["price"] = json!({
            "input_usd_per_mtok": input,
            "output_usd_per_mtok": output,
        });
    }
    value
}

fn provider_json(id: &str, protocol: &str, base_url: &str, auth: &str) -> Value {
    json!({
        "id": id,
        "name": id,
        "protocol": protocol,
        "base_url": base_url,
        "auth": auth,
    })
}

fn write_catalog(temp: &TempDir, catalog: &Value) -> PathBuf {
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, catalog.to_string()).unwrap();
    path
}

fn build_gateway(
    temp: &TempDir,
    catalog: &Value,
    keys: Arc<MemoryCredentials>,
    usage: Arc<dyn UsageSink>,
    configure: impl FnOnce(GatewayConfig) -> GatewayConfig,
) -> Gateway {
    let path = write_catalog(temp, catalog);
    let config = configure(GatewayConfig::new(path, windagent_types::Profile::Dev));
    Gateway::new(config, keys, usage).expect("gateway")
}

fn empty_gateway(catalog: &Value) -> (Gateway, TempDir) {
    let temp = TempDir::new();
    let path = write_catalog(&temp, catalog);
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_types::Profile::Dev),
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    (gateway, temp)
}

fn single_provider_catalog(base_url: &str, price: Option<(&str, &str)>) -> Value {
    json!({
        "providers": [provider_json("custom", "openai_chat", base_url, "bearer")],
        "models": [model_json("custom", "m", price)],
    })
}

fn budget(id: &str, limit: &str) -> Budget {
    Budget {
        id: id.to_string(),
        scope: BudgetScope::Total,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Day,
        limit_usd: limit.to_string(),
    }
}

fn breaker_settings(failures: u64, cooldown_s: u64) -> RoutingSettings {
    RoutingSettings {
        free_first: true,
        fallback_chain: Vec::new(),
        breaker: BreakerSettings {
            failures: SafeU64::new(failures),
            window_s: SafeU64::new(60),
            cooldown_s: SafeU64::new(cooldown_s),
        },
        policy: None,
    }
}

fn custom_provider(base_url: &str) -> Provider {
    Provider {
        id: ProviderId::from("custom-sec"),
        name: "Custom".to_string(),
        protocol: Protocol::OpenaiChat,
        protocols: vec![Protocol::OpenaiChat],
        base_url: base_url.to_string(),
        auth: AuthKind::Bearer,
        include_usage: true,
        reasoning_replay: None,
    }
}

// ---------------------------------------------------------------------------
// 1. Base URL / SSRF policy and redirects
// ---------------------------------------------------------------------------

#[test]
fn upsert_provider_enforces_base_url_policy() {
    let (gateway, _temp) = empty_gateway(&json!({"providers": [], "models": []}));
    for bad in [
        "http://example.com/v1",
        "https://user:pass@api.example.com/v1",
        "https://user@api.example.com/v1",
        "https://api.example.com/v1#fragment",
        "ftp://example.com/v1",
        "file:///etc/passwd",
        "data:text/plain,hello",
        "javascript:alert(1)",
        "https://",
    ] {
        let error = gateway
            .upsert_provider(custom_provider(bad))
            .expect_err(bad);
        assert!(
            matches!(error, CatalogError::Invalid(_)),
            "{bad}: {error:?}"
        );
    }
    for good in [
        "https://api.example.com/v1",
        "http://127.0.0.1:1234",
        "http://localhost:8080/v1",
        "http://[::1]:1234/v1",
    ] {
        gateway.upsert_provider(custom_provider(good)).expect(good);
    }
}

#[test]
fn catalog_load_rejects_a_persisted_insecure_provider() {
    let temp = TempDir::new();
    let catalog = single_provider_catalog("http://example.com/v1", None);
    let path = write_catalog(&temp, &catalog);
    let error = Gateway::new(
        GatewayConfig::new(path, windagent_types::Profile::Dev),
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .expect_err("insecure persisted provider must be rejected");
    assert!(matches!(error, CatalogError::Invalid(_)), "{error:?}");
}

#[test]
fn allow_insecure_http_override_keeps_guest_lease_url_working() {
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_types::Profile::Dev).with_allow_insecure_http(true),
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    gateway
        .upsert_provider(custom_provider("http://10.0.0.1:18080/v1"))
        .expect("explicit insecure override");
}

#[tokio::test]
async fn loopback_provider_calls_mock_but_never_follows_redirect_with_the_key() {
    let target = start_security_mock(None).await;
    let redirector =
        start_security_mock(Some(format!("{}/ok/chat/completions", target.base_url))).await;
    let temp = TempDir::new();
    let catalog = single_provider_catalog(&format!("{}/redirect", redirector.base_url), None);
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), "redirect-secret-key-123456");
    let usage = Arc::new(RecordingSink::default());
    let gateway = build_gateway(&temp, &catalog, keys, usage.clone(), |config| {
        config.with_max_attempts(1)
    });
    let (_, error) =
        collect(gateway.stream(request(model_ref("custom", "m")), CancellationToken::new())).await;
    assert!(
        matches!(error, Some(GatewayError::Client { status: 302, .. })),
        "{error:?}"
    );
    let first_hop = redirector.captured();
    assert_eq!(first_hop.len(), 1);
    assert_eq!(
        first_hop[0]
            .headers
            .get("authorization")
            .map(String::as_str),
        Some("Bearer redirect-secret-key-123456")
    );
    let second_hop = target.captured();
    assert!(
        second_hop.is_empty(),
        "redirect target must not receive the request: {second_hop:?}"
    );
    for request in &second_hop {
        for value in request.headers.values() {
            assert!(!value.contains("redirect-secret-key-123456"));
        }
    }
}

#[tokio::test]
async fn custom_loopback_provider_reaches_the_mock_and_succeeds() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let catalog = single_provider_catalog(&format!("{}/ok", mock.base_url), None);
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), "loopback-ok-key-123456");
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config.with_max_attempts(1)
    });
    let (events, error) =
        collect(gateway.stream(request(model_ref("custom", "m")), CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(common::text_of(&events), "ok");
    assert_eq!(mock.captured().len(), 1);
}

// ---------------------------------------------------------------------------
// 2. Secret redaction
// ---------------------------------------------------------------------------

const FORBIDDEN_SECRETS: [&str; 4] = [
    "sk-test-secret-123456",
    "nvapi-secret123",
    "secret-token",
    "AIzaSecret",
];

fn assert_no_secrets(surface: &str, text: &str, key: &str) {
    for secret in FORBIDDEN_SECRETS.iter().chain(std::iter::once(&key)) {
        assert!(!text.contains(*secret), "{surface} leaked {secret}: {text}");
    }
}

#[tokio::test]
async fn upstream_error_bodies_are_redacted_everywhere() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let catalog = single_provider_catalog(&format!("{}/400-secrets", mock.base_url), None);
    let key = "echoed-custom-key-987654";
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), key);
    let usage = Arc::new(RecordingSink::default());
    let gateway = build_gateway(&temp, &catalog, keys, usage.clone(), |config| {
        config.with_max_attempts(1)
    });
    let (_, error) =
        collect(gateway.stream(request(model_ref("custom", "m")), CancellationToken::new())).await;
    let error = error.expect("client error");
    assert!(
        matches!(error, GatewayError::Client { status: 400, .. }),
        "{error:?}"
    );
    assert_no_secrets("display", &error.to_string(), key);
    assert_no_secrets("debug", &format!("{error:?}"), key);
    assert_no_secrets("detailed", &error.detailed_message_vi(), key);

    let records = usage.records();
    assert!(!records.is_empty());
    for record in &records {
        let detail = record.error_detail.clone().unwrap_or_default();
        assert_no_secrets("usage.error_detail", &detail, key);
    }
    let diagnostics = serde_json::to_string(&gateway.diagnostics()).expect("diagnostics json");
    assert_no_secrets("diagnostics", &diagnostics, key);
    let events = serde_json::to_string(&gateway.diagnostic_events()).expect("events json");
    assert_no_secrets("events", &events, key);
}

#[tokio::test]
async fn unauthorized_error_bodies_never_surface() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let catalog = single_provider_catalog(&format!("{}/401-secrets", mock.base_url), None);
    let key = "echoed-auth-key-987654";
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), key);
    let usage = Arc::new(RecordingSink::default());
    let gateway = build_gateway(&temp, &catalog, keys, usage.clone(), |config| {
        config.with_max_attempts(1)
    });
    let (_, error) =
        collect(gateway.stream(request(model_ref("custom", "m")), CancellationToken::new())).await;
    let error = error.expect("auth error");
    assert_eq!(error, GatewayError::Auth);
    assert_no_secrets("display", &error.to_string(), key);
    assert_no_secrets("debug", &format!("{error:?}"), key);
    assert_no_secrets("detailed", &error.detailed_message_vi(), key);
    for record in usage.records() {
        assert_no_secrets(
            "usage.error_detail",
            &record.error_detail.unwrap_or_default(),
            key,
        );
    }
    let diagnostics = serde_json::to_string(&gateway.diagnostics()).expect("diagnostics json");
    assert_no_secrets("diagnostics", &diagnostics, key);
    let events = serde_json::to_string(&gateway.diagnostic_events()).expect("events json");
    assert_no_secrets("events", &events, key);
}

#[tokio::test(start_paused = true)]
async fn diagnostic_events_after_reroute_breaker_and_quarantine_stay_short_and_clean() {
    let failing = start_security_mock(None).await;
    let healthy = start_security_mock(None).await;
    let temp = TempDir::new();
    let key = "events-provider-key-123456";
    let catalog = json!({
        "providers": [
            provider_json("paid", "openai_chat", &format!("{}/503-secrets", failing.base_url), "bearer"),
            provider_json("backup", "openai_chat", &format!("{}/ok", healthy.base_url), "bearer"),
        ],
        "models": [
            model_json("paid", "paid-model", Some(("1", "2"))),
            model_json("backup", "backup-model", Some(("1", "2"))),
        ],
    });
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("paid"), key);
    keys.insert(&ProviderId::from("backup"), key);
    let mut routing = breaker_settings(1, 60);
    routing.fallback_chain = vec![
        model_ref("paid", "paid-model"),
        model_ref("backup", "backup-model"),
    ];
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config.with_max_attempts(1).with_routing(Some(routing))
    });
    let (_, error) = collect(gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    let events = gateway.diagnostic_events();
    assert!(
        events.iter().any(|event| event.kind == "breaker_open"),
        "{events:?}"
    );
    assert!(
        events.iter().any(|event| event.kind == "reroute"),
        "{events:?}"
    );
    for event in &events {
        assert!(
            event.detail.chars().count() <= 120,
            "event detail too long: {event:?}"
        );
    }
    let events_json = serde_json::to_string(&events).expect("events json");
    assert_no_secrets("events", &events_json, key);

    let unauthorized = start_security_mock(None).await;
    let temp2 = TempDir::new();
    let catalog2 = single_provider_catalog(&format!("{}/401-secrets", unauthorized.base_url), None);
    let keys2 = Arc::new(MemoryCredentials::new());
    keys2.insert(&ProviderId::from("custom"), key);
    let gateway2 = build_gateway(
        &temp2,
        &catalog2,
        keys2,
        Arc::new(NoopUsageSink),
        |config| config.with_max_attempts(1),
    );
    let (_, error) =
        collect(gateway2.stream(request(model_ref("custom", "m")), CancellationToken::new())).await;
    assert_eq!(error, Some(GatewayError::Auth));
    let events = gateway2.diagnostic_events();
    assert!(
        events.iter().any(|event| event.kind == "quarantine_open"),
        "{events:?}"
    );
    for event in &events {
        assert!(
            event.detail.chars().count() <= 120,
            "event detail too long: {event:?}"
        );
    }
    let events_json = serde_json::to_string(&events).expect("events json");
    assert_no_secrets("quarantine events", &events_json, key);
}

#[test]
fn gateway_error_display_and_debug_always_redact_secrets() {
    use windagent_redaction::register_secret;
    let secret = "registered-display-canary-123456";
    register_secret(secret);
    let network = GatewayError::Network(format!(
        "connect failed for {secret} Bearer tok-abcdef123 nvapi-abcdef123"
    ));
    for text in [network.to_string(), format!("{network:?}")] {
        assert!(!text.contains(secret), "{text}");
        assert!(!text.contains("tok-abcdef123"), "{text}");
        assert!(!text.contains("nvapi-abcdef123"), "{text}");
    }
    let client = GatewayError::Client {
        status: 400,
        body: format!(
            "echo {secret} sk-live-123456789 nvapi-secret123 AIzaSecret123456 Bearer secret-token"
        ),
    };
    for text in [
        client.to_string(),
        format!("{client:?}"),
        client.detailed_message_vi(),
    ] {
        assert!(!text.contains(secret), "{text}");
        assert!(!text.contains("sk-live-123456789"), "{text}");
        assert!(!text.contains("nvapi-secret123"), "{text}");
        assert!(!text.contains("AIzaSecret123456"), "{text}");
        assert!(!text.contains("secret-token"), "{text}");
    }
}

#[tokio::test]
async fn registered_memory_credentials_never_appear_in_diagnostics_json() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let key = "sk-or-v1-diagnostics-canary-123456";
    let catalog = single_provider_catalog(&format!("{}/ok", mock.base_url), Some(("1", "2")));
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), key);
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config.with_max_attempts(1)
    });
    let (_, error) =
        collect(gateway.stream(request(model_ref("custom", "m")), CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    let diagnostics = serde_json::to_string(&gateway.diagnostics()).expect("diagnostics json");
    assert_no_secrets("diagnostics", &diagnostics, key);
    assert!(!diagnostics.contains(key));
}

// ---------------------------------------------------------------------------
// 4. Budget/ledger admission integrity
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_paid_calls_never_oversubscribe_a_tiny_budget() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let key = "budget-race-key-123456";
    let catalog = single_provider_catalog(&format!("{}/gated", mock.base_url), Some(("1", "2")));
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), key);
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let policy = GatewayPolicy {
        adaptive_pacing: false,
        max_inflight_per_provider: 32,
        ..GatewayPolicy::default()
    };
    // Estimate is 3 input + 128 output tokens at $1/$2 per Mtok = 259 micros;
    // 600 micros admits exactly two in-flight reservations.
    let gateway = Arc::new(build_gateway(
        &temp,
        &catalog,
        keys,
        Arc::new(NoopUsageSink),
        |config| {
            config
                .with_max_attempts(1)
                .with_policy(policy)
                .with_budgets(vec![budget("daily", "0.0006")])
                .with_ledger(Arc::clone(&ledger) as Arc<dyn BudgetLedger>)
        },
    ));
    let period = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    let barrier = Arc::new(Barrier::new(20));
    let mut handles = Vec::new();
    for _ in 0..20 {
        let gateway = Arc::clone(&gateway);
        let barrier = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            let (_, error) = collect(
                gateway.stream(request(model_ref("custom", "m")), CancellationToken::new()),
            )
            .await;
            error
        }));
    }
    let mut observed = (0u64, 0u64);
    for _ in 0..500 {
        let totals = ledger.totals("daily", &period).expect("ledger totals");
        observed = totals;
        if totals == (0, 2 * 259) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        observed,
        (0, 518),
        "two reservations must be held at the gate"
    );
    // A call that asks only after the first two settled would rightly be admitted.
    for _ in 0..1000 {
        if handles.iter().filter(|handle| handle.is_finished()).count() == 18 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    mock.release();
    let mut successes = 0usize;
    let mut denied = 0usize;
    for handle in handles {
        match tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("call timed out")
            .expect("task panicked")
        {
            None => successes += 1,
            Some(GatewayError::BudgetExhausted {
                budget: Some(budget),
            }) if budget.id == "daily" => denied += 1,
            other => panic!("unexpected outcome: {other:?}"),
        }
    }
    assert_eq!(successes, 2);
    assert_eq!(denied, 18);
    let (spent, reserved) = ledger.totals("daily", &period).expect("ledger totals");
    assert_eq!(reserved, 0, "no dangling reservation");
    assert!(spent <= 600, "spent {spent} exceeded the limit");
    assert_eq!(spent, 2 * 13, "only the two admitted calls settled");
}

#[tokio::test]
async fn failover_releases_the_failed_reservation_and_settles_only_success() {
    let failing = start_security_mock(None).await;
    let healthy = start_security_mock(None).await;
    let temp = TempDir::new();
    let key = "failover-budget-key-123456";
    let catalog = json!({
        "providers": [
            provider_json("paid", "openai_chat", &format!("{}/503-secrets", failing.base_url), "bearer"),
            provider_json("backup", "openai_chat", &format!("{}/ok", healthy.base_url), "bearer"),
        ],
        "models": [
            model_json("paid", "paid-model", Some(("1", "2"))),
            model_json("backup", "backup-model", Some(("1", "2"))),
        ],
    });
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("paid"), key);
    keys.insert(&ProviderId::from("backup"), key);
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let mut routing = breaker_settings(5, 60);
    routing.fallback_chain = vec![
        model_ref("paid", "paid-model"),
        model_ref("backup", "backup-model"),
    ];
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config
            .with_max_attempts(1)
            .with_routing(Some(routing))
            .with_budgets(vec![budget("daily", "1")])
            .with_ledger(Arc::clone(&ledger) as Arc<dyn BudgetLedger>)
    });
    let (_, error) = collect(gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(failing.captured().len(), 1);
    assert_eq!(healthy.captured().len(), 1);
    let period = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    let (spent, reserved) = ledger.totals("daily", &period).expect("ledger totals");
    assert_eq!(reserved, 0, "failed reservation must be released");
    assert_eq!(spent, 13, "only the backup call is charged once");
}

#[tokio::test(start_paused = true)]
async fn breaker_open_candidate_holds_no_reservation() {
    let failing = start_security_mock(None).await;
    let temp = TempDir::new();
    let key = "breaker-budget-key-123456";
    let catalog = single_provider_catalog(
        &format!("{}/503-secrets", failing.base_url),
        Some(("1", "2")),
    );
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), key);
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config
            .with_max_attempts(1)
            .with_routing(Some(breaker_settings(1, 60)))
            .with_budgets(vec![budget("daily", "1")])
            .with_ledger(Arc::clone(&ledger) as Arc<dyn BudgetLedger>)
    });
    let period = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    let (_, first) =
        collect(gateway.stream(request(model_ref("custom", "m")), CancellationToken::new())).await;
    assert!(
        matches!(first, Some(GatewayError::Overloaded { .. })),
        "{first:?}"
    );
    assert_eq!(failing.captured().len(), 1);
    let (_, second) =
        collect(gateway.stream(request(model_ref("custom", "m")), CancellationToken::new())).await;
    assert!(
        matches!(second, Some(GatewayError::Overloaded { .. })),
        "{second:?}"
    );
    assert_eq!(
        failing.captured().len(),
        1,
        "open breaker must not send another request"
    );
    let (spent, reserved) = ledger.totals("daily", &period).expect("ledger totals");
    assert_eq!((spent, reserved), (0, 0));
}

#[tokio::test]
async fn cancelled_call_releases_its_reservation() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let key = "cancel-budget-key-123456";
    let catalog = single_provider_catalog(&format!("{}/gated", mock.base_url), Some(("1", "2")));
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), key);
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let policy = GatewayPolicy {
        adaptive_pacing: false,
        ..GatewayPolicy::default()
    };
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config
            .with_max_attempts(1)
            .with_policy(policy)
            .with_budgets(vec![budget("daily", "1")])
            .with_ledger(Arc::clone(&ledger) as Arc<dyn BudgetLedger>)
    });
    let period = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    let cancel = CancellationToken::new();
    let stream = gateway.stream(request(model_ref("custom", "m")), cancel.clone());
    let task = tokio::spawn(async move { collect(stream).await });
    let mut reserved = 0;
    for _ in 0..200 {
        let (_, current) = ledger.totals("daily", &period).expect("ledger totals");
        reserved = current;
        if current == 259 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        reserved, 259,
        "call should hold one reservation while gated"
    );
    cancel.cancel();
    let (_, error) = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("cancel timed out")
        .expect("task panicked");
    assert_eq!(error, Some(GatewayError::Cancelled));
    let (spent, reserved) = ledger.totals("daily", &period).expect("ledger totals");
    assert_eq!((spent, reserved), (0, 0));
    mock.release();
}

#[test]
fn price_parsing_and_estimation_reject_garbage_and_never_panic() {
    assert_eq!(parse_usd_micros("-1"), None);
    assert_eq!(parse_usd_micros("+1"), None);
    assert_eq!(parse_usd_micros("abc"), None);
    assert_eq!(parse_usd_micros("1.2.3"), None);
    assert_eq!(parse_usd_micros("99999999999999999999999999"), None);
    assert_eq!(usd_per_token_to_micros_per_mtok("-1"), None);
    assert_eq!(usd_per_token_to_micros_per_mtok("nan"), None);
    assert_eq!(usd_per_token_to_micros_per_mtok("1e100000"), None);
    assert_eq!(
        usd_per_token_to_micros_per_mtok("1e999999999999999999999"),
        None
    );
    let huge = Price {
        input_micros_per_mtok: u64::MAX,
        output_micros_per_mtok: u64::MAX,
    };
    assert_eq!(huge.estimate_micros(u64::MAX, u64::MAX), u64::MAX);
    assert_eq!(
        huge.cost_micros(u64::from(u32::MAX), u64::from(u32::MAX)),
        u64::MAX
    );
    let table = PriceTable::from_json(
        r#"[{"provider_id":"p","model_id":"m","input_usd_per_mtok":"-1","output_usd_per_mtok":"5"}]"#,
    )
    .expect("valid json array");
    assert!(table.get("p", "m").is_none());
}

#[tokio::test]
async fn extreme_max_output_tokens_with_huge_price_is_denied_cleanly() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let key = "extreme-price-key-123456";
    let catalog = single_provider_catalog(
        &format!("{}/ok", mock.base_url),
        Some(("18446744073", "18446744073")),
    );
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("custom"), key);
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config
            .with_max_attempts(1)
            .with_budgets(vec![budget("daily", "1")])
    });
    let mut extreme = request(model_ref("custom", "m"));
    extreme.max_output_tokens = Some(u32::MAX);
    let (_, error) = collect(gateway.stream(extreme, CancellationToken::new())).await;
    assert!(
        matches!(
            error,
            Some(GatewayError::BudgetExhausted {
                budget: Some(ref budget)
            }) if budget.id == "daily"
        ),
        "{error:?}"
    );
    assert!(
        mock.captured().is_empty(),
        "over-budget extreme estimate must not reach the provider"
    );
}

// ---------------------------------------------------------------------------
// 5. Provider auth headers and codex isolation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn provider_auth_headers_follow_auth_kind_and_keep_keys_out_of_urls() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let catalog = json!({
        "providers": [
            provider_json("bearer-prov", "openai_chat", &format!("{}/ok", mock.base_url), "bearer"),
            provider_json("anthropic-prov", "anthropic_messages", &format!("{}/okmsg", mock.base_url), "x-api-key"),
            provider_json("none-prov", "openai_chat", &format!("{}/ok", mock.base_url), "none"),
        ],
        "models": [
            model_json("bearer-prov", "m", None),
            model_json("anthropic-prov", "m", None),
            model_json("none-prov", "m", None),
        ],
    });
    let bearer_key = "bearer-key-123456";
    let anthropic_key = "anthropic-key-654321";
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("bearer-prov"), bearer_key);
    keys.insert(&ProviderId::from("anthropic-prov"), anthropic_key);
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config.with_max_attempts(1)
    });

    for provider in ["bearer-prov", "anthropic-prov", "none-prov"] {
        let (_, error) =
            collect(gateway.stream(request(model_ref(provider, "m")), CancellationToken::new()))
                .await;
        assert!(error.is_none(), "{provider}: {error:?}");
    }
    let captured = mock.captured();
    assert_eq!(captured.len(), 3);

    let bearer = &captured[0];
    assert_eq!(bearer.method, "POST");
    assert_eq!(bearer.path, "/ok/chat/completions");
    assert_eq!(bearer.query, None);
    assert_eq!(
        bearer.headers.get("authorization").map(String::as_str),
        Some("Bearer bearer-key-123456")
    );
    assert!(!bearer.headers.contains_key("x-api-key"));
    assert!(!bearer.path.contains(bearer_key));
    assert!(
        !bearer
            .query
            .as_deref()
            .unwrap_or_default()
            .contains(bearer_key)
    );

    let anthropic = &captured[1];
    assert_eq!(anthropic.path, "/okmsg/v1/messages");
    assert_eq!(anthropic.query, None);
    assert_eq!(
        anthropic.headers.get("x-api-key").map(String::as_str),
        Some(anthropic_key)
    );
    assert!(!anthropic.headers.contains_key("authorization"));
    assert!(!anthropic.path.contains(anthropic_key));
    assert!(
        !anthropic
            .query
            .as_deref()
            .unwrap_or_default()
            .contains(anthropic_key)
    );

    let none = &captured[2];
    assert_eq!(none.path, "/ok/chat/completions");
    assert_eq!(none.query, None);
    assert!(
        none.headers.is_empty(),
        "auth=none sent headers: {:?}",
        none.headers
    );
}

#[tokio::test]
async fn codex_is_never_selected_by_derived_or_auto_failover() {
    let mock = start_security_mock(None).await;
    let temp = TempDir::new();
    let catalog = json!({
        "providers": [
            provider_json("paid", "openai_chat", &format!("{}/503-secrets", mock.base_url), "bearer"),
            provider_json("free", "openai_chat", &format!("{}/ok", mock.base_url), "bearer"),
        ],
        "models": [
            model_json("paid", "paid-model", Some(("1", "2"))),
            model_json("free", "free-model:free", None),
            model_json("codex", "codex-model", None),
        ],
    });
    let key = "codex-isolation-key-123456";
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("paid"), key);
    keys.insert(&ProviderId::from("free"), key);
    let gateway = build_gateway(&temp, &catalog, keys, Arc::new(NoopUsageSink), |config| {
        config.with_max_attempts(1)
    });
    let (events, error) = collect(gateway.stream(
        request(model_ref("paid", "paid-model")),
        CancellationToken::new(),
    ))
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(
        events.iter().any(|event| matches!(
            event,
            windagent_gateway::ModelEvent::Rerouted { to, .. }
                if to.provider_id.as_str() == "free"
        )),
        "{events:?}"
    );
    let captured = mock.captured();
    assert_eq!(captured.len(), 2, "{captured:?}");
    assert!(
        captured
            .iter()
            .all(|request| request.path.contains("/chat/completions"))
    );
    assert!(
        captured
            .iter()
            .all(|request| request.body.contains("\"model\":\"paid-model\"")
                || request.body.contains("\"model\":\"free-model:free\""))
    );

    // Auto tiers listing a codex model must skip it and pick the free model.
    let temp2 = TempDir::new();
    let mock2 = start_security_mock(None).await;
    let catalog2 = json!({
        "providers": [
            provider_json("free", "openai_chat", &format!("{}/ok", mock2.base_url), "bearer"),
        ],
        "models": [
            model_json("free", "free-model:free", None),
            model_json("codex", "codex-model", None),
        ],
    });
    let keys2 = Arc::new(MemoryCredentials::new());
    keys2.insert(&ProviderId::from("free"), key);
    let auto_settings = AutoModelSettings {
        classifier: None,
        deadline_ms: SafeU64::new(200),
        tiers: ModelTiers {
            light: vec![model_ref("codex", "codex-model")],
            standard: vec![model_ref("free", "free-model:free")],
            strong: Vec::new(),
        },
    };
    let gateway2 = build_gateway(
        &temp2,
        &catalog2,
        keys2,
        Arc::new(NoopUsageSink),
        |config| config.with_auto_model(Some(auto_settings)),
    );
    let resolved = gateway2
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "hello".to_string(),
            context_summary: String::new(),
            has_tools: false,
            estimated_tokens: 100,
        })
        .await
        .expect("auto resolution");
    assert_eq!(resolved.chosen, model_ref("free", "free-model:free"));
    let (_, error) =
        collect(gateway2.stream(request(ModelRef::auto()), CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    let captured2 = mock2.captured();
    assert_eq!(captured2.len(), 1);
    assert_eq!(captured2[0].path, "/ok/chat/completions");
    assert!(
        captured2[0].body.contains("\"model\":\"free-model:free\""),
        "{}",
        captured2[0].body
    );
}
