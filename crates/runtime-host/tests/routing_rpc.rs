mod common;

use std::time::Duration;

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::json;

#[test]
fn budgets_status_reads_settings_and_the_persistent_ledger() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    let mut updated = settings;
    updated["budgets"] = json!([{
        "id": "daily",
        "scope": "total",
        "period": "day",
        "limit_usd": "5.25"
    }]);
    let saved = host.request("settings/update", json!({ "settings": updated }));
    assert!(saved.get("error").is_none(), "{saved}");

    let status = host.request("budgets/status", json!({}));
    let budgets = status["result"]["budgets"].as_array().expect("budgets");
    assert_eq!(budgets.len(), 1, "{status}");
    assert_eq!(budgets[0]["id"], "daily");
    assert_eq!(budgets[0]["limit_usd"], "5.25");
    assert_eq!(budgets[0]["spent_usd"], "0");
    assert_eq!(budgets[0]["reserved_usd"], "0");
    assert_eq!(budgets[0]["state"], "ok");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn providers_test_probes_a_real_openai_compatible_endpoint() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();

    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "good-key" }),
    );
    let ok = host.request("providers/test", json!({ "provider_id": "mock" }));
    assert_eq!(ok["result"]["ok"], true, "{ok}");
    assert!(ok["result"]["latency_ms"].as_u64().is_some(), "{ok}");
    assert!(ok["result"].get("error_code").is_none(), "{ok}");

    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "bad-key" }),
    );
    let unauthorized = host.request("providers/test", json!({ "provider_id": "mock" }));
    assert_eq!(unauthorized["result"]["ok"], false, "{unauthorized}");
    assert_eq!(
        unauthorized["result"]["error_code"], "auth",
        "{unauthorized}"
    );
    let frames = serde_json::to_string(&host.received_frames()).expect("frames");
    assert!(!frames.contains("bad-key"), "the key leaked into a frame");
    assert!(!frames.contains("good-key"), "the key leaked into a frame");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn providers_test_reports_missing_keys_without_a_request() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let result = host.request("providers/test", json!({ "provider_id": "nvidia" }));
    assert_eq!(result["result"]["ok"], false, "{result}");
    assert_eq!(result["result"]["error_code"], "auth", "{result}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn credentials_prompt_trims_rewrites_and_rejects_bad_pastes() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();

    let gemini = format!("AIza{}", "a".repeat(35));
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "gemini", "value": format!("  {gemini}\n") }),
    );
    let trimmed = host.request(
        "credentials/prompt",
        json!({ "provider_id": "gemini", "parent_hwnd": 0 }),
    );
    assert_eq!(trimmed["result"]["stored"], true, "{trimmed}");
    assert!(trimmed["result"].get("error_code").is_none(), "{trimmed}");

    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "nvidia", "value": format!("{0}{0}", "nvapi-abc") }),
    );
    let doubled = host.request(
        "credentials/prompt",
        json!({ "provider_id": "nvidia", "parent_hwnd": 0 }),
    );
    assert_eq!(doubled["result"]["stored"], false, "{doubled}");
    assert_eq!(
        doubled["result"]["error_code"], "doubled_paste",
        "{doubled}"
    );

    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "openrouter", "value": "not-a-key" }),
    );
    let bad = host.request(
        "credentials/prompt",
        json!({ "provider_id": "openrouter", "parent_hwnd": 0 }),
    );
    assert_eq!(bad["result"]["stored"], false, "{bad}");
    assert_eq!(bad["result"]["error_code"], "bad_format", "{bad}");

    let status = host.request("credentials/status", json!({}));
    let statuses = status["result"].as_array().expect("statuses");
    let has_key = |provider: &str| {
        statuses
            .iter()
            .find(|entry| entry["provider_id"] == provider)
            .and_then(|entry| entry["has_key"].as_bool())
            .unwrap_or(false)
    };
    assert!(has_key("gemini"), "{status}");
    assert!(!has_key("nvidia"), "{status}");
    assert!(!has_key("openrouter"), "{status}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn usage_summary_prices_model_groups_from_the_price_table() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        json!({
            "providers": [{
                "id": "mock",
                "name": "Mock",
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{}/v1", mock.port),
                "auth": "bearer",
                "include_usage": false
            }],
            "models": [{
                "provider_id": "mock",
                "model_id": "mock",
                "display_name": "Mock",
                "context_window": 128000,
                "supports_tools": true,
                "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" }
            }]
        })
        .to_string(),
    )
    .expect("write catalog");
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "good-key" }),
    );
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    // A priced fixture, like an API model, requires explicit opt-in.
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["enabled_paid_models"] = json!([{ "provider_id": "mock", "model_id": "mock" }]);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
    host.prompt(&session_id, "Chào.");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(60));

    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let usage = host.request(
            "usage/summary",
            json!({ "from": 0, "to": 9_007_199_254_740_991u64, "group_by": "model" }),
        );
        let groups = usage["result"]["groups"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if let Some(group) = groups.iter().find(|group| group["key"] == "mock/mock") {
            assert_eq!(group["cost_usd"], "0.000013", "{usage}");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "usage row did not appear: {usage}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn credentials_prompt_accepts_a_valid_openrouter_key() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "openrouter", "value": "  sk-or-v1-test  " }),
    );
    let stored = host.request(
        "credentials/prompt",
        json!({ "provider_id": "openrouter", "parent_hwnd": 0 }),
    );
    assert_eq!(stored["result"]["stored"], true, "{stored}");
    assert!(stored["result"].get("error_code").is_none(), "{stored}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn ollama_status_pull_and_auto_model_work_over_rpc() {
    use axum::{
        Router,
        body::Body,
        http::StatusCode,
        response::Response,
        routing::{get, post},
    };

    // Start a local mock Ollama server.
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    let (ollama_base, server_handle) = runtime.block_on(async {
        let app = Router::new()
            .route(
                "/api/version",
                get(|| async {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"version":"0.40.21"}"#))
                        .unwrap()
                }),
            )
            .route(
                "/api/ps",
                get(|| async {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "models": [{
                                    "name": "qwen3:8b",
                                    "model": "qwen3:8b",
                                    "size_vram": 4_294_967_296u64,
                                    "expires_at": "2026-12-08T10:00:00Z"
                                }]
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }),
            )
            .route(
                "/api/tags",
                get(|| async {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "models": [{
                                    "name": "qwen3:8b",
                                    "model": "qwen3:8b",
                                    "size": 4_294_967_296u64
                                }]
                            })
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
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "capabilities": ["completion", "tools", "thinking"],
                                "model_info": { "qwen3.context_length": 40960 }
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }),
            )
            .route(
                "/api/pull",
                post(|| async {
                    let body = format!(
                        "{}\n{}\n{}\n",
                        json!({"status": "pulling manifest"}),
                        json!({"status": "pulling layer", "completed": 256, "total": 512}),
                        json!({"status": "success"})
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/x-ndjson")
                        .body(Body::from(body))
                        .unwrap()
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), handle)
    });

    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![common::tool(
            "read_file",
            json!({ "path": "README.md" }),
        )]),
        MockStep::Text("Đã xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn_with_env(
        &profile,
        true,
        &[
            ("WINDAGENT_TEST_OLLAMA_BASE", ollama_base),
            ("WINDAGENT_TEST_DISABLE_GPU_PROBE", "1".to_string()),
        ],
    );
    host.initialize();

    // 1. ollama/status reports running, version, and /api/ps entries.
    let status = host.request("ollama/status", json!({}));
    assert_eq!(status["result"]["running"], true, "{status}");
    assert_eq!(status["result"]["version"], "0.40.21", "{status}");
    assert_eq!(
        status["result"]["loaded"][0]["model"], "qwen3:8b",
        "{status}"
    );
    assert_eq!(
        status["result"]["loaded"][0]["size_vram_mib"], 4096,
        "{status}"
    );

    // 2. ollama/pull streams host/update ollama_pull progress notifications.
    let pull = host.request("ollama/pull", json!({ "model": "qwen3:8b" }));
    assert!(pull.get("error").is_none(), "{pull}");
    let frames = host.received_frames();
    assert!(
        frames.iter().any(|frame| {
            frame.get("method").and_then(|m| m.as_str()) == Some("host/update")
                && frame["params"]["update"]["type"] == "ollama_pull"
                && frame["params"]["update"]["model"] == "qwen3:8b"
                && frame["params"]["update"]["completed"] == 256
                && frame["params"]["update"]["total"] == 512
        }),
        "expected ollama_pull host/update in {frames:?}"
    );

    // 3. models/list includes discovered Ollama model with local/free/vram_mib/price=None.
    let models = host.request("models/list", json!({}));
    let list = models["result"]["models"].as_array().expect("models");
    let qwen = list
        .iter()
        .find(|entry| entry["provider_id"] == "ollama" && entry["model_id"] == "qwen3:8b")
        .expect("discovered ollama model");
    assert_eq!(qwen["local"], true);
    assert_eq!(qwen["free"], true);
    assert!(qwen.get("price").is_none(), "ollama price must be omitted");
    assert_eq!(qwen["vram_mib"], 4096);
    assert_eq!(qwen["supports_tools"], true);

    // 4. ModelRef::auto() accepted in default_model, session/set_model, and session/prompt.
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "good-key" }),
    );
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["default_model"] = json!({ "provider_id": "auto", "model_id": "auto" });
    settings["enabled_paid_models"] = json!([{ "provider_id": "mock", "model_id": "mock" }]);
    settings["auto_model"] = json!({
        "deadline_ms": 400,
        "tiers": {
            "light": [{ "provider_id": "mock", "model_id": "mock" }],
            "standard": [{ "provider_id": "mock", "model_id": "mock" }],
            "strong": [{ "provider_id": "mock", "model_id": "mock" }]
        }
    });
    let updated = host.request("settings/update", json!({ "settings": settings }));
    assert!(updated.get("error").is_none(), "{updated}");

    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    let set_auto = host.request(
        "session/set_model",
        json!({
            "session_id": session_id,
            "model_ref": { "provider_id": "auto", "model_id": "auto" }
        }),
    );
    assert!(set_auto.get("error").is_none(), "{set_auto}");

    let prompt = host.request(
        "session/prompt",
        json!({
            "session_id": session_id,
            "client_request_id": "auto-req-1",
            "model_ref": { "provider_id": "auto", "model_id": "auto" },
            "content": [{ "type": "text", "text": "Sửa tệp README.md" }]
        }),
    );
    assert!(prompt.get("error").is_none(), "{prompt}");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(60));

    let frames = host.received_frames();
    assert!(
        frames.iter().any(|frame| {
            frame.get("method").and_then(|m| m.as_str()) == Some("session/update")
                && frame["params"]["update"]["type"] == "routing_decided"
                && frame["params"]["update"]["cause"] == "auto"
                && frame["params"]["update"]["chosen"]["provider_id"] == "mock"
                && frame["params"]["update"]["chosen"]["model_id"] == "mock"
        }),
        "expected auto RoutingDecided in {frames:?}"
    );
    // Both tool-call step and final reply used the pinned model.
    assert_eq!(mock.requests().len(), 2);

    assert_eq!(host.shutdown().code(), Some(0));
    server_handle.abort();
}

