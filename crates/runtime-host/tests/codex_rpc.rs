mod common;

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::json;
use std::{path::Path, process::Command, time::Duration};

#[test]
fn codex_is_a_builtin_and_never_inherits_an_openai_api_key() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let providers = host.request("providers/list", json!({}));
    assert!(
        providers["result"]["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "openai-codex" && p["builtin"] == true)
    );
    host.request(
        "debug/set_test_credential",
        json!({"provider_id":"openai","value":"api-canary"}),
    );
    let status = host.request("credentials/status", json!({}));
    let status = status["result"].as_array().unwrap();
    for (id, expected) in [("openai", true), ("openai-codex", false)] {
        assert!(
            status
                .iter()
                .any(|s| s["provider_id"] == id && s["has_key"] == expected)
        );
    }
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
#[ignore = "compiles a local Codex stdio fixture using the repo Bun toolchain"]
fn codex_sign_in_catalog_quota_chat_and_logout_are_isolated() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "wind-fixture-contents")]);
    let fallback = MockProvider::start(vec![MockStep::Text("unexpected paid request".into())]);
    profile.write_catalog(&[("mock".to_string(), fallback.port)]);
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let file = profile
        .root()
        .join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new("bun")
        .current_dir(repo)
        .args([
            "build",
            "--compile",
            "crates/runtime-host/tests/fixtures/codex-server.js",
            "--outfile",
        ])
        .arg(&file)
        .status()
        .expect("Bun");
    assert!(build.success() && file.is_file());
    let mut host = HostProcess::spawn_with_env(
        &profile,
        true,
        &[
            ("PATH", profile.root().display().to_string()),
            ("OPENAI_API_KEY", "api-canary".into()),
            ("CODEX_API_KEY", "api-canary".into()),
        ],
    );
    host.initialize();
    let provider = json!({"provider_id":"openai-codex"});
    let sign_in = host.request(
        "credentials/prompt",
        json!({"provider_id":"openai-codex","parent_hwnd":0}),
    );
    assert_eq!(sign_in["result"]["stored"], true, "{sign_in}");
    assert!(sign_in["result"].get("error_code").is_none(), "{sign_in}");
    let quota = host.request("providers/test", provider.clone());
    assert_eq!(
        quota["result"]["codex_limits"],
        json!([{"used_percent":31,"window_minutes":300}]),
        "{quota}"
    );
    let models = host.request("models/list", json!({}));
    let entries: Vec<_> = models["result"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["provider_id"] == "openai-codex")
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["model_id"], "fixture-gpt");
    assert_ne!(entries[0]["free"], true);
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session_with(
        &workspace_id,
        json!({"provider_id":"openai-codex","model_id":"fixture-gpt"}),
    );
    host.prompt(&session, "ping");
    let completed = host.wait_for_turn_completed(&session, Duration::from_secs(30));
    let received = serde_json::to_string(&host.received_frames()).unwrap();
    assert!(received.contains("codex-stdio-ok"), "{completed}");
    assert!(!received.contains("private-canary") && !received.contains("api-canary"));
    host.request(
        "debug/set_test_credential",
        json!({"provider_id":"mock","value":"good-key"}),
    );
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    let chain = json!([{"provider_id":"mock","model_id":"mock"}]);
    settings["enabled_paid_models"] = chain.clone();
    settings["routing"] = json!({"free_first":false,"fallback_chain":chain,
        "breaker":{"failures":5,"window_s":60,"cooldown_s":60}});
    let saved = host.request("settings/update", json!({"settings":settings}));
    assert!(saved.get("error").is_none(), "{saved}");
    for code in ["usageLimitExceeded", "rateLimitExceeded"] {
        std::fs::write(profile.root().join("catalog/codex/quota-exhausted"), code).unwrap();
        host.prompt(&session, "quota");
        let failed = host.wait_for_turn_completed(&session, Duration::from_secs(30));
        assert_eq!(failed["params"]["update"]["state"], "failed", "{failed}");
        if code == "usageLimitExceeded" {
            assert!(failed.to_string().contains("hạn mức Codex"), "{failed}");
        }
        assert!(!failed.to_string().contains("private-canary"));
        assert!(
            fallback.requests().is_empty(),
            "subscription fell back to API"
        );
    }
    let slot = profile.root().join("catalog/codex/fixture-account");
    std::fs::write(&slot, "apiKey").unwrap();
    let probe = host.request("providers/test", provider.clone());
    assert_eq!(probe["result"]["error_code"], "auth");
    std::fs::write(slot, "chatgpt").unwrap();
    let logout = host.request("credentials/delete", provider);
    assert!(logout.get("error").is_none(), "{logout}");
    let models = host.request("models/list", json!({}));
    assert!(
        !models["result"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["provider_id"] == "openai-codex")
    );
    assert_eq!(host.shutdown().code(), Some(0));
}
