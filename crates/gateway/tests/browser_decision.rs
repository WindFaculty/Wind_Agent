mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use common::TempDir;
use serde_json::{Value, json};
use windagent_desktop_api::BrowserSettings;
use windagent_gateway::{
    DecisionAnswer, DecisionQuestion, DecisionRequest, Gateway, GatewayConfig, MemoryCredentials,
    NoopUsageSink,
};
use windagent_gateway_api::{AutoModelSettings, DecisionBackend, DecisionBackendRef, ModelTiers};
use windagent_types::Profile;
use windagent_types::{ProviderId, SafeU64};

#[derive(Clone, Default)]
struct MockOllamaState {
    has_nimble: bool,
    resident_models: Arc<Mutex<Vec<String>>>,
    unloaded_models: Arc<Mutex<Vec<Value>>>,
    systemone_models: Arc<Mutex<Vec<String>>>,
}

struct MockOllamaServer {
    base_url: String,
    state: MockOllamaState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockOllamaServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_mock_ollama(has_nimble: bool, resident: Vec<&str>) -> MockOllamaServer {
    let state = MockOllamaState {
        has_nimble,
        resident_models: Arc::new(Mutex::new(
            resident.into_iter().map(str::to_string).collect(),
        )),
        unloaded_models: Arc::new(Mutex::new(Vec::new())),
        systemone_models: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/api/tags", get(handle_tags))
        .route("/api/show", post(handle_show))
        .route("/api/ps", get(handle_ps))
        .route("/api/generate", post(handle_generate))
        .route("/v1/systemone", post(handle_systemone))
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    MockOllamaServer {
        base_url: format!("http://{addr}"),
        state,
        task,
    }
}

async fn handle_tags(State(state): State<MockOllamaState>) -> Response {
    let mut models = vec![json!({
        "name": "tev1:4b-q4_K_M",
        "model": "tev1:4b-q4_K_M",
        "size": 3_907_916_922u64
    })];
    if state.has_nimble {
        models.push(json!({
            "name": "nimble:9b-q4_K_M",
            "model": "nimble:9b-q4_K_M",
            "size": 6_284_157_911u64
        }));
    }
    json_ok(json!({ "models": models }))
}

async fn handle_show() -> Response {
    json_ok(json!({
        "capabilities": ["completion"],
        "model_info": { "general.architecture": "qwen2", "qwen2.context_length": 8192 }
    }))
}

async fn handle_ps(State(state): State<MockOllamaState>) -> Response {
    let resident = state.resident_models.lock().unwrap().clone();
    let models: Vec<Value> = resident
        .into_iter()
        .map(|name| {
            json!({
                "name": name,
                "model": name,
                "size_vram": 3_900_000_000u64,
            })
        })
        .collect();
    json_ok(json!({ "models": models }))
}

async fn handle_generate(State(state): State<MockOllamaState>, body: Bytes) -> Response {
    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if payload.get("keep_alive").and_then(Value::as_i64) == Some(0)
        && let Some(model) = payload.get("model").and_then(Value::as_str)
    {
        state.unloaded_models.lock().unwrap().push(payload.clone());
        state.resident_models.lock().unwrap().retain(|m| m != model);
    }
    json_ok(json!({ "done": true }))
}

async fn handle_systemone(State(state): State<MockOllamaState>, body: Bytes) -> Response {
    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if let Some(model) = payload.get("model").and_then(Value::as_str) {
        state
            .systemone_models
            .lock()
            .unwrap()
            .push(model.to_string());
    }
    json_ok(json!({
        "answers": {
            "action": {
                "type": "choice",
                "choice": "done",
                "confidence": 0.96
            }
        }
    }))
}

fn json_ok(value: Value) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}

#[tokio::test]
async fn browser_decision_defaults_to_nimble_and_unloads_auto_classifier() {
    let server = start_mock_ollama(true, vec!["tev1:4b-q4_K_M"]).await;
    let dir = TempDir::new();
    let config = GatewayConfig::new(dir.path.join("models.user.json"), Profile::Dev)
        .with_ollama_base_url(&server.base_url)
        .with_auto_model(Some(AutoModelSettings {
            classifier: Some(DecisionBackendRef {
                backend: DecisionBackend::Ollama,
                model: "tev1:4b-q4_K_M".to_string(),
            }),
            deadline_ms: SafeU64::new(400),
            tiers: ModelTiers {
                light: Vec::new(),
                standard: Vec::new(),
                strong: Vec::new(),
            },
        }))
        .with_gpu_probe(false);
    let gateway = Gateway::new(
        config,
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");

    let client = gateway
        .resolve_browser_decision(None)
        .await
        .expect("should default to nimble:9b-q4_K_M when listed in /api/tags");
    assert_eq!(client.backend(), DecisionBackend::Ollama);
    assert_eq!(client.model(), "nimble:9b-q4_K_M");

    // VRAM rule: auto-model classifier tev1:4b-q4_K_M must have been unloaded.
    let unloaded = server.state.unloaded_models.lock().unwrap().clone();
    assert_eq!(unloaded.len(), 1);
    assert_eq!(unloaded[0]["model"], "tev1:4b-q4_K_M");
    assert_eq!(unloaded[0]["keep_alive"], 0);

    let res = client
        .decide(&DecisionRequest {
            state: "Goal: test".to_string(),
            questions: BTreeMap::from([(
                "action".to_string(),
                DecisionQuestion::Choice {
                    instructions: "pick".to_string(),
                    criteria: BTreeMap::from([
                        ("done".to_string(), "done".to_string()),
                        ("need_parent".to_string(), "need_parent".to_string()),
                    ]),
                },
            )]),
            images: Vec::new(),
            deadline: Duration::from_secs(2),
        })
        .await
        .expect("decide");
    assert!(matches!(
        res.answers.get("action"),
        Some(DecisionAnswer::Choice { choice, .. }) if choice == "done"
    ));
    assert_eq!(
        server.state.systemone_models.lock().unwrap().as_slice(),
        &["nimble:9b-q4_K_M"]
    );
}

#[tokio::test]
async fn browser_decision_errors_clearly_when_unconfigured_and_nimble_absent() {
    let server = start_mock_ollama(false, vec![]).await;
    let dir = TempDir::new();
    let config = GatewayConfig::new(dir.path.join("models.user.json"), Profile::Dev)
        .with_ollama_base_url(&server.base_url)
        .with_gpu_probe(false);
    let gateway = Gateway::new(
        config,
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");

    let err = match gateway.resolve_browser_decision(None).await {
        Ok(_) => panic!("must error when no driver_decision and nimble absent"),
        Err(err) => err,
    };
    assert!(err.contains("nimble:9b-q4_K_M"), "{err}");
    assert!(err.contains("browser_open"), "{err}");
}

#[tokio::test]
async fn browser_decision_cloud_backend_only_when_configured_and_key_present() {
    let dir = TempDir::new();
    let creds = Arc::new(MemoryCredentials::new());
    let config = GatewayConfig::new(dir.path.join("models.user.json"), Profile::Dev)
        .with_ollama_base_url("http://127.0.0.1:9")
        .with_gpu_probe(false);
    let gateway = Gateway::new(config, creds.clone(), Arc::new(NoopUsageSink)).expect("gateway");

    let settings = BrowserSettings {
        enabled: true,
        driver_decision: Some(DecisionBackendRef {
            backend: DecisionBackend::Gemini,
            model: "gemini-decision-1".to_string(),
        }),
        max_steps: SafeU64::new(40),
    };

    let missing_key_err = match gateway.resolve_browser_decision(Some(&settings)).await {
        Ok(_) => panic!("cloud backend without key must error"),
        Err(err) => err,
    };
    assert!(missing_key_err.contains("Gemini"), "{missing_key_err}");

    creds.insert(&ProviderId::from("gemini"), "AIza-fake-test-key");
    let client = gateway
        .resolve_browser_decision(Some(&settings))
        .await
        .expect("configured Gemini backend with key should resolve");
    assert_eq!(client.backend(), DecisionBackend::Gemini);
    assert_eq!(client.model(), "gemini-decision-1");
}
