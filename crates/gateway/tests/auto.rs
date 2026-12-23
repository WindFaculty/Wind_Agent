mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use common::{TempDir, collect, start_mock, text_of};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    AutoResolveInput, DecisionAnswer, DecisionClient, DecisionError, DecisionRequest,
    DecisionResult, Gateway, GatewayConfig, MemoryCredentials, Message, ModelRequest,
    NoopUsageSink, Part, Role, ToolChoice, classify_deterministic,
};
use windagent_protocol::v3::{
    AutoModelSettings, BreakerSettings, CallId, DecisionBackend, DecisionBackendRef, ModelId,
    ModelRef, ModelTier, ModelTiers, ProviderId, RoutingSettings, RoutingSource, SafeU64,
};

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

struct MockClassifier {
    tier: String,
    task_type: String,
    confidence: f64,
    calls: Arc<AtomicUsize>,
    fail: bool,
}

impl DecisionClient for MockClassifier {
    fn backend(&self) -> DecisionBackend {
        DecisionBackend::Ollama
    }

    fn model(&self) -> &str {
        "tev1:4b-q4_K_M"
    }

    fn decide<'a>(
        &'a self,
        _request: &'a DecisionRequest,
    ) -> windagent_gateway::decision::DecisionFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let tier = self.tier.clone();
        let task_type = self.task_type.clone();
        let confidence = self.confidence;
        let fail = self.fail;
        Box::pin(async move {
            if fail {
                return Err(DecisionError::DeadlineExceeded);
            }
            Ok(DecisionResult {
                answers: BTreeMap::from([
                    (
                        "tier".to_string(),
                        DecisionAnswer::Choice {
                            choice: tier,
                            confidence: Some(confidence),
                            probabilities: None,
                        },
                    ),
                    (
                        "task_type".to_string(),
                        DecisionAnswer::Choice {
                            choice: task_type,
                            confidence: Some(confidence),
                            probabilities: None,
                        },
                    ),
                ]),
                latency_ms: 42,
            })
        })
    }
}

