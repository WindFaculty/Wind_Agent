use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use serde_json::{Value, json};
use windagent_gateway::{
    DecisionAnswer, DecisionClient, DecisionError, DecisionQuestion, DecisionRequest,
    HttpDecisionClient, MemoryCredentials,
};
use windagent_protocol::v3::ProviderId;

#[derive(Clone, Default)]
struct Captured {
    ollama_body: Arc<Mutex<Option<Value>>>,
    ollama_headers: Arc<Mutex<Option<HeaderMap>>>,
    openrouter_body: Arc<Mutex<Option<Value>>>,
    openrouter_auth: Arc<Mutex<Option<String>>>,
    gemini_body: Arc<Mutex<Option<Value>>>,
    gemini_key: Arc<Mutex<Option<String>>>,
}

struct MockDecisionServer {
    base_url: String,
    captured: Captured,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockDecisionServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_decision_mock() -> MockDecisionServer {
    let captured = Captured::default();
    let app = Router::new()
        .route("/v1/systemone", post(handle_ollama))
        .route("/openrouter/decisions", post(handle_openrouter))
        .route("/gemini/decisions", post(handle_gemini))
        .route("/slow/v1/systemone", post(handle_slow))
        .with_state(captured.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    MockDecisionServer {
        base_url: format!("http://{addr}"),
        captured,
        task,
    }
}

async fn handle_ollama(State(cap): State<Captured>, headers: HeaderMap, body: Bytes) -> Response {
    *cap.ollama_body.lock().unwrap() = serde_json::from_slice(&body).ok();
    *cap.ollama_headers.lock().unwrap() = Some(headers);
    json_ok(json!({
        "answers": {
            "tier": {
                "type": "choice",
                "choice": "STRONG",
                "confidence": 0.91,
                "probabilities": { "light": 0.02, "standard": 0.07, "STRONG": 0.91 }
            },
            "task_type": {
                "type": "choice",
                "choice": "edit: Modify existing files",
                "probabilities": { "edit: Modify existing files": 0.88, "chat": 0.12 }
            }
        }
    }))
}

async fn handle_openrouter(
    State(cap): State<Captured>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    *cap.openrouter_body.lock().unwrap() = serde_json::from_slice(&body).ok();
    *cap.openrouter_auth.lock().unwrap() = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    json_ok(json!({
        "answers": {
            "tier": {
                "type": "choice",
                "choice": "standard — Typical coding task",
                "confidence": 0.85
            },
            "task_type": {
                "type": "choice",
                "choice": "Modify existing files"
            }
        }
    }))
}

async fn handle_gemini(State(cap): State<Captured>, headers: HeaderMap, body: Bytes) -> Response {
    *cap.gemini_body.lock().unwrap() = serde_json::from_slice(&body).ok();
    *cap.gemini_key.lock().unwrap() = headers
        .get("x-goog-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    json_ok(json!({
        "answers": {
            "tier": {
                "choice": "light",
                "probabilities": { "light": 0.95, "standard": 0.04, "strong": 0.01 }
            },
            "task_type": {
                "refusal": "cannot decide"
            }
        }
    }))
}

async fn handle_slow() -> Response {
    tokio::time::sleep(Duration::from_millis(500)).await;
    json_ok(json!({ "answers": {} }))
}

fn json_ok(value: Value) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}

fn sample_request(deadline: Duration) -> DecisionRequest {
    DecisionRequest {
        state: "User prompt:\nRefactor the router".to_string(),
        questions: BTreeMap::from([
            (
                "tier".to_string(),
                DecisionQuestion::Choice {
                    instructions: "Pick tier".to_string(),
                    criteria: BTreeMap::from([
                        ("light".to_string(), "Short Q&A".to_string()),
                        ("standard".to_string(), "Typical coding task".to_string()),
                        ("strong".to_string(), "Multi-file refactor".to_string()),
                    ]),
                },
            ),
            (
                "task_type".to_string(),
                DecisionQuestion::Choice {
                    instructions: "Pick task".to_string(),
                    criteria: BTreeMap::from([
                        ("chat".to_string(), "General chat".to_string()),
                        ("edit".to_string(), "Modify existing files".to_string()),
                    ]),
                },
            ),
        ]),
        images: Vec::new(),
        deadline,
    }
}

