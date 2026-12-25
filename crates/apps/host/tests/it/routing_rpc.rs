use crate::common;

use std::time::Duration;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::json;
use windagent_runtime_host::{
    base::{paths::HostPaths, settings::default_settings},
    setting,
    state::HostState,
};
use windagent_types::{Profile, ProviderId};

#[test]
fn budgets_status_reads_settings_and_the_persistent_ledger() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let current = client.call("setting.get", json!({}));
    client.call(
        "setting.update",
        json!({
            "expected_revision": current["setting"]["revision"],
            "budget": {
                "items": [{
                    "budget_id": "daily",
                    "scope": "total",
                    "period": "day",
                    "limit_usd": "5.25"
                }]
            }
        }),
    );

    let status = client.call("usage.budget.get", json!({}));
    let budgets = status["items"].as_array().expect("budgets");
    assert_eq!(budgets.len(), 1, "{status}");
    assert_eq!(budgets[0]["budget_id"], "daily");
    assert_eq!(budgets[0]["limit_usd"], "5.25");
    assert_eq!(budgets[0]["spent_usd"], "0");
    assert_eq!(budgets[0]["reserved_usd"], "0");
    assert_eq!(budgets[0]["state"], "ok");
    client.close();
}

#[test]
fn providers_test_probes_a_real_openai_compatible_endpoint() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let (mut client, _) = Client::open(&profile);

    client.store_key("mock", "good-key");
    let ok = client.call("provider.test", json!({ "provider_id": "mock" }));
    assert_eq!(ok["ok"], true, "{ok}");
    assert!(ok["latency_ms"].as_u64().is_some(), "{ok}");
    assert!(ok.get("error_code").is_none(), "{ok}");

    client.store_key("mock", "bad-key");
    let unauthorized = client.call("provider.test", json!({ "provider_id": "mock" }));
    assert_eq!(unauthorized["ok"], false, "{unauthorized}");
    assert_eq!(unauthorized["error_code"], "auth", "{unauthorized}");
    let frames = serde_json::to_string(&client.host.received_frames()).expect("frames");
    assert!(!frames.contains("bad-key"), "the key leaked into a frame");
    assert!(!frames.contains("good-key"), "the key leaked into a frame");
    client.close();
}

#[test]
fn providers_test_reports_missing_keys_without_a_request() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let result = client.call("provider.test", json!({ "provider_id": "nvidia" }));
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error_code"], "auth", "{result}");
    client.close();
}

#[test]
fn credentials_prompt_trims_rewrites_and_rejects_bad_pastes() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);

    let gemini = format!("AIza{}", "a".repeat(35));
    let trimmed = client.type_key("gemini", &format!("  {gemini}\n"));
    assert_eq!(trimmed["stored"], true, "{trimmed}");
    assert!(trimmed.get("error_code").is_none(), "{trimmed}");

    let doubled = client.type_key("nvidia", &format!("{0}{0}", "nvapi-abc"));
    assert_eq!(doubled["stored"], false, "{doubled}");
    assert_eq!(doubled["error_code"], "doubled_paste", "{doubled}");

    let bad = client.type_key("openrouter", "not-a-key");
    assert_eq!(bad["stored"], false, "{bad}");
    assert_eq!(bad["error_code"], "bad_format", "{bad}");

    let status = client.call("credential.status", json!({}));
    let statuses = status["items"].as_array().expect("statuses");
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
    client.close();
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
                "auth": "none",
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
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    // A priced fixture, like an API model, requires explicit opt-in.
    client.call(
        "model.enabled.set",
        json!({
            "provider_id": "mock",
            "models": [{ "model_id": "mock", "enabled": true }]
        }),
    );
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Chào.");
    client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));

    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let usage = client.call(
            "usage.summary",
            json!({ "from_ms": 0, "to_ms": 9_007_199_254_740_991u64 }),
        );
        let models = usage["models"].as_array().cloned().unwrap_or_default();
        if let Some(group) = models
            .iter()
            .find(|group| group["provider_id"] == "mock" && group["model_id"] == "mock")
        {
            assert_eq!(group["totals"]["cost_usd"], "0.000013", "{usage}");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "usage row did not appear: {usage}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    client.close();
}