#[test]
fn usage_calls_lists_recent_api_calls_and_error_details() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();

    // 1. Failing probe (missing/invalid key) must be logged with clear error details.
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "bad-key" }),
    );
    let bad = host.request("providers/test", json!({ "provider_id": "mock" }));
    assert_eq!(bad["result"]["ok"], false, "{bad}");

    // 2. Successful probe must also be logged.
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "good-key" }),
    );
    let ok = host.request("providers/test", json!({ "provider_id": "mock" }));
    assert_eq!(ok["result"]["ok"], true, "{ok}");

    // 3. Query all calls for mock provider.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let all = host.request(
        "usage/calls",
        json!({
            "from": now.saturating_sub(60_000),
            "to": now + 60_000,
            "provider_id": "mock",
            "only_errors": false,
            "limit": 20
        }),
    );
    assert!(all.get("error").is_none(), "{all}");
    assert_eq!(all["result"]["total"], 2, "{all}");
    assert_eq!(all["result"]["error_count"], 1, "{all}");
    let calls = all["result"]["calls"].as_array().expect("calls");
    assert_eq!(calls.len(), 2, "{all}");
    assert_eq!(calls[0]["ok"], true);
    assert_eq!(calls[0]["source"], "probe");
    assert_eq!(calls[1]["ok"], false);
    assert_eq!(calls[1]["error_code"], "auth");
    let err_text = calls[1]["error"].as_str().expect("detailed error text");
    assert!(err_text.contains("401/403"), "{err_text}");

    // 4. Filter only_errors=true returns only the failing call while preserving counts.
    let only_err = host.request(
        "usage/calls",
        json!({
            "from": now.saturating_sub(60_000),
            "to": now + 60_000,
            "provider_id": "mock",
            "only_errors": true,
            "limit": 20
        }),
    );
    assert!(only_err.get("error").is_none(), "{only_err}");
    assert_eq!(only_err["result"]["total"], 2, "{only_err}");
    assert_eq!(only_err["result"]["error_count"], 1, "{only_err}");
    let err_calls = only_err["result"]["calls"].as_array().expect("err calls");
    assert_eq!(err_calls.len(), 1, "{only_err}");
    assert_eq!(err_calls[0]["ok"], false);
    assert_eq!(err_calls[0]["error_code"], "auth");

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn gateway_diagnostics_and_clear_quarantine_rpc() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();

    let diagnostics = host.request("gateway/diagnostics", json!({}));
    assert!(diagnostics.get("error").is_none(), "{diagnostics}");
    let result = &diagnostics["result"];
    assert!(result["policy"].get("max_derived_candidates").is_some());
    assert!(result["counters"].get("calls_total").is_some());
    assert!(result["models"].is_array(), "{diagnostics}");
    assert!(result["providers"].is_array(), "{diagnostics}");
    assert!(result["rate_limits"].is_array(), "{diagnostics}");
    assert!(result["recent_events"].is_array(), "{diagnostics}");

    let cleared = host.request("gateway/clear_quarantine", json!({ "provider_id": "mock" }));
    assert_eq!(cleared["result"]["cleared"], true, "{cleared}");
    let idempotent = host.request(
        "gateway/clear_quarantine",
        json!({ "provider_id": "unknown-provider" }),
    );
    assert_eq!(idempotent["result"]["cleared"], true, "{idempotent}");
    let bad = host.request("gateway/clear_quarantine", json!({}));
    assert!(bad.get("error").is_some(), "{bad}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn settings_update_hot_reloads_gateway_policy_live() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();

    let before = host.request("gateway/diagnostics", json!({}));
    assert_eq!(before["result"]["policy"]["max_derived_candidates"], 12);
    assert_eq!(before["result"]["policy"]["max_inflight_per_provider"], 4);
    assert!(before["result"].get("uptime_ms").is_some());

    let current = host.request("settings/get", json!({}));
    let mut settings = current["result"]["settings"].clone();
    settings["routing"] = json!({
        "free_first": true,
        "fallback_chain": [],
        "breaker": { "failures": 5, "window_s": 60, "cooldown_s": 60 },
        "policy": {
            "auth_quarantine_cooldown_s": 120,
            "quota_quarantine_cooldown_s": 30,
            "max_derived_candidates": 9,
            "all_blocked_wait_ms": 1500,
            "adaptive_pacing": false,
            "pacing_interval_ms": 25,
            "max_inflight_per_provider": 6,
            "quality_guard": false
        }
    });
    let updated = host.request("settings/update", json!({ "settings": settings }));
    assert!(updated.get("error").is_none(), "{updated}");

    let after = host.request("gateway/diagnostics", json!({}));
    assert_eq!(
        after["result"]["policy"]["auth_quarantine_cooldown_ms"],
        120_000
    );
    assert_eq!(
        after["result"]["policy"]["quota_quarantine_cooldown_ms"],
        30_000
    );
    assert_eq!(after["result"]["policy"]["max_derived_candidates"], 9);
    assert_eq!(after["result"]["policy"]["all_blocked_wait_ms"], 1_500);
    assert_eq!(after["result"]["policy"]["adaptive_pacing"], false);
    assert_eq!(after["result"]["policy"]["pacing_interval_ms"], 25);
    assert_eq!(after["result"]["policy"]["max_inflight_per_provider"], 6);
    assert_eq!(after["result"]["policy"]["quality_guard"], false);

    assert_eq!(host.shutdown().code(), Some(0));
}
