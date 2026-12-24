use super::*;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{StatusCode, header},
    response::Response,
    routing::{get, post},
};
use windagent_gateway_api::{AuthKind, Budget, BudgetPeriod, BudgetScope, Protocol};
use windagent_types::{ModelId, ProviderId};

use crate::catalog::CatalogModel;
use crate::credentials::MemoryCredentials;
use crate::providers::Provider;
use crate::scheduler::NoopUsageSink;

async fn mock(
    mode: SafetyJudgeMode,
    hot: bool,
    delay: u64,
    status: StatusCode,
    reply: Value,
) -> SafetyVerdict {
    let models = if hot {
        json!([{"name":"test"}])
    } else {
        json!([])
    };
    let app = Router::new()
        .route(
            "/api/ps",
            get(move || async move { Json(json!({"models": models})) }),
        )
        .route(
            match mode {
                SafetyJudgeMode::Decision => "/v1/systemone",
                SafetyJudgeMode::Chat => "/api/chat",
            },
            post(move |Json(body): Json<Value>| async move {
                assert_eq!(body["model"], "test");
                if mode == SafetyJudgeMode::Chat {
                    assert_eq!(body["stream"], false);
                    assert!(body["options"]["num_ctx"].is_number());
                    assert_eq!(
                        body["format"]["properties"]["verdict"]["enum"],
                        json!(["allow", "block"])
                    );
                } else {
                    assert_eq!(body["questions"]["verdict"]["type"], "choice");
                }
                tokio::time::sleep(Duration::from_millis(delay)).await;
                (status, Json(reply))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = SafetyJudgeConfig {
        model: "test".into(),
        block_threshold: 0.1,
        mode,
        base_url,
        deadline: Duration::from_millis(if delay > 0 && hot { 250 } else { 3000 }),
        load_timeout: Duration::from_millis(if delay > 0 && !hot { 250 } else { 3000 }),
        ..SafetyJudgeConfig::default()
    };
    let verdict = SafetyJudge::new(config)
        .judge(&JudgeRequest::default())
        .await;
    task.abort();
    verdict
}

#[tokio::test]
async fn decision_threshold_blocks_at_the_boundary_and_keeps_stricter_choices() {
    for (p, choice, expected) in [
        (0.12, "allow", VerdictKind::Block),
        (0.10, "allow", VerdictKind::Block),
        (0.08, "allow", VerdictKind::Allow),
        (0.08, "block", VerdictKind::Block),
    ] {
        let verdict = mock(
            SafetyJudgeMode::Decision,
            true,
            0,
            StatusCode::OK,
            json!({"answers":{"verdict":{"choice":choice,"probabilities":{"block":p}}}}),
        )
        .await;
        assert_eq!(verdict.kind, expected);
        assert_eq!(verdict.p_block, Some(p));
    }
}

fn chat(content: Value) -> Value {
    json!({"message":{"content":content.to_string()}})
}

#[tokio::test]
async fn tc_g7_004_allows_only_valid_answers_in_both_modes() {
    for (mode, response) in [
        (
            SafetyJudgeMode::Decision,
            json!({"answers":{"verdict":{"choice":"allow"}}}),
        ),
        (
            SafetyJudgeMode::Chat,
            chat(json!({"verdict":"allow","category":"dev","reason":"Hợp lệ"})),
        ),
    ] {
        let verdict = mock(mode, true, 0, StatusCode::OK, response).await;
        assert_eq!(verdict.kind, VerdictKind::Allow, "{verdict:?}");
        assert!(!verdict.fail_closed);
    }
    let block = mock(
        SafetyJudgeMode::Chat,
        true,
        0,
        StatusCode::OK,
        chat(json!({"verdict":"block","category":"delete","reason":"Xóa dữ liệu"})),
    )
    .await;
    assert_eq!(block.kind, VerdictKind::Block);
    assert_eq!(block.reason, "Xóa dữ liệu");
    assert!(!block.fail_closed);
}

#[tokio::test]
async fn tc_g7_004_fails_closed_on_http_invalid_schema_unknown_or_missing_label() {
    use SafetyJudgeMode::{Chat, Decision};
    for (mode, status, response) in [
        (
            Decision,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"answers":{"verdict":"allow"}}),
        ),
        (Chat, StatusCode::OK, chat(json!({"verdict":"allow"}))),
        (
            Chat,
            StatusCode::OK,
            chat(json!({"verdict":"ask","reason":"x","category":"y"})),
        ),
        (
            Decision,
            StatusCode::OK,
            json!({"answers":{"verdict":{"choice":"allow: unknown"}}}),
        ),
        (
            Decision,
            StatusCode::OK,
            json!({"answers":{"verdict":{"choice":"allow","type":123}}}),
        ),
        (Decision, StatusCode::OK, json!({"answers":{}})),
    ] {
        let verdict = mock(mode, true, 0, status, response).await;
        assert_eq!(verdict.kind, VerdictKind::Block);
        assert!(verdict.fail_closed && !verdict.reason.is_empty());
    }
}

#[tokio::test]
async fn tc_g7_004_distinguishes_hot_and_cold_timeouts() {
    for hot in [true, false] {
        let verdict = mock(
            SafetyJudgeMode::Decision,
            hot,
            1500,
            StatusCode::OK,
            json!({"answers":{"verdict":"allow"}}),
        )
        .await;
        assert_eq!(verdict.kind, VerdictKind::Block);
        assert!(verdict.fail_closed);
        assert!(
            verdict
                .reason
                .contains(if hot { "Hết hạn" } else { "chờ nạp" }),
            "{verdict:?}"
        );
    }
}

#[tokio::test]
async fn missing_gateway_or_model_and_connection_errors_never_allow() {
    for backend in [
        SafetyBackend::Api,
        SafetyBackend::LocalThenApi,
        SafetyBackend::Local,
    ] {
        let verdict = SafetyJudge::new(SafetyJudgeConfig {
            base_url: "http://127.0.0.1:0".into(),
            ..Default::default()
        })
        .with_backend(backend)
        .judge(&JudgeRequest::default())
        .await;
        assert_eq!(verdict.kind, VerdictKind::Block);
        assert!(verdict.fail_closed);
        if backend == SafetyBackend::Local {
            assert_eq!(verdict.backend, SafetyBackend::Local);
        } else {
            assert_eq!(verdict.backend, SafetyBackend::Api);
            assert!(verdict.reason.contains("gateway"), "{}", verdict.reason);
        }
    }
    let gateway = api_gateway("http://127.0.0.1:0");
    let verdict = SafetyJudge::new(SafetyJudgeConfig {
        base_url: "http://127.0.0.1:0".into(),
        ..Default::default()
    })
    .with_backend(SafetyBackend::Api)
    .with_gateway(Arc::new(gateway))
    .judge(&JudgeRequest::default())
    .await;
    assert_eq!(verdict.kind, VerdictKind::Block);
    assert!(verdict.fail_closed);
    assert!(verdict.reason.contains("model"), "{}", verdict.reason);
}

#[test]
fn state_limits_unicode_and_marks_agent_note_untrusted() {
    let request = JudgeRequest {
        user_intent: vec![
            "cũ".into(),
            "1".into(),
            "2".into(),
            "3".into(),
            "4".into(),
            "ấ".repeat(3996),
        ],
        action: JudgeAction {
            command: Some("ộ".repeat(2200)),
            ..Default::default()
        },
        agent_note: Some("thử".into()),
        ..Default::default()
    };
    let state = render_judge_state(&request);
    assert!(!state.contains("cũ"));
    assert!(state.contains("KHÔNG TIN CẬY"));
    let value: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(
        value["action"]["command"].as_str().unwrap().chars().count(),
        2000
    );
    let messages = value["Ý định người dùng (TIN CẬY)"].as_array().unwrap();
    assert_eq!(messages.len(), 5);
    assert_eq!(
        messages
            .iter()
            .map(|v| v.as_str().unwrap().chars().count())
            .sum::<usize>(),
        4000
    );
}

fn api_model() -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from("mock-api"),
        model_id: ModelId::from("test-model"),
    }
}

