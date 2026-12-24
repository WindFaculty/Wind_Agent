//! Chaos matrix seeded (P6): nhiều provider free, mock lỗi/malformed, kiểm bất
//! biến của gateway thật. Không gọi mạng ngoài, không mở GUI.

mod common;

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use common::{RecordingSink, TempDir};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    BudgetLedger, Gateway, GatewayConfig, GatewayError, GatewayPolicy, MemoryBudgetLedger,
    MemoryCredentials, Message, ModelEvent, ModelRequest, Part, RerouteCause, Role, ToolChoice,
    ToolKindIr, ToolSpec,
};
use windagent_gateway_api::{BreakerSettings, Budget, BudgetPeriod, BudgetScope, RoutingSettings};
use windagent_types::{CallId, ModelId, ModelRef, ProviderId, SafeU64};

const PROVIDERS: [&str; 4] = ["chaos-a", "chaos-b", "chaos-c", "chaos-d"];
const MAX_ATTEMPTS_PER_CALL: usize = 14;

// ---------------------------------------------------------------------------
// Seeded RNG (xorshift64, no extra dependency)
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn shuffle<T>(&mut self, values: &mut [T]) {
        for index in (1..values.len()).rev() {
            let swap = self.below(index + 1);
            values.swap(index, swap);
        }
    }
}

// ---------------------------------------------------------------------------
// Mock behaviors
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    Text,
    RateLimit5,
    RateLimit60,
    Overloaded503,
    WrappedDegraded400,
    NeedsTools400,
    EmptySse,
    FinishNoContent,
    Html,
    JsonError,
    ToolsOnly,
    SlowCut,
    DelayedText,
}

const ALL_SCENARIOS: [Scenario; 13] = [
    Scenario::Text,
    Scenario::RateLimit5,
    Scenario::RateLimit60,
    Scenario::Overloaded503,
    Scenario::WrappedDegraded400,
    Scenario::NeedsTools400,
    Scenario::EmptySse,
    Scenario::FinishNoContent,
    Scenario::Html,
    Scenario::JsonError,
    Scenario::ToolsOnly,
    Scenario::SlowCut,
    Scenario::DelayedText,
];

const SCENARIO_WEIGHTS: [(Scenario, u64); 13] = [
    (Scenario::Text, 4),
    (Scenario::RateLimit5, 2),
    (Scenario::RateLimit60, 1),
    (Scenario::Overloaded503, 2),
    (Scenario::WrappedDegraded400, 2),
    (Scenario::NeedsTools400, 1),
    (Scenario::EmptySse, 1),
    (Scenario::FinishNoContent, 1),
    (Scenario::Html, 1),
    (Scenario::JsonError, 1),
    (Scenario::ToolsOnly, 2),
    (Scenario::SlowCut, 1),
    (Scenario::DelayedText, 2),
];

fn weighted_pick(rng: &mut Rng) -> Scenario {
    let total: u64 = SCENARIO_WEIGHTS.iter().map(|(_, weight)| *weight).sum();
    let mut pick = rng.next() % total;
    for (scenario, weight) in SCENARIO_WEIGHTS {
        if pick < weight {
            return scenario;
        }
        pick -= weight;
    }
    Scenario::Text
}

fn model_id(provider: &str, index: usize) -> String {
    let letter = provider.strip_prefix("chaos-").unwrap_or(provider);
    format!("{letter}-m{index}:free")
}

fn model_supports_tools(model: &str) -> bool {
    !model.contains("-m2:")
}

/// Mỗi provider có 4 model free. Gán lịch cố định cho `A/m0` (503) và
/// `B/m0` (text) để lượt chain cấu hình tay luôn có kịch bản rõ ràng; 14 slot
/// còn lại nhận 11 kịch bản còn lại + 3 lựa chọn theo trọng số seeded, trộn
/// bằng seeded RNG.
fn assign_behaviors(seed: u64) -> HashMap<String, Scenario> {
    let mut rng = Rng::new(seed);
    let mut pool: Vec<Scenario> = ALL_SCENARIOS.to_vec();
    let position = pool
        .iter()
        .position(|scenario| *scenario == Scenario::Overloaded503)
        .expect("503 scenario");
    pool.swap_remove(position);
    let position = pool
        .iter()
        .position(|scenario| *scenario == Scenario::Text)
        .expect("text scenario");
    pool.swap_remove(position);
    for _ in 0..3 {
        let pick = weighted_pick(&mut rng);
        pool.push(pick);
    }
    rng.shuffle(&mut pool);
    let mut remaining = pool.into_iter();
    let mut map = HashMap::new();
    map.insert(model_id("chaos-a", 0), Scenario::Overloaded503);
    map.insert(model_id("chaos-b", 0), Scenario::Text);
    for provider in PROVIDERS {
        for index in 0..4 {
            let id = model_id(provider, index);
            if map.contains_key(&id) {
                continue;
            }
            map.insert(id, remaining.next().expect("behavior slot"));
        }
    }
    assert!(remaining.next().is_none(), "all 16 slots assigned");
    map
}