#[test]
fn credentials_prompt_accepts_a_valid_openrouter_key() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let stored = client.type_key("openrouter", "  sk-or-v1-test  ");
    assert_eq!(stored["stored"], true, "{stored}");
    assert!(stored.get("error_code").is_none(), "{stored}");
    client.close();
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
        let server = windagent_testkit::TestServer::start(app).await;
        (server.base_url.clone(), server)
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

    let (mut client, _) = Client::open_with_env(
        &profile,
        &[
            ("WINDAGENT_TEST_OLLAMA_BASE", ollama_base),
            ("WINDAGENT_TEST_DISABLE_GPU_PROBE", "1".to_string()),
        ],
    );

    // 1. model.local.status reports running, version, and /api/ps entries.
    let status = client.call("model.local.status", json!({}));
    assert_eq!(status["running"], true, "{status}");
    assert_eq!(status["version"], "0.40.21", "{status}");
    assert_eq!(status["loaded"][0]["model"], "qwen3:8b", "{status}");
    assert_eq!(status["loaded"][0]["size_vram_mib"], 4096, "{status}");

    // 2. model.local.pull is a job that reports how far the download is.
    let started = client.call("model.local.pull", json!({ "model": "qwen3:8b" }));
    let pulled = client.wait_job(&started);
    assert_eq!(pulled["state"], "succeeded", "{pulled}");
    assert_eq!(pulled["progress"]["done"], 256, "{pulled}");
    assert_eq!(pulled["progress"]["total"], 512, "{pulled}");

    // 3. model.list includes discovered Ollama model with local/free/vram_mib/price=None.
    let models = client.call("model.list", json!({}));
    let list = models["items"].as_array().expect("models");
    let qwen = list
        .iter()
        .find(|entry| entry["provider_id"] == "ollama" && entry["model_id"] == "qwen3:8b")
        .expect("discovered ollama model");
    assert_eq!(qwen["local"], true);
    assert_eq!(qwen["free"], true);
    assert!(qwen.get("price").is_none(), "ollama price must be omitted");
    assert_eq!(qwen["vram_mib"], 4096);
    assert_eq!(qwen["supports_tools"], true);

    // 4. ModelRef::auto() accepted by session.config.set and turn.start.
    client.store_key("mock", "good-key");
    let auto = json!({ "provider_id": "auto", "model_id": "auto" });
    let mock_model = json!([{ "provider_id": "mock", "model_id": "mock" }]);
    client.call(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [{ "model_id": "mock", "enabled": true }] }),
    );
    client.call(
        "model.auto.set",
        json!({
            "enabled": true,
            "mode": "tiers",
            "tiers": {
                "light": mock_model,
                "standard": mock_model,
                "strong": mock_model,
                "fallback": []
            },
            "rules": [],
            "otherwise": { "kind": "tiers" },
            "deadline_ms": 400
        }),
    );

    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let configured = client.call(
        "session.config.set",
        json!({ "session_id": session_id, "model_ref": auto }),
    );
    assert_eq!(configured["model_ref"], auto, "{configured}");

    let started = client.call(
        "turn.start",
        json!({
            "session_id": session_id,
            "model_ref": auto,
            "content": [{ "type": "text", "text": "Sửa tệp README.md" }]
        }),
    );
    let turn_id = started["turn"]["turn_id"].as_str().expect("turn id");
    client.wait_for_turn_end(&session_id, turn_id, Duration::from_secs(60));

    let events = client.topic_events(&session_topic);
    assert!(
        events.iter().any(|event| {
            event["type"] == "routing.decided"
                && event["data"]["cause"] == "auto"
                && event["data"]["chosen"]["provider_id"] == "mock"
                && event["data"]["chosen"]["model_id"] == "mock"
        }),
        "expected an automatic routing decision in {events:?}"
    );
    // Both tool-call step and final reply used the pinned model.
    assert_eq!(mock.requests().len(), 2);

    client.close();
    drop(server_handle);
}