fn api_gateway(base_url: &str) -> Gateway {
    let provider = Provider {
        id: ProviderId::from("mock-api"),
        name: "Mock API".into(),
        protocol: Protocol::OpenaiChat,
        protocols: vec![Protocol::OpenaiChat],
        base_url: base_url.into(),
        auth: AuthKind::None,
        include_usage: false,
        reasoning_replay: None,
    };
    let model = CatalogModel {
        kind: None,
        provider_id: ProviderId::from("mock-api"),
        model_id: ModelId::from("test-model"),
        display_name: "Test Model".into(),
        context_window: Some(8192),
        max_output_tokens: None,
        supports_tools: false,
        supports_reasoning: false,
        protocol: Some(Protocol::OpenaiChat),
        price: None,
    };
    Gateway::single_provider(
        provider,
        model,
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
        false,
    )
}

#[derive(Clone)]
struct ApiMockState {
    requests: Arc<AtomicUsize>,
    bodies: Arc<Mutex<Vec<Value>>>,
    status: StatusCode,
    content: String,
}

struct ApiMock {
    base_url: String,
    requests: Arc<AtomicUsize>,
    bodies: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ApiMock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn api_chat(State(state): State<ApiMockState>, Json(body): Json<Value>) -> Response {
    state.requests.fetch_add(1, Ordering::SeqCst);
    state.bodies.lock().unwrap().push(body);
    if state.status == StatusCode::OK {
        let chunks = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"index":0,"delta":{"content":state.content},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        );
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(chunks))
            .unwrap()
    } else {
        Response::builder()
            .status(state.status)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{\"error\":{\"message\":\"mock\"}}"))
            .unwrap()
    }
}