#[derive(Clone)]
struct FreeMock {
    behaviors: Arc<HashMap<String, Scenario>>,
    observed: Arc<Mutex<Vec<ObservedCall>>>,
}

#[derive(Clone, Debug)]
struct ObservedCall {
    provider: String,
    model: String,
    has_tools: bool,
}

#[derive(Clone, Default)]
struct PaidMockState {
    paid: Arc<AtomicUsize>,
    codex: Arc<AtomicUsize>,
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

async fn spawn_router(app: Router) -> Server {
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

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn sse_response(payload: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(payload))
        .expect("sse response")
}

fn ok_text_sse() -> String {
    [
        sse(&json!({
            "id": "chatcmpl-chaos",
            "model": "chaos",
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
    .concat()
}

fn tools_only_sse() -> String {
    [
        sse(&json!({
            "id": "chatcmpl-tools",
            "model": "chaos",
            "choices": [{"index": 0, "delta": {"tool_calls": [{
                "index": 0, "id": "call_chaos", "type": "function",
                "function": {"name": "read_file", "arguments": "{\"path\":\"a"}
            }]}, "finish_reason": null}]
        })),
        sse(&json!({
            "choices": [{"index": 0, "delta": {"tool_calls": [{
                "index": 0, "function": {"arguments": ".txt\"}"}
            }]}, "finish_reason": null}]
        })),
        sse(&json!({
            "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
        })),
        "data: [DONE]\r\n\r\n".to_string(),
    ]
    .concat()
}

fn error_response(code: u16, body: &'static str) -> Response {
    Response::builder()
        .status(status(code))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("error response")
}

fn rate_limited(seconds: u32) -> Response {
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(header::RETRY_AFTER, seconds.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{\"error\":{\"message\":\"slow down\"}}"))
        .expect("rate limited")
}

fn slow_cut_response() -> Response {
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(4);
    tokio::spawn(async move {
        let first = sse(&json!({
            "choices": [{"index": 0, "delta": {"content": "cắt "}, "finish_reason": null}]
        }));
        if sender.send(Ok(Bytes::from(first))).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        let broken = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"dở";
        let _ = sender.send(Ok(Bytes::from(broken))).await;
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(futures_util::stream::poll_fn(
            move |context| receiver.poll_recv(context),
        )))
        .expect("slow cut response")
}

async fn scenario_response(scenario: Scenario) -> Response {
    match scenario {
        Scenario::Text => sse_response(ok_text_sse()),
        Scenario::RateLimit5 => rate_limited(5),
        Scenario::RateLimit60 => rate_limited(60),
        Scenario::Overloaded503 => error_response(503, r#"{"error":{"message":"mock 503"}}"#),
        Scenario::WrappedDegraded400 => error_response(
            400,
            r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"status\":400,\"title\":\"Bad Request\",\"detail\":\"Function id 'x': DEGRADED function cannot be invoked\"}","provider_name":"NVIDIA"}}}"#,
        ),
        Scenario::NeedsTools400 => error_response(
            400,
            r#"{"error":{"message":"The toolcall model requires a non-empty 'tools' array"}}"#,
        ),
        Scenario::EmptySse => sse_response("data: [DONE]\r\n\r\n".to_string()),
        Scenario::FinishNoContent => sse_response(format!(
            "{}data: [DONE]\r\n\r\n",
            sse(&json!({
                "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
            }))
        )),
        Scenario::Html => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html")
            .body(Body::from("<html><body>upstream error</body></html>"))
            .expect("html response"),
        Scenario::JsonError => sse_response(format!(
            "{}data: [DONE]\r\n\r\n",
            sse(&json!({"error": {"code": 502, "message": "Provider returned error"}}))
        )),
        Scenario::ToolsOnly => sse_response(tools_only_sse()),
        Scenario::SlowCut => slow_cut_response(),
        Scenario::DelayedText => {
            tokio::time::sleep(Duration::from_millis(250)).await;
            sse_response(ok_text_sse())
        }
    }
}

async fn free_chat(
    Path(provider): Path<String>,
    State(mock): State<FreeMock>,
    body: Bytes,
) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let has_tools = value
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    mock.observed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(ObservedCall {
            provider,
            model: model.clone(),
            has_tools,
        });
    let scenario = mock
        .behaviors
        .get(&model)
        .copied()
        .unwrap_or(Scenario::Text);
    scenario_response(scenario).await
}

async fn paid_chat(State(state): State<PaidMockState>) -> Response {
    state.paid.fetch_add(1, Ordering::SeqCst);
    sse_response(ok_text_sse())
}

async fn codex_chat(State(state): State<PaidMockState>) -> Response {
    state.codex.fetch_add(1, Ordering::SeqCst);
    sse_response(ok_text_sse())
}

// ---------------------------------------------------------------------------
// Gateway fixture
// ---------------------------------------------------------------------------

struct ChaosEnv {
    gateway: Arc<Gateway>,
    sink: Arc<RecordingSink>,
    ledger: Arc<MemoryBudgetLedger>,
    observed: Arc<Mutex<Vec<ObservedCall>>>,
    paid: Arc<AtomicUsize>,
    codex: Arc<AtomicUsize>,
    _free: Server,
    _paid: Server,
    _temp: TempDir,
}

fn catalog(free_base: &str, paid_base: &str) -> Value {
    let mut providers = Vec::new();
    let mut models = Vec::new();
    for provider in PROVIDERS {
        providers.push(json!({
            "id": provider,
            "name": provider,
            "protocol": "openai_chat",
            "base_url": format!("{free_base}/p/{provider}"),
            "auth": "bearer"
        }));
        for index in 0..4 {
            models.push(json!({
                "provider_id": provider,
                "model_id": model_id(provider, index),
                "display_name": format!("Chaos {provider} {index}"),
                "context_window": 100_000,
                "supports_tools": index != 2,
                "supports_reasoning": true
            }));
        }
    }
    providers.push(json!({
        "id": "paid", "name": "Paid", "protocol": "openai_chat",
        "base_url": format!("{paid_base}/paid"), "auth": "bearer"
    }));
    models.push(json!({
        "provider_id": "paid",
        "model_id": "paid-model",
        "display_name": "Paid",
        "context_window": 100_000,
        "supports_tools": true,
        "price": {"input_usd_per_mtok": "1", "output_usd_per_mtok": "2"}
    }));
    providers.push(json!({
        "id": "codex", "name": "Codex giả", "protocol": "openai_chat",
        "base_url": format!("{paid_base}/codex"), "auth": "bearer"
    }));
    models.push(json!({
        "provider_id": "codex",
        "model_id": "codex-model:free",
        "display_name": "Codex giả",
        "context_window": 100_000,
        "supports_tools": true
    }));
    json!({"providers": providers, "models": models})
}

fn routing(chain: Vec<ModelRef>) -> RoutingSettings {
    RoutingSettings {
        free_first: true,
        fallback_chain: chain,
        breaker: BreakerSettings {
            failures: SafeU64::new(5),
            window_s: SafeU64::new(60),
            cooldown_s: SafeU64::new(60),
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

async fn setup(
    seed: u64,
    budgets: Vec<Budget>,
    chain: Vec<ModelRef>,
    policy: GatewayPolicy,
) -> ChaosEnv {
    let behaviors = assign_behaviors(seed);
    let observed = Arc::new(Mutex::new(Vec::new()));
    let free_mock = FreeMock {
        behaviors: Arc::new(behaviors),
        observed: Arc::clone(&observed),
    };
    let free = spawn_router(
        Router::new()
            .route("/p/{provider}/chat/completions", post(free_chat))
            .with_state(free_mock),
    )
    .await;
    let paid_state = PaidMockState::default();
    let paid_counter = Arc::clone(&paid_state.paid);
    let codex_counter = Arc::clone(&paid_state.codex);
    let paid = spawn_router(
        Router::new()
            .route("/paid/chat/completions", post(paid_chat))
            .route("/codex/chat/completions", post(codex_chat))
            .with_state(paid_state),
    )
    .await;

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().expect("catalog parent")).expect("catalog dir");
    std::fs::write(&path, catalog(&free.base_url, &paid.base_url).to_string()).expect("catalog");

    let keys = Arc::new(MemoryCredentials::new());
    for provider in PROVIDERS {
        keys.insert(&ProviderId::from(provider), "chaos-key");
    }
    keys.insert(&ProviderId::from("paid"), "paid-key");
    let sink = Arc::new(RecordingSink::default());
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_types::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(5))
            .with_routing(Some(routing(chain)))
            .with_budgets(budgets)
            .with_ledger(Arc::clone(&ledger) as Arc<dyn BudgetLedger>)
            .with_policy(policy),
        keys,
        sink.clone(),
    )
    .expect("gateway");
    ChaosEnv {
        gateway: Arc::new(gateway),
        sink,
        ledger,
        observed,
        paid: paid_counter,
        codex: codex_counter,
        _free: free,
        _paid: paid,
        _temp: temp,
    }
}

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn free_refs(tools: bool) -> Vec<ModelRef> {
    let mut refs = Vec::new();
    for provider in PROVIDERS {
        for index in 0..4 {
            if tools && index == 2 {
                continue;
            }
            refs.push(model_ref(provider, &model_id(provider, index)));
        }
    }
    refs
}

fn tools_spec() -> ToolSpec {
    ToolSpec {
        name: "read_file".to_string(),
        description: "Đọc tệp".to_string(),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        kind: ToolKindIr::Function,
    }
}

struct CallOutcome {
    call_id: String,
    error: Option<GatewayError>,
    text: String,
    tool_only: bool,
    finishes: usize,
    failover_reroutes: usize,
}

async fn run_call(gateway: &Gateway, model: ModelRef, tools: bool, call_id: &str) -> CallOutcome {
    let request = ModelRequest {
        call_id: CallId::new(call_id),
        model,
        system: "Bạn là trợ lý ngắn gọn.".to_string(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(format!("xin chào {call_id}"))],
        }],
        tools: if tools {
            vec![tools_spec()]
        } else {
            Vec::new()
        },
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(64),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let future = async {
        let mut stream = Box::pin(gateway.stream(request, CancellationToken::new()));
        let mut text = String::new();
        let mut tool_only = false;
        let mut finishes = 0usize;
        let mut failover_reroutes = 0usize;
        let mut error = None;
        while let Some(item) = stream.next().await {
            match item {
                Ok(event) => match event {
                    ModelEvent::TextDelta(delta) => text.push_str(&delta),
                    ModelEvent::ToolCallStart { .. } => tool_only = true,
                    ModelEvent::Finish { .. } => finishes += 1,
                    ModelEvent::Rerouted {
                        cause: RerouteCause::Failover,
                        ..
                    } => failover_reroutes += 1,
                    _ => {}
                },
                Err(item_error) => {
                    error = Some(item_error);
                    break;
                }
            }
        }
        CallOutcome {
            call_id: call_id.to_string(),
            error,
            text,
            tool_only,
            finishes,
            failover_reroutes,
        }
    };
    tokio::time::timeout(Duration::from_secs(30), future)
        .await
        .unwrap_or_else(|_| panic!("cuộc gọi {call_id} bị treo"))
}

fn validate_outcome(outcome: &CallOutcome) {
    match &outcome.error {
        None => {
            assert!(
                !outcome.text.is_empty() || outcome.tool_only,
                "call ok phải có text hoặc tool-call: {}",
                outcome.call_id
            );
            assert!(
                outcome.finishes >= 1,
                "call ok phải phát Finish: {}",
                outcome.call_id
            );
        }
        Some(error) => {
            assert!(
                !matches!(error, GatewayError::Cancelled),
                "call lỗi bị hủy bất thường: {}: {error:?}",
                outcome.call_id
            );
        }
    }
}

async fn run_batch(
    gateway: Arc<Gateway>,
    jobs: Vec<(String, ModelRef, bool)>,
    concurrency: usize,
) -> Vec<CallOutcome> {
    let semaphore = Arc::new(Semaphore::new(concurrency));
    let mut handles = Vec::new();
    for (call_id, model, tools) in jobs {
        let gateway = Arc::clone(&gateway);
        let semaphore = Arc::clone(&semaphore);
        handles.push(tokio::spawn(async move {
            let _slot = semaphore.acquire_owned().await.expect("concurrency slot");
            run_call(&gateway, model, tools, &call_id).await
        }));
    }
    let mut outcomes = Vec::new();
    for handle in handles {
        outcomes.push(handle.await.expect("call task panicked"));
    }
    outcomes
}

fn attempts_per_call(sink: &RecordingSink) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for record in sink.attempts() {
        if let Some((call_id, _)) = record.call_id.as_str().rsplit_once("#a") {
            *counts.entry(call_id.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

fn jobs_for(seed: u64, calls: usize, paid_every: Option<usize>) -> Vec<(String, ModelRef, bool)> {
    let mut rng = Rng::new(seed ^ 0x9e37_79b9_7f4a_7c15);
    let free_all = free_refs(false);
    let free_tools = free_refs(true);
    let mut jobs = Vec::new();
    for index in 0..calls {
        let call_id = format!("chaos-{seed}-{index}");
        let tools = index % 4 == 0;
        let model = if paid_every.is_some_and(|every| index % every == 0) {
            model_ref("paid", "paid-model")
        } else {
            let choices = if tools { &free_tools } else { &free_all };
            choices[rng.below(choices.len())].clone()
        };
        jobs.push((call_id, model, tools));
    }
    jobs
}

fn assert_tool_invariant(observed: &[ObservedCall]) {
    let tools_calls: Vec<&ObservedCall> = observed.iter().filter(|call| call.has_tools).collect();
    assert!(
        !tools_calls.is_empty(),
        "phải có ít nhất một request dùng tools"
    );
    for call in tools_calls {
        assert!(
            model_supports_tools(&call.model),
            "model {} không hỗ trợ tools nhưng đã được gọi cho request có tools",
            call.model
        );
    }
}

fn assert_attempts_bounded(outcomes: &[CallOutcome], sink: &RecordingSink) {
    let attempts = attempts_per_call(sink);
    for outcome in outcomes {
        let recorded = attempts.get(&outcome.call_id).copied().unwrap_or(0);
        let total = recorded + 1;
        assert!(
            total <= MAX_ATTEMPTS_PER_CALL,
            "{} có {total} attempt (> {MAX_ATTEMPTS_PER_CALL})",
            outcome.call_id
        );
    }
}

fn assert_no_codex_or_paid(env: &ChaosEnv) {
    assert_eq!(
        env.paid.load(Ordering::SeqCst),
        0,
        "paid phải không được gọi"
    );
    assert_eq!(
        env.codex.load(Ordering::SeqCst),
        0,
        "codex phải không được gọi"
    );
    let observed = env
        .observed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert!(
        observed
            .iter()
            .all(|call| call.provider != "paid" && call.provider != "codex"),
        "mock free không được nhận request paid/codex"
    );
    assert!(env.sink.records().iter().all(|record| {
        let provider = record.provider_id.as_str();
        provider != "paid" && provider != "codex" && provider != "openai-codex"
    }));
}

fn relaxed_policy() -> GatewayPolicy {
    GatewayPolicy {
        adaptive_pacing: false,
        max_inflight_per_provider: 16,
        all_blocked_wait: Duration::ZERO,
        ..GatewayPolicy::default()
    }
}

async fn assert_matrix_invariants(env: &ChaosEnv, outcomes: &[CallOutcome], calls: usize) {
    assert_eq!(outcomes.len(), calls);
    for outcome in outcomes {
        validate_outcome(outcome);
    }
    assert_attempts_bounded(outcomes, &env.sink);
    let observed = env
        .observed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_tool_invariant(&observed);

    let diagnostics = env.gateway.diagnostics();
    let ok = outcomes.iter().filter(|o| o.error.is_none()).count() as u64;
    let error = outcomes.iter().filter(|o| o.error.is_some()).count() as u64;
    assert_eq!(diagnostics.counters.calls_total, calls as u64);
    assert_eq!(diagnostics.counters.calls_ok, ok);
    assert_eq!(diagnostics.counters.calls_error, error);
    assert_eq!(
        diagnostics.counters.calls_total,
        diagnostics.counters.calls_ok + diagnostics.counters.calls_error
    );
    let failover_events: u64 = outcomes
        .iter()
        .map(|outcome| outcome.failover_reroutes as u64)
        .sum();
    assert_eq!(
        diagnostics.counters.reroutes_failover, failover_events,
        "reroutes_failover phải khớp số event Rerouted(Failover)"
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chaos_matrix_default_policy_seed_one() {
    let env = setup(1, Vec::new(), Vec::new(), GatewayPolicy::default()).await;
    let jobs = jobs_for(1, 240, None);
    let outcomes = run_batch(Arc::clone(&env.gateway), jobs, 8).await;
    assert_matrix_invariants(&env, &outcomes, 240).await;
    assert_no_codex_or_paid(&env);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chaos_matrix_relaxed_policy_seed_two() {
    let env = setup(2, Vec::new(), Vec::new(), relaxed_policy()).await;
    let jobs = jobs_for(2, 240, None);
    let outcomes = run_batch(Arc::clone(&env.gateway), jobs, 8).await;
    assert_matrix_invariants(&env, &outcomes, 240).await;
    assert_no_codex_or_paid(&env);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chaos_matrix_tiny_budget_paid_stays_within_limit() {
    let env = setup(
        3,
        vec![budget("daily", "0.001")],
        Vec::new(),
        relaxed_policy(),
    )
    .await;
    let jobs = jobs_for(3, 240, Some(3));
    let outcomes = run_batch(Arc::clone(&env.gateway), jobs, 8).await;
    assert_matrix_invariants(&env, &outcomes, 240).await;

    assert_eq!(
        env.codex.load(Ordering::SeqCst),
        0,
        "codex phải không được gọi"
    );
    let paid_requests = env.paid.load(Ordering::SeqCst);
    assert!(paid_requests > 0, "budget nhỏ vẫn phải cho dùng paid");
    let period = windagent_gateway::budget::period_key(BudgetPeriod::Day);
    let (spent, reserved) = env.ledger.totals("daily", &period).expect("ledger totals");
    let limit_micros = 1_000u64;
    assert_eq!(reserved, 0, "không được rò reservation");
    assert!(
        spent <= limit_micros,
        "spent {spent} vượt limit {limit_micros}"
    );
    assert_eq!(
        spent,
        paid_requests as u64 * 13,
        "chỉ các call paid thành công (3 input + 5 output) mới bị tính phí"
    );
    let diagnostics = env.gateway.diagnostics();
    assert!(
        diagnostics.counters.reroutes_budget_downgrade > 0,
        "budget cạn phải hạ cấp ứng viên paid"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chaos_matrix_configured_chain_is_respected_without_derived() {
    let a_ref = model_ref("chaos-a", &model_id("chaos-a", 0));
    let b_ref = model_ref("chaos-b", &model_id("chaos-b", 0));
    let env = setup(
        1,
        Vec::new(),
        vec![a_ref.clone(), b_ref.clone()],
        GatewayPolicy::default(),
    )
    .await;
    let outcome = run_call(&env.gateway, a_ref.clone(), false, "chaos-chain-0").await;
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    assert!(!outcome.text.is_empty());
    assert!(outcome.finishes >= 1);
    assert_eq!(outcome.failover_reroutes, 1);

    let observed = env
        .observed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let models: Vec<&str> = observed.iter().map(|call| call.model.as_str()).collect();
    assert_eq!(
        models,
        vec![
            model_id("chaos-a", 0).as_str(),
            model_id("chaos-b", 0).as_str()
        ],
        "chỉ được gọi hai model trong chain cấu hình tay: {observed:?}"
    );
    assert!(
        observed
            .iter()
            .all(|call| call.provider == "chaos-a" || call.provider == "chaos-b"),
        "không được nối ứng viên derived ngoài chain: {observed:?}"
    );
    assert_eq!(env.paid.load(Ordering::SeqCst), 0);
    assert_eq!(env.codex.load(Ordering::SeqCst), 0);
    let diagnostics = env.gateway.diagnostics();
    assert_eq!(diagnostics.counters.calls_total, 1);
    assert_eq!(diagnostics.counters.calls_ok, 1);
    assert_eq!(diagnostics.counters.attempts_total, 2);
    assert_eq!(diagnostics.counters.reroutes_failover, 1);
}