fn three_tier_catalog() -> Value {
    json!({
        "providers": [
            { "id": "p", "name": "Provider", "protocol": "openai_chat", "base_url": "http://127.0.0.1:9/v1", "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "p", "model_id": "light-paid", "display_name": "Light Paid", "context_window": 100000, "supports_tools": true, "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" } },
            { "provider_id": "p", "model_id": "light-free:free", "display_name": "Light Free", "context_window": 100000, "supports_tools": true },
            { "provider_id": "p", "model_id": "std-model", "display_name": "Standard", "context_window": 100000, "supports_tools": true },
            { "provider_id": "p", "model_id": "strong-model", "display_name": "Strong", "context_window": 200000, "supports_tools": true }
        ]
    })
}

#[test]
fn deterministic_classifier_handles_vietnamese_and_english_prompts_under_1ms() {
    let cases: &[(&str, ModelTier, &str)] = &[
        // Short greetings / chat -> light
        ("Xin chào!", ModelTier::Light, "chat"),
        ("Hi there", ModelTier::Light, "chat"),
        ("Cảm ơn bạn nhé", ModelTier::Light, "chat"),
        ("What does HTTP 404 mean?", ModelTier::Light, "chat"),
        // Code -> standard
        (
            "Write unit tests for the gateway parser",
            ModelTier::Standard,
            "code",
        ),
        (
            "Viết hàm tính dãy Fibonacci bằng Rust",
            ModelTier::Standard,
            "code",
        ),
        (
            "Debug this cargo compile error",
            ModelTier::Standard,
            "code",
        ),
        // Edit -> standard
        (
            "Sửa lỗi đọc file trong catalog.rs",
            ModelTier::Standard,
            "edit",
        ),
        (
            "Fix the bug in crates/gateway/src/budget.rs",
            ModelTier::Standard,
            "edit",
        ),
        // Research -> standard
        (
            "Tìm kiếm tin tức mới nhất về Rust 1.97",
            ModelTier::Standard,
            "research",
        ),
        (
            "Search latest news about OpenRouter pricing",
            ModelTier::Standard,
            "research",
        ),
        // Browse -> standard
        (
            "Mở trang web github.com và nhấn vào nút Sign in",
            ModelTier::Standard,
            "browse",
        ),
        (
            "Open the website https://example.com and click login",
            ModelTier::Standard,
            "browse",
        ),
        // Long / multi-step -> strong
        (
            "Refactor the entire gateway architecture across multiple files:\n1. Extract IR\n2. Migrate adapters\n3. Run full test suite",
            ModelTier::Strong,
            "edit",
        ),
        (
            "Hãy phân tích sâu nguyên nhân gốc của race condition và lập kế hoạch sửa từng bước:\n1. Kiểm tra lock\n2. Viết test tái hiện",
            ModelTier::Strong,
            "edit",
        ),
        (
            "Analyze the root cause of this deadlock in Rust and explain step by step:\n1. Inspect lock order\n2. Design a lock-free algorithm",
            ModelTier::Strong,
            "code",
        ),
        (
            "Design a migration plan for moving our storage layer from SQLite to Postgres with zero downtime, covering schema, dual writes, backfill and rollback",
            ModelTier::Strong,
            "chat",
        ),
    ];

    let started = Instant::now();
    for (prompt, expected_tier, expected_task) in cases {
        let decision = classify_deterministic(prompt);
        assert_eq!(
            (decision.tier, decision.task_type),
            (*expected_tier, *expected_task),
            "prompt: {prompt}"
        );
    }
    let per_call = started.elapsed() / cases.len() as u32;
    assert!(
        per_call < Duration::from_millis(1),
        "deterministic classifier must run < 1 ms, took {per_call:?}"
    );
}

#[tokio::test]
async fn auto_uses_mock_decision_classifier_and_prefers_free_first() {
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    std::fs::write(&path, three_tier_catalog().to_string()).unwrap();

    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("p"), "secret");
    let calls = Arc::new(AtomicUsize::new(0));
    let classifier = Arc::new(MockClassifier {
        tier: "light".to_string(),
        task_type: "chat".to_string(),
        confidence: 0.93,
        calls: Arc::clone(&calls),
        fail: false,
    });
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_routing(Some(RoutingSettings {
                free_first: true,
                fallback_chain: Vec::new(),
                breaker: BreakerSettings {
                    failures: SafeU64::new(5),
                    window_s: SafeU64::new(60),
                    cooldown_s: SafeU64::new(60),
                },
                policy: None,
            }))
            .with_auto_model(Some(AutoModelSettings {
                classifier: Some(DecisionBackendRef {
                    backend: DecisionBackend::Ollama,
                    model: "tev1:4b-q4_K_M".to_string(),
                }),
                deadline_ms: SafeU64::new(400),
                tiers: windagent_protocol::v3::ModelTiers {
                    light: vec![
                        model_ref("p", "light-paid"),
                        model_ref("p", "light-free:free"),
                    ],
                    standard: vec![model_ref("p", "std-model")],
                    strong: vec![model_ref("p", "strong-model")],
                },
            }))
            .with_decision_backend(classifier),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();

    let decision = gateway
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "Chào bạn".to_string(),
            context_summary: String::new(),
            has_tools: true,
            estimated_tokens: 100,
        })
        .await
        .expect("auto resolved");

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(decision.chosen, model_ref("p", "light-free:free"));
    assert_eq!(decision.tier, ModelTier::Light);
    assert_eq!(decision.task_type, "chat");
    assert_eq!(decision.source, RoutingSource::DecisionModel);
    assert_eq!(decision.confidence.as_deref(), Some("0.93"));
    assert_eq!(
        decision.classifier,
        Some(model_ref("ollama", "tev1:4b-q4_K_M"))
    );
    assert_eq!(
        decision.fallback_models,
        vec![model_ref("p", "light-paid")],
        "quality guard giữ model cùng tầng còn lại"
    );
}