#[tokio::test]
async fn three_decision_backends_send_verified_wire_shapes_and_map_answers() {
    let server = start_decision_mock().await;
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("openrouter"), "sk-or-test-secret");
    keys.insert(&ProviderId::from("gemini"), "AIza-test-secret");

    // 1. Ollama backend
    let ollama = HttpDecisionClient::ollama("tev1:4b-q4_K_M", Some(&server.base_url)).unwrap();
    let res = ollama
        .decide(&sample_request(Duration::from_secs(2)))
        .await
        .expect("ollama decide");
    let body = server.captured.ollama_body.lock().unwrap().clone().unwrap();
    assert_eq!(body["model"], "tev1:4b-q4_K_M");
    assert_eq!(body["keep_alive"], "10m");
    assert!(body["state"].is_string());
    assert!(body["questions"]["tier"]["criteria"].is_object());
    let headers = server
        .captured
        .ollama_headers
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    assert!(headers.get(header::AUTHORIZATION).is_none());
    assert!(headers.get("x-goog-api-key").is_none());
    assert_eq!(
        res.answers.get("tier"),
        Some(&DecisionAnswer::Choice {
            choice: "strong".to_string(),
            confidence: Some(0.91),
            probabilities: Some(BTreeMap::from([
                ("light".to_string(), 0.02),
                ("standard".to_string(), 0.07),
                ("strong".to_string(), 0.91),
            ])),
        })
    );
    assert_eq!(
        res.answers.get("task_type"),
        Some(&DecisionAnswer::Choice {
            choice: "edit".to_string(),
            confidence: Some(0.88),
            probabilities: Some(BTreeMap::from([
                ("chat".to_string(), 0.12),
                ("edit".to_string(), 0.88),
            ])),
        })
    );

    // 2. OpenRouter backend
    let openrouter = HttpDecisionClient::openrouter_with_url_for_tests(
        "perplexity/pplx-decider-v1.3:free",
        format!("{}/openrouter/decisions", server.base_url),
        keys.clone(),
    )
    .unwrap();
    let res = openrouter
        .decide(&sample_request(Duration::from_secs(2)))
        .await
        .expect("openrouter decide");
    let body = server
        .captured
        .openrouter_body
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    assert_eq!(body["model"], "perplexity/pplx-decider-v1.3:free");
    assert!(body["state"].is_string());
    assert!(body.get("keep_alive").is_none());
    assert_eq!(
        server.captured.openrouter_auth.lock().unwrap().as_deref(),
        Some("Bearer sk-or-test-secret")
    );
    assert!(matches!(
        res.answers.get("tier"),
        Some(DecisionAnswer::Choice { choice, confidence: Some(0.85), .. }) if choice == "standard"
    ));
    assert!(matches!(
        res.answers.get("task_type"),
        Some(DecisionAnswer::Choice { choice, .. }) if choice == "edit"
    ));

    // 3. Gemini backend (input + criteria map, never options/choices, x-goog-api-key)
    let gemini = HttpDecisionClient::gemini_with_url_for_tests(
        "gemini-decision-1",
        format!("{}/gemini/decisions", server.base_url),
        keys,
    )
    .unwrap();
    let res = gemini
        .decide(&sample_request(Duration::from_secs(2)))
        .await
        .expect("gemini decide");
    let body = server.captured.gemini_body.lock().unwrap().clone().unwrap();
    assert_eq!(body["model"], "gemini-decision-1");
    assert!(body["input"].is_string());
    assert!(body.get("state").is_none());
    assert!(body["questions"]["tier"]["criteria"].is_object());
    assert!(body["questions"]["tier"].get("options").is_none());
    assert!(body["questions"]["tier"].get("choices").is_none());
    assert_eq!(
        server.captured.gemini_key.lock().unwrap().as_deref(),
        Some("AIza-test-secret")
    );
    assert!(matches!(
        res.answers.get("tier"),
        Some(DecisionAnswer::Choice { choice, confidence: Some(0.95), .. }) if choice == "light"
    ));
    assert!(matches!(
        res.answers.get("task_type"),
        Some(DecisionAnswer::NotAnswered { reason }) if reason == "refusal"
    ));
}

#[tokio::test]
async fn decision_deadline_exceeded_returns_error() {
    let server = start_decision_mock().await;
    let slow =
        HttpDecisionClient::ollama("tev1:4b-q4_K_M", Some(&format!("{}/slow", server.base_url)))
            .unwrap();
    let err = slow
        .decide(&sample_request(Duration::from_millis(50)))
        .await
        .expect_err("must time out");
    assert_eq!(err, DecisionError::DeadlineExceeded);
}
