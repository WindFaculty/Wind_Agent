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