#[tokio::test]
async fn auto_tier_fallback_goes_up_then_down_and_returns_vietnamese_error_when_none_eligible() {
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    std::fs::write(&path, three_tier_catalog().to_string()).unwrap();

    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("p"), "secret");

    // Standard empty, strong populated, light populated -> standard falls back UP to strong.
    let gateway = Gateway::new(
        GatewayConfig::new(path.clone(), windagent_protocol::Profile::Dev).with_auto_model(Some(
            AutoModelSettings {
                classifier: None,
                deadline_ms: SafeU64::new(400),
                tiers: windagent_protocol::v3::ModelTiers {
                    light: vec![model_ref("p", "light-free:free")],
                    standard: Vec::new(),
                    strong: vec![model_ref("p", "strong-model")],
                },
            },
        )),
        keys.clone(),
        Arc::new(NoopUsageSink),
    )
    .unwrap();

    let up = gateway
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "Write a unit test for parsing".to_string(),
            context_summary: String::new(),
            has_tools: true,
            estimated_tokens: 100,
        })
        .await
        .expect("falls back up");
    assert_eq!(up.tier, ModelTier::Strong);
    assert_eq!(up.chosen, model_ref("p", "strong-model"));

    let resolve = || AutoResolveInput {
        caller: windagent_gateway::AutoCaller::Main,
        user_prompt: "Write a unit test for parsing".to_string(),
        context_summary: String::new(),
        has_tools: true,
        estimated_tokens: 100,
    };
    gateway.configure_model_selection(&[], &[]);
    let enabled = gateway.resolve_auto(resolve()).await.unwrap();
    assert_eq!(enabled.chosen, model_ref("p", "light-free:free"));
    gateway.configure_model_selection(&[], &[model_ref("p", "strong-model")]);
    assert_eq!(
        gateway.resolve_auto(resolve()).await.unwrap().chosen,
        up.chosen
    );
    gateway.configure_model_selection(&[model_ref("p", "light-free:free")], &[]);
    assert!(gateway.resolve_auto(resolve()).await.is_err());

    // Strong empty, standard empty, only light populated -> strong falls back DOWN to light.
    let gateway_down = Gateway::new(
        GatewayConfig::new(path.clone(), windagent_protocol::Profile::Dev).with_auto_model(Some(
            AutoModelSettings {
                classifier: None,
                deadline_ms: SafeU64::new(400),
                tiers: windagent_protocol::v3::ModelTiers {
                    light: vec![model_ref("p", "light-free:free")],
                    standard: Vec::new(),
                    strong: Vec::new(),
                },
            },
        )),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let down = gateway_down
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "Refactor entire architecture across multiple files".to_string(),
            context_summary: String::new(),
            has_tools: true,
            estimated_tokens: 100,
        })
        .await
        .expect("falls back down");
    assert_eq!(down.tier, ModelTier::Light);
    assert_eq!(down.chosen, model_ref("p", "light-free:free"));

    // Nothing eligible (no key) -> Vietnamese error.
    let gateway_empty = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev).with_auto_model(Some(
            AutoModelSettings {
                classifier: None,
                deadline_ms: SafeU64::new(400),
                tiers: windagent_protocol::v3::ModelTiers {
                    light: vec![model_ref("p", "light-free:free")],
                    standard: vec![model_ref("p", "std-model")],
                    strong: vec![model_ref("p", "strong-model")],
                },
            },
        )),
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let err = gateway_empty
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "Xin chào".to_string(),
            context_summary: String::new(),
            has_tools: true,
            estimated_tokens: 100,
        })
        .await
        .expect_err("must error when nothing eligible");
    assert!(
        err.to_string().contains("Không có model nào phù hợp"),
        "expected Vietnamese error, got: {err}"
    );
}

#[derive(Clone, Default)]
struct WarmMockState {
    ps_models: Arc<Mutex<Vec<Value>>>,
    generates: Arc<Mutex<Vec<Value>>>,
}