#[test]
fn usage_calls_lists_recent_api_calls_and_error_details() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let (mut client, _) = Client::open(&profile);

    // 1. Failing probe (missing/invalid key) must be logged with clear error details.
    client.store_key("mock", "bad-key");
    let bad = client.call("provider.test", json!({ "provider_id": "mock" }));
    assert_eq!(bad["ok"], false, "{bad}");

    // 2. Successful probe must also be logged.
    client.store_key("mock", "good-key");
    let ok = client.call("provider.test", json!({ "provider_id": "mock" }));
    assert_eq!(ok["ok"], true, "{ok}");

    // 3. Query all calls for mock provider.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let all = client.call(
        "usage.call.list",
        json!({
            "from_ms": now.saturating_sub(60_000),
            "to_ms": now + 60_000,
            "provider_id": "mock",
            "limit": 20
        }),
    );
    assert_eq!(all["total"], 2, "{all}");
    assert_eq!(all["errors"], 1, "{all}");
    let calls = all["items"].as_array().expect("calls");
    assert_eq!(calls.len(), 2, "{all}");
    assert_eq!(calls[0]["ok"], true);
    assert_eq!(calls[0]["caller"]["kind"], "system");
    assert_eq!(calls[1]["ok"], false);
    assert_eq!(calls[1]["error_code"], "provider_auth");
    let err_text = calls[1]["error"].as_str().expect("detailed error text");
    assert!(err_text.contains("401/403"), "{err_text}");

    // 4. Failed calls alone.
    let only_err = client.call(
        "usage.call.list",
        json!({
            "from_ms": now.saturating_sub(60_000),
            "to_ms": now + 60_000,
            "provider_id": "mock",
            "ok": false,
            "limit": 20
        }),
    );
    assert_eq!(only_err["total"], 1, "{only_err}");
    assert_eq!(only_err["errors"], 1, "{only_err}");
    let err_calls = only_err["items"].as_array().expect("err calls");
    assert_eq!(err_calls.len(), 1, "{only_err}");
    assert_eq!(err_calls[0]["ok"], false);
    assert_eq!(err_calls[0]["error_code"], "provider_auth");

    client.close();
}

/// Neither has a method in API v4: the gateway shows it to the host alone.
#[tokio::test(flavor = "multi_thread")]
async fn settings_update_hot_reloads_gateway_policy_live() {
    let profile = ProfileFixture::new();
    let root = profile.root();
    let paths = HostPaths::new(
        Profile::Dev,
        root.join("config"),
        root.join("data"),
        root.join("logs"),
    );
    let state = HostState::new(paths.expect("host paths")).expect("host state");

    let before = state.gateway.diagnostics().policy;
    assert_eq!(before.max_derived_candidates, 12);
    assert_eq!(before.max_inflight_per_provider, 4);

    let mut settings = default_settings();
    settings.routing = serde_json::from_value(json!({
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
    }))
    .expect("routing settings");
    setting::ops::update(&state, settings)
        .await
        .expect("save the settings");

    let after = state.gateway.diagnostics().policy;
    assert_eq!(after.auth_quarantine_cooldown_ms, 120_000);
    assert_eq!(after.quota_quarantine_cooldown_ms, 30_000);
    assert_eq!(after.max_derived_candidates, 9);
    assert_eq!(after.all_blocked_wait_ms, 1_500);
    assert!(!after.adaptive_pacing);
    assert_eq!(after.pacing_interval_ms, 25);
    assert_eq!(after.max_inflight_per_provider, 6);
    assert!(!after.quality_guard);

    // Clearing a provider that was never blocked is not an error.
    for provider in ["mock", "unknown-provider"] {
        state
            .gateway
            .clear_provider_quarantine(&ProviderId::from(provider))
            .await
            .expect("nothing to clear");
    }
    state.shutdown().await;
}
