//! Race/đồng thời (P6): half-open quarantine/breaker, budget và counters.
//! Mock cục bộ 127.0.0.1, không gọi mạng ngoài.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use common::TempDir;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{Barrier, Semaphore};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    BudgetLedger, Gateway, GatewayConfig, GatewayError, GatewayPolicy, MemoryBudgetLedger,
    MemoryCredentials, Message, ModelEvent, ModelRequest, NoopUsageSink, Part, Role, ToolChoice,
};
use windagent_gateway_api::{BreakerSettings, Budget, BudgetPeriod, BudgetScope, RoutingSettings};
use windagent_types::{CallId, ModelId, ModelRef, ProviderId, SafeU64};

// ---------------------------------------------------------------------------
// Mock provider with named scenarios and an inspectable gate
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RaceMock {
    counts: Arc<Mutex<HashMap<String, usize>>>,
    gate: Arc<tokio::sync::watch::Sender<bool>>,
}

impl RaceMock {
    fn new() -> Self {
        let (gate, _) = tokio::sync::watch::channel(false);
        Self {
            counts: Arc::new(Mutex::new(HashMap::new())),
            gate: Arc::new(gate),
        }
    }

    fn bump(&self, scenario: &str) -> usize {
        let mut counts = self
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = counts.entry(scenario.to_string()).or_insert(0);
        let previous = *entry;
        *entry = previous + 1;
        previous
    }

    fn count(&self, scenario: &str) -> usize {
        self.counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(scenario)
            .copied()
            .unwrap_or(0)
    }

    fn release(&self) {
        let _ = self.gate.send(true);
    }

    async fn wait_released(&self) {
        let mut receiver = self.gate.subscribe();
        if *receiver.borrow() {
            return;
        }
        let _ = receiver.wait_for(|released| *released).await;
    }
}