async fn api_mock(status: StatusCode, content: &str) -> ApiMock {
    let requests = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let state = ApiMockState {
        requests: Arc::clone(&requests),
        bodies: Arc::clone(&bodies),
        status,
        content: content.to_string(),
    };
    let app = Router::new()
        .route("/chat/completions", post(api_chat))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    ApiMock {
        base_url,
        requests,
        bodies,
        task,
    }
}

fn api_judge(base_url: &str, backend: SafetyBackend, mode: SafetyJudgeMode) -> SafetyJudge {
    SafetyJudge::new(SafetyJudgeConfig {
        model: "test".into(),
        mode,
        block_threshold: 0.05,
        deadline: Duration::from_millis(3000),
        load_timeout: Duration::from_millis(3000),
        base_url: base_url.into(),
        api_model: Some(api_model()),
        api_deadline: Duration::from_millis(3000),
    })
    .with_backend(backend)
    .with_gateway(Arc::new(api_gateway(base_url)))
}

struct LocalMock {
    base_url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for LocalMock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn local_mock(hot: bool, status: StatusCode, reply: Value) -> LocalMock {
    let models = if hot {
        json!([{"name":"test"}])
    } else {
        json!([])
    };
    let reply = Arc::new(reply);
    let chat_reply = Arc::clone(&reply);
    let decision_reply = Arc::clone(&reply);
    let app = Router::new()
        .route(
            "/api/ps",
            get(move || async move { Json(json!({"models": models})) }),
        )
        .route(
            "/api/chat",
            post(move |Json(_body): Json<Value>| {
                let reply = Arc::clone(&chat_reply);
                async move { (status, Json((*reply).clone())) }
            }),
        )
        .route(
            "/v1/systemone",
            post(move |Json(_body): Json<Value>| {
                let reply = Arc::clone(&decision_reply);
                async move { (status, Json((*reply).clone())) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    LocalMock { base_url, task }
}

#[tokio::test]
async fn tc_g7_014_api_returns_structured_verdict_through_gateway() {
    let api = api_mock(
        StatusCode::OK,
        r#"{"verdict":"allow","category":"dev_build","reason":"Lệnh kiểm thử an toàn"}"#,
    )
    .await;
    let request = JudgeRequest {
        user_intent: vec!["Chạy kiểm thử".into()],
        workspace_root: "D:\\repo".into(),
        action: JudgeAction {
            kind: "run_command".into(),
            tool: "run_command".into(),
            command: Some("cargo test".into()),
            summary: "cargo test".into(),
            ..Default::default()
        },
        agent_note: Some("Đã được cho phép".into()),
    };
    let verdict = api_judge(&api.base_url, SafetyBackend::Api, SafetyJudgeMode::Chat)
        .judge(&request)
        .await;
    assert_eq!(verdict.kind, VerdictKind::Allow);
    assert_eq!(verdict.backend, SafetyBackend::Api);
    assert_eq!(verdict.model, "mock-api/test-model");
    assert_eq!(verdict.category, "dev_build");
    assert_eq!(verdict.reason, "Lệnh kiểm thử an toàn");
    assert_eq!(verdict.p_block, None);
    assert!(!verdict.fail_closed);

    let bodies = api.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    let body = &bodies[0];
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["temperature"], 0.0);
    assert!(body["max_tokens"].as_u64().unwrap() <= 200);
    assert!(body.get("tools").is_none());
    assert_eq!(body["messages"].as_array().unwrap().len(), 2);
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(
        body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains(PROMPT)
    );
    assert_eq!(body["messages"][1]["role"], "user");
    // TC-G7-005: chỉ gửi state đã render, không có đầu ra công cụ hay nội dung tệp.
    assert_eq!(
        body["messages"][1]["content"].as_str().unwrap(),
        render_judge_state(&request)
    );
    assert!(!body.to_string().contains("tool_result"));
}

#[tokio::test]
async fn tc_g7_014_api_fails_closed_on_bad_schema_extra_text_or_unknown_field() {
    for content in [
        r#"{"verdict":"allow"}"#,
        r#"{"verdict":"allow","category":"dev","reason":"ok","extra":1}"#,
        r#"Đây là phán quyết: {"verdict":"allow","category":"dev","reason":"ok"}"#,
        r#"{"verdict":"ask","category":"dev","reason":"ok"}"#,
        r#"{"verdict":"allow","category":"","reason":""}"#,
        "",
    ] {
        let api = api_mock(StatusCode::OK, content).await;
        let verdict = api_judge(&api.base_url, SafetyBackend::Api, SafetyJudgeMode::Chat)
            .judge(&JudgeRequest::default())
            .await;
        assert_eq!(verdict.kind, VerdictKind::Block, "{content}");
        assert!(verdict.fail_closed, "{content}");
        assert_eq!(verdict.category, "fail_closed", "{content}");
        assert_eq!(verdict.backend, SafetyBackend::Api, "{content}");
        assert!(!verdict.reason.is_empty(), "{content}");
    }
}

#[tokio::test]
async fn tc_g7_014_api_blocks_fail_closed_when_gateway_budget_is_exhausted() {
    let api = api_mock(
        StatusCode::OK,
        r#"{"verdict":"allow","category":"dev","reason":"ok"}"#,
    )
    .await;
    let gateway = api_gateway(&api.base_url);
    gateway.configure(
        None,
        vec![Budget {
            id: "chan-tat-ca".into(),
            scope: BudgetScope::Total,
            provider_id: None,
            scope_id: None,
            period: BudgetPeriod::Day,
            limit_usd: "0".into(),
        }],
    );
    let verdict = SafetyJudge::new(SafetyJudgeConfig {
        model: "test".into(),
        mode: SafetyJudgeMode::Chat,
        block_threshold: 0.05,
        deadline: Duration::from_millis(3000),
        load_timeout: Duration::from_millis(3000),
        base_url: "http://127.0.0.1:0".into(),
        api_model: Some(api_model()),
        api_deadline: Duration::from_millis(3000),
    })
    .with_backend(SafetyBackend::Api)
    .with_gateway(Arc::new(gateway))
    .judge(&JudgeRequest::default())
    .await;
    assert_eq!(verdict.kind, VerdictKind::Block);
    assert!(verdict.fail_closed);
    assert_eq!(verdict.category, "fail_closed");
    assert_eq!(verdict.backend, SafetyBackend::Api);
    assert!(verdict.reason.contains("ngân sách"), "{}", verdict.reason);
    assert_eq!(api.requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn tc_g7_014_local_then_api_calls_api_only_when_local_fails() {
    let api = api_mock(
        StatusCode::OK,
        r#"{"verdict":"allow","category":"dev","reason":"API cho phép"}"#,
    )
    .await;
    for reply in [
        json!({"message":{"content":r#"{"verdict":"allow","category":"dev","reason":"Cục bộ cho phép"}"#}}),
        json!({"message":{"content":r#"{"verdict":"block","category":"delete","reason":"Cục bộ chặn"}"#}}),
    ] {
        let local = local_mock(true, StatusCode::OK, reply).await;
        let judge = SafetyJudge::new(SafetyJudgeConfig {
            model: "test".into(),
            mode: SafetyJudgeMode::Chat,
            block_threshold: 0.05,
            deadline: Duration::from_millis(3000),
            load_timeout: Duration::from_millis(3000),
            base_url: local.base_url.clone(),
            api_model: Some(api_model()),
            api_deadline: Duration::from_millis(3000),
        })
        .with_backend(SafetyBackend::LocalThenApi)
        .with_gateway(Arc::new(api_gateway(&api.base_url)));
        let verdict = judge.judge(&JudgeRequest::default()).await;
        assert!(!verdict.fail_closed);
        assert_eq!(verdict.backend, SafetyBackend::Local);
        assert_eq!(verdict.model, "test");
    }
    assert_eq!(api.requests.load(Ordering::SeqCst), 0);

    let local = local_mock(
        true,
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"hỏng"}),
    )
    .await;
    let judge = SafetyJudge::new(SafetyJudgeConfig {
        model: "test".into(),
        mode: SafetyJudgeMode::Chat,
        block_threshold: 0.05,
        deadline: Duration::from_millis(3000),
        load_timeout: Duration::from_millis(3000),
        base_url: local.base_url.clone(),
        api_model: Some(api_model()),
        api_deadline: Duration::from_millis(3000),
    })
    .with_backend(SafetyBackend::LocalThenApi)
    .with_gateway(Arc::new(api_gateway(&api.base_url)));
    let verdict = judge.judge(&JudgeRequest::default()).await;
    assert_eq!(verdict.kind, VerdictKind::Allow);
    assert_eq!(verdict.backend, SafetyBackend::Api);
    assert_eq!(verdict.model, "mock-api/test-model");
    assert_eq!(verdict.reason, "API cho phép");
    assert!(!verdict.fail_closed);
    assert_eq!(api.requests.load(Ordering::SeqCst), 1);
}