#[tokio::test]
async fn cold_ollama_classifier_uses_deterministic_and_warms_in_background_respecting_vram() {
    let state = WarmMockState {
        // Another decision model is resident; tev1 is NOT loaded.
        ps_models: Arc::new(Mutex::new(vec![json!({
            "name": "nimble:9b-q4_K_M",
            "model": "nimble:9b-q4_K_M",
            "size_vram": 6_000_000_000u64
        })])),
        generates: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route(
            "/api/tags",
            get(|| async {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"models": [{"name": "tev1:4b-q4_K_M", "size": 3_000_000_000u64}]})
                            .to_string(),
                    ))
                    .unwrap()
            }),
        )
        .route(
            "/api/show",
            post(|| async {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"capabilities": []}).to_string()))
                    .unwrap()
            }),
        )
        .route(
            "/api/ps",
            get(|State(state): State<WarmMockState>| async move {
                let models = state.ps_models.lock().unwrap().clone();
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({ "models": models }).to_string()))
                    .unwrap()
            }),
        )
        .route(
            "/api/generate",
            post(
                |State(state): State<WarmMockState>, body: Bytes| async move {
                    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    state.generates.lock().unwrap().push(payload);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(json!({ "done": true }).to_string()))
                        .unwrap()
                },
            ),
        )
        // Decision models are warmed through the endpoint they serve; Ollama
        // refuses `/api/generate` loads for them ("does not support generate").
        .route(
            "/v1/systemone",
            post(
                |State(state): State<WarmMockState>, body: Bytes| async move {
                    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    state.generates.lock().unwrap().push(payload);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(json!({ "answers": {} }).to_string()))
                        .unwrap()
                },
            ),
        )
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    std::fs::write(&path, three_tier_catalog().to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("p"), "secret");

    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_ollama_base_url(format!("http://{addr}"))
            .with_auto_model(Some(AutoModelSettings {
                classifier: Some(DecisionBackendRef {
                    backend: DecisionBackend::Ollama,
                    model: "tev1:4b-q4_K_M".to_string(),
                }),
                deadline_ms: SafeU64::new(400),
                tiers: windagent_protocol::v3::ModelTiers {
                    light: vec![model_ref("p", "light-free:free")],
                    standard: vec![model_ref("p", "std-model")],
                    strong: vec![model_ref("p", "strong-model")],
                },
            })),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();

    let decision = gateway
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "Sửa lỗi trong budget.rs".to_string(),
            context_summary: String::new(),
            has_tools: true,
            estimated_tokens: 100,
        })
        .await
        .expect("cold classifier falls back to deterministic");

    assert_eq!(decision.source, RoutingSource::Deterministic);
    assert_eq!(decision.tier, ModelTier::Standard);
    assert_eq!(decision.task_type, "edit");
    assert_eq!(decision.chosen, model_ref("p", "std-model"));

    // Wait for background warm task: must unload nimble (keep_alive: 0) then warm tev1 (keep_alive: "10m").
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let seen = state.generates.lock().unwrap().clone();
        if seen.len() >= 2 {
            assert_eq!(seen[0]["model"], "nimble:9b-q4_K_M");
            assert_eq!(seen[0]["keep_alive"], 0);
            assert_eq!(seen[1]["model"], "tev1:4b-q4_K_M");
            assert_eq!(seen[1]["keep_alive"], "10m");
            assert_eq!(
                seen[1]["state"], "warm-up",
                "warm-up goes through /v1/systemone"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background warm did not complete"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    task.abort();
}

fn auto_chat_request() -> ModelRequest {
    ModelRequest {
        call_id: CallId::new("auto-quality-guard"),
        model: ModelRef::auto(),
        system: "Bạn trả lời ngắn.".to_string(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Xin chào".to_string())],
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

#[tokio::test(start_paused = true)]
async fn quality_guard_tries_same_tier_auto_fallback_before_other_catalog_models() {
    let failing = start_mock().await;
    let same_tier = start_mock().await;
    let other_catalog = start_mock().await;
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    // Catalog đặt p3 trước p2/p1 để chuỗi suy ra chọn p3 trước; quality guard
    // phải thử p2/m2:free (cùng tầng light) trước p3/m3:free.
    let catalog = json!({
        "providers": [
            { "id": "p1", "name": "P1", "protocol": "openai_chat", "base_url": format!("{}/chat/503", failing.base_url), "auth": "bearer" },
            { "id": "p2", "name": "P2", "protocol": "openai_chat", "base_url": format!("{}/chat/text", same_tier.base_url), "auth": "bearer" },
            { "id": "p3", "name": "P3", "protocol": "openai_chat", "base_url": format!("{}/chat/text", other_catalog.base_url), "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "p3", "model_id": "m3:free", "display_name": "M3", "context_window": 100000, "supports_tools": true },
            { "provider_id": "p2", "model_id": "m2:free", "display_name": "M2", "context_window": 100000, "supports_tools": true },
            { "provider_id": "p1", "model_id": "m1:free", "display_name": "M1", "context_window": 100000, "supports_tools": true }
        ]
    });
    std::fs::write(&path, catalog.to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    for provider in ["p1", "p2", "p3"] {
        keys.insert(&ProviderId::from(provider), "secret");
    }
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_routing(Some(RoutingSettings {
                free_first: true,
                fallback_chain: Vec::new(),
                breaker: BreakerSettings {
                    failures: SafeU64::new(5),
                    window_s: SafeU64::new(60),
                    cooldown_s: SafeU64::new(60),
                },
                policy: None,
            }))
            .with_auto_model(Some(AutoModelSettings {
                classifier: None,
                deadline_ms: SafeU64::new(400),
                tiers: ModelTiers {
                    light: vec![model_ref("p1", "m1:free"), model_ref("p2", "m2:free")],
                    standard: Vec::new(),
                    strong: Vec::new(),
                },
            })),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();

    let (events, error) =
        collect(gateway.stream(auto_chat_request(), CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(text_of(&events), "tok0 tok1 tok2 tok3 tok4 ");
    assert!(
        matches!(
            events.first(),
            Some(windagent_gateway::ModelEvent::Rerouted { from, to, .. })
                if from == &model_ref("p1", "m1:free") && to == &model_ref("p2", "m2:free")
        ),
        "phải thử model cùng tầng trước: {events:?}"
    );
    assert_eq!(failing.mock.request_count(), 1);
    assert_eq!(same_tier.mock.request_count(), 1);
    assert_eq!(
        other_catalog.mock.request_count(),
        0,
        "model free khác catalog không được chọn trước fallback cùng tầng"
    );
}