struct Server {
    base_url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_mock(mock: RaceMock) -> Server {
    let app = Router::new()
        .route("/m/{scenario}/chat/completions", post(chat))
        .with_state(mock);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let address = listener.local_addr().expect("mock address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Server {
        base_url: format!("http://{address}"),
        task,
    }
}

fn sse(value: &Value) -> String {
    format!("data: {value}\r\n\r\n")
}

fn sse_text(model: &str) -> Response {
    let payload = [
        sse(&json!({
            "id": "race",
            "model": model,
            "choices": [{"index": 0, "delta": {"content": "Xin chào, "}, "finish_reason": null}]
        })),
        sse(&json!({
            "choices": [{"index": 0, "delta": {"content": "đây là câu trả lời"}, "finish_reason": null}]
        })),
        sse(&json!({
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })),
        sse(&json!({
            "choices": [],
            "usage": {"prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8}
        })),
        "data: [DONE]\r\n\r\n".to_string(),
    ]
    .concat();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(payload))
        .expect("sse response")
}

fn json_error(status: u16, body: &'static str) -> Response {
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("error response")
}

async fn chat(Path(scenario): Path<String>, State(mock): State<RaceMock>, body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let previous = mock.bump(&scenario);
    match scenario.as_str() {
        "auth-gated" => {
            if previous == 0 {
                return json_error(401, r#"{"error":{"message":"mock 401"}}"#);
            }
            mock.wait_released().await;
            sse_text(&model)
        }
        "timeout-then-gated" => {
            if previous < 3 {
                tokio::time::sleep(Duration::from_millis(300)).await;
                sse_text(&model)
            } else {
                mock.wait_released().await;
                sse_text(&model)
            }
        }
        "budget" => {
            tokio::time::sleep(Duration::from_millis(20)).await;
            sse_text(&model)
        }
        "ok" => sse_text(&model),
        "503" => json_error(503, r#"{"error":{"message":"mock 503"}}"#),
        _ => json_error(404, r#"{"error":{"message":"unknown scenario"}}"#),
    }
}

// ---------------------------------------------------------------------------
// Gateway helpers
// ---------------------------------------------------------------------------

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn routing(breaker_failures: u64, cooldown_s: u64) -> RoutingSettings {
    RoutingSettings {
        free_first: true,
        fallback_chain: Vec::new(),
        breaker: BreakerSettings {
            failures: SafeU64::new(breaker_failures),
            window_s: SafeU64::new(60),
            cooldown_s: SafeU64::new(cooldown_s),
        },
        policy: None,
    }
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

fn gateway_with(
    catalog: &Value,
    keys: &[(&str, &str)],
    configure: impl FnOnce(GatewayConfig) -> GatewayConfig,
) -> (Arc<Gateway>, TempDir) {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().expect("catalog parent")).expect("catalog dir");
    std::fs::write(&path, catalog.to_string()).expect("catalog");
    let credentials = Arc::new(MemoryCredentials::new());
    for (provider, key) in keys {
        credentials.insert(&ProviderId::from(*provider), key);
    }
    let gateway = Gateway::new(
        configure(GatewayConfig::new(path, windagent_types::Profile::Dev)),
        credentials,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    (Arc::new(gateway), temp)
}

fn request(model: ModelRef, call_id: &str) -> ModelRequest {
    ModelRequest {
        call_id: CallId::new(call_id),
        model,
        system: "You are terse.".to_string(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("hello".to_string())],
        }],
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

struct Outcome {
    error: Option<GatewayError>,
    text: String,
}

async fn call_once(gateway: &Gateway, model: ModelRef, call_id: &str) -> Outcome {
    let future = async {
        let mut stream =
            Box::pin(gateway.stream(request(model, call_id), CancellationToken::new()));
        let mut text = String::new();
        let mut error = None;
        while let Some(item) = stream.next().await {
            match item {
                Ok(ModelEvent::TextDelta(delta)) => text.push_str(&delta),
                Ok(_) => {}
                Err(item_error) => {
                    error = Some(item_error);
                    break;
                }
            }
        }
        Outcome { error, text }
    };
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .unwrap_or_else(|_| panic!("cuộc gọi {call_id} bị treo"))
}

async fn wait_for_counts(mock: &RaceMock, primary: usize, backup: usize) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if (mock.count("auth-gated") >= primary || mock.count("timeout-then-gated") >= primary)
            && mock.count("ok") >= backup
        {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn free_catalog(primary_scenario: &str, backup_scenario: &str) -> Value {
    json!({
        "providers": [
            {
                "id": "primary",
                "name": "Primary",
                "protocol": "openai_chat",
                "base_url": primary_scenario,
                "auth": "bearer"
            },
            {
                "id": "backup",
                "name": "Backup",
                "protocol": "openai_chat",
                "base_url": backup_scenario,
                "auth": "bearer"
            }
        ],
        "models": [
            {
                "provider_id": "primary",
                "model_id": "primary-model:free",
                "display_name": "Primary free",
                "context_window": 100_000,
                "supports_tools": true
            },
            {
                "provider_id": "backup",
                "model_id": "backup-model:free",
                "display_name": "Backup free",
                "context_window": 100_000,
                "supports_tools": true
            }
        ]
    })
}

fn paid_catalog(primary_scenario: &str, backup_scenario: Option<&str>) -> Value {
    let mut providers = vec![json!({
        "id": "primary",
        "name": "Primary",
        "protocol": "openai_chat",
        "base_url": primary_scenario,
        "auth": "bearer"
    })];
    let mut models = vec![json!({
        "provider_id": "primary",
        "model_id": "primary-model",
        "display_name": "Primary paid",
        "context_window": 100_000,
        "supports_tools": true,
        "price": {"input_usd_per_mtok": "1", "output_usd_per_mtok": "2"}
    })];
    if let Some(backup_scenario) = backup_scenario {
        providers.push(json!({
            "id": "backup",
            "name": "Backup",
            "protocol": "openai_chat",
            "base_url": backup_scenario,
            "auth": "bearer"
        }));
        models.push(json!({
            "provider_id": "backup",
            "model_id": "backup-model",
            "display_name": "Backup paid",
            "context_window": 100_000,
            "supports_tools": true,
            "price": {"input_usd_per_mtok": "1", "output_usd_per_mtok": "2"}
        }));
    }
    json!({"providers": providers, "models": models})
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn provider_quarantine_half_open_allows_exactly_one_probe() {
    let mock = RaceMock::new();
    let server = start_mock(mock.clone()).await;
    let catalog = free_catalog(
        &format!("{}/m/auth-gated", server.base_url),
        &format!("{}/m/ok", server.base_url),
    );
    let policy = GatewayPolicy {
        adaptive_pacing: false,
        max_inflight_per_provider: 16,
        auth_quarantine_cooldown: Duration::from_millis(1),
        all_blocked_wait: Duration::ZERO,
        ..GatewayPolicy::default()
    };
    let (gateway, _temp) = gateway_with(
        &catalog,
        &[("primary", "key"), ("backup", "key")],
        |config| {
            config
                .with_idle_timeout(Duration::from_secs(2))
                .with_max_attempts(1)
                .with_routing(Some(routing(5, 1)))
                .with_policy(policy)
        },
    );
    let primary = model_ref("primary", "primary-model:free");

    let trigger = call_once(&gateway, primary.clone(), "quarantine-trigger").await;
    assert!(trigger.error.is_none(), "{:?}", trigger.error);
    assert_eq!(mock.count("auth-gated"), 1);
    assert_eq!(mock.count("ok"), 1);
    let diagnostics = gateway.diagnostics();
    assert!(
        diagnostics
            .providers
            .iter()
            .any(|entry| entry.provider_id == "primary" && entry.quarantined),
        "{:?}",
        diagnostics.providers
    );

    tokio::time::sleep(Duration::from_millis(1200)).await;

    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for index in 0..8 {
        let gateway = Arc::clone(&gateway);
        let barrier = Arc::clone(&barrier);
        let primary = primary.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            call_once(&gateway, primary, &format!("quarantine-race-{index}")).await
        }));
    }
    assert!(
        wait_for_counts(&mock, 2, 8).await,
        "race chưa ổn định: auth-gated={} ok={}",
        mock.count("auth-gated"),
        mock.count("ok")
    );
    assert_eq!(
        mock.count("auth-gated"),
        2,
        "chỉ đúng một probe được gọi provider khi half-open"
    );
    assert_eq!(mock.count("ok"), 8, "bảy task còn lại phải đi backup");
    mock.release();
    for (index, handle) in handles.into_iter().enumerate() {
        let outcome = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("race task timed out")
            .expect("race task panicked");
        assert!(outcome.error.is_none(), "task {index}: {:?}", outcome.error);
        assert!(!outcome.text.is_empty());
    }
    assert_eq!(mock.count("auth-gated"), 2);
    assert_eq!(mock.count("ok"), 8);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn model_breaker_half_open_allows_exactly_one_probe() {
    let mock = RaceMock::new();
    let server = start_mock(mock.clone()).await;
    let catalog = free_catalog(
        &format!("{}/m/timeout-then-gated", server.base_url),
        &format!("{}/m/ok", server.base_url),
    );
    let policy = GatewayPolicy {
        adaptive_pacing: false,
        max_inflight_per_provider: 16,
        all_blocked_wait: Duration::ZERO,
        ..GatewayPolicy::default()
    };
    let (gateway, _temp) = gateway_with(
        &catalog,
        &[("primary", "key"), ("backup", "key")],
        |config| {
            config
                .with_idle_timeout(Duration::from_millis(50))
                .with_max_attempts(1)
                .with_routing(Some(routing(5, 1)))
                .with_policy(policy)
        },
    );
    let primary = model_ref("primary", "primary-model:free");

    for index in 0..3 {
        let outcome = call_once(&gateway, primary.clone(), &format!("timeout-{index}")).await;
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(!outcome.text.is_empty());
    }
    assert_eq!(mock.count("timeout-then-gated"), 3);
    assert_eq!(mock.count("ok"), 3);
    let diagnostics = gateway.diagnostics();
    let breaker = diagnostics
        .models
        .iter()
        .find(|entry| entry.provider_id == "primary" && entry.model_id == "primary-model:free")
        .expect("model breaker phải mở sau 3 timeout");
    assert_eq!(breaker.state, "open");
    assert!(
        diagnostics
            .providers
            .iter()
            .all(|entry| entry.provider_id != "primary" || !entry.quarantined),
        "provider breaker không được mở chỉ vì 3 timeout"
    );

    tokio::time::sleep(Duration::from_millis(1200)).await;

    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for index in 0..8 {
        let gateway = Arc::clone(&gateway);
        let barrier = Arc::clone(&barrier);
        let primary = primary.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            call_once(&gateway, primary, &format!("breaker-race-{index}")).await
        }));
    }
    assert!(
        wait_for_counts(&mock, 4, 10).await,
        "race chưa ổn định: timeout-then-gated={} ok={}",
        mock.count("timeout-then-gated"),
        mock.count("ok")
    );
    assert_eq!(
        mock.count("timeout-then-gated"),
        4,
        "chỉ đúng một probe model breaker được gọi provider"
    );
    assert_eq!(mock.count("ok"), 10, "bảy task còn lại phải đi backup");
    mock.release();
    for (index, handle) in handles.into_iter().enumerate() {
        let outcome = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("race task timed out")
            .expect("race task panicked");
        assert!(outcome.error.is_none(), "task {index}: {:?}", outcome.error);
        assert!(!outcome.text.is_empty());
    }
    assert_eq!(mock.count("timeout-then-gated"), 4);
    assert_eq!(mock.count("ok"), 10);
    let after = gateway.diagnostics();
    assert!(
        after.models.iter().all(|entry| {
            !(entry.provider_id == "primary"
                && entry.model_id == "primary-model:free"
                && entry.state == "open")
        }),
        "probe thành công phải đóng model breaker: {:?}",
        after.models
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_budget_admission_never_overspends_and_leaves_no_reservation() {
    let mock = RaceMock::new();
    let server = start_mock(mock.clone()).await;
    let catalog = paid_catalog(&format!("{}/m/budget", server.base_url), None);
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let policy = GatewayPolicy {
        adaptive_pacing: false,
        max_inflight_per_provider: 32,
        all_blocked_wait: Duration::ZERO,
        ..GatewayPolicy::default()
    };
    let budget_ledger = Arc::clone(&ledger) as Arc<dyn BudgetLedger>;
    let (gateway, _temp) = gateway_with(&catalog, &[("primary", "key")], |config| {
        config
            .with_idle_timeout(Duration::from_secs(2))
            .with_max_attempts(1)
            .with_policy(policy)
            .with_budgets(vec![budget("daily", "0.0006")])
            .with_ledger(budget_ledger)
    });
    let primary = model_ref("primary", "primary-model");

    let barrier = Arc::new(Barrier::new(30));
    let mut handles = Vec::new();
    for index in 0..30 {
        let gateway = Arc::clone(&gateway);
        let barrier = Arc::clone(&barrier);
        let primary = primary.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            call_once(&gateway, primary, &format!("budget-race-{index}")).await
        }));
    }
    let mut successes = 0usize;
    let mut denied = 0usize;
    for handle in handles {
        let outcome = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("budget task timed out")
            .expect("budget task panicked");
        match outcome.error {
            None => {
                assert!(!outcome.text.is_empty());
                successes += 1;
            }
            Some(GatewayError::BudgetExhausted {
                budget: Some(budget),
            }) if budget.id == "daily" => denied += 1,
            other => panic!("outcome bất ngờ: {other:?}"),
        }
    }
    assert_eq!(successes + denied, 30);
    assert!(successes >= 1, "phải có ít nhất một call được nhận");
    assert!(
        successes <= 27,
        "không thể vượt trần 27 call paid: {successes}"
    );
    assert!(denied >= 3, "budget nhỏ phải từ chối ít nhất 3 call");
    assert_eq!(mock.count("budget"), successes);
    let period = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    let (spent, reserved) = ledger.totals("daily", &period).expect("ledger totals");
    assert_eq!(reserved, 0, "không được rò reservation sau khi xong");
    assert_eq!(spent, successes as u64 * 13);
    assert!(spent <= 600, "spent {spent} vượt limit 600 micro-USD");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_diagnostics_counters_match_calls_and_attempts() {
    let mock = RaceMock::new();
    let server = start_mock(mock.clone()).await;
    let catalog = json!({
        "providers": [
            {
                "id": "ok",
                "name": "Ok",
                "protocol": "openai_chat",
                "base_url": format!("{}/m/ok", server.base_url),
                "auth": "bearer"
            },
            {
                "id": "fail",
                "name": "Fail",
                "protocol": "openai_chat",
                "base_url": format!("{}/m/503", server.base_url),
                "auth": "bearer"
            }
        ],
        "models": [
            {
                "provider_id": "ok",
                "model_id": "ok-model",
                "display_name": "Ok paid",
                "context_window": 100_000,
                "supports_tools": true,
                "price": {"input_usd_per_mtok": "1", "output_usd_per_mtok": "2"}
            },
            {
                "provider_id": "fail",
                "model_id": "fail-model",
                "display_name": "Fail paid",
                "context_window": 100_000,
                "supports_tools": true,
                "price": {"input_usd_per_mtok": "1", "output_usd_per_mtok": "2"}
            }
        ]
    });
    let policy = GatewayPolicy {
        adaptive_pacing: false,
        max_inflight_per_provider: 16,
        all_blocked_wait: Duration::ZERO,
        ..GatewayPolicy::default()
    };
    let (gateway, _temp) = gateway_with(&catalog, &[("ok", "key"), ("fail", "key")], |config| {
        config
            .with_idle_timeout(Duration::from_secs(2))
            .with_max_attempts(1)
            .with_routing(Some(routing(1000, 60)))
            .with_policy(policy)
    });
    let semaphore = Arc::new(Semaphore::new(8));
    let mut handles = Vec::new();
    for index in 0..100 {
        let gateway = Arc::clone(&gateway);
        let semaphore = Arc::clone(&semaphore);
        let model = if index % 2 == 0 {
            model_ref("ok", "ok-model")
        } else {
            model_ref("fail", "fail-model")
        };
        handles.push(tokio::spawn(async move {
            let _slot = semaphore.acquire_owned().await.expect("slot");
            let outcome = call_once(&gateway, model, &format!("diag-race-{index}")).await;
            outcome.error
        }));
    }
    let mut ok = 0usize;
    let mut err = 0usize;
    for handle in handles {
        let error = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("diag task timed out")
            .expect("diag task panicked");
        if error.is_none() {
            ok += 1;
        } else {
            err += 1;
        }
    }
    assert_eq!(ok, 50, "50 call thành công xen kẽ");
    assert_eq!(err, 50, "50 call lỗi xen kẽ");
    assert_eq!(mock.count("ok"), 50);
    assert_eq!(mock.count("503"), 50);

    let diagnostics = gateway.diagnostics();
    assert_eq!(diagnostics.counters.calls_total, 100);
    assert_eq!(diagnostics.counters.calls_ok, 50);
    assert_eq!(diagnostics.counters.calls_error, 50);
    assert_eq!(
        diagnostics.counters.calls_total,
        diagnostics.counters.calls_ok + diagnostics.counters.calls_error
    );
    assert!(
        diagnostics.counters.attempts_total >= diagnostics.counters.calls_total,
        "attempts_total {} < calls_total {}",
        diagnostics.counters.attempts_total,
        diagnostics.counters.calls_total
    );
    // Snapshot vẫn đọc/serialize được sau khi tất cả task xong.
    let again = gateway.diagnostics();
    assert_eq!(again.counters, diagnostics.counters);
    let encoded = serde_json::to_string(&again).expect("serialize diagnostics");
    assert!(encoded.contains("\"calls_total\":100"));
}
