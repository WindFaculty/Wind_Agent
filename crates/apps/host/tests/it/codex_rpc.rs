use crate::common;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};
use std::{path::Path, process::Command, time::Duration};

#[test]
fn codex_is_a_builtin_and_never_inherits_an_openai_api_key() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let providers = client.call("provider.list", json!({}));
    assert!(
        providers["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["provider_id"] == "openai-codex" && p["builtin"] == true)
    );
    client.store_key("openai", "api-canary");
    let status = client.call("credential.status", json!({}));
    let status = status["items"].as_array().unwrap();
    for (id, expected) in [("openai", true), ("openai-codex", false)] {
        assert!(
            status
                .iter()
                .any(|s| s["provider_id"] == id && s["has_key"] == expected)
        );
    }
    client.close();
}

/// Puts a signed-out Codex stand-in on the host's PATH.
fn codex_fixture(profile: &ProfileFixture) -> [(&'static str, String); 3] {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let file = profile
        .root()
        .join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new("bun")
        .current_dir(repo)
        .args([
            "build",
            "--compile",
            "crates/apps/host/tests/fixtures/codex-server.js",
            "--outfile",
        ])
        .arg(&file)
        .status()
        .expect("Bun");
    assert!(build.success() && file.is_file());
    [
        ("PATH", profile.root().display().to_string()),
        ("OPENAI_API_KEY", "api-canary".into()),
        ("CODEX_API_KEY", "api-canary".into()),
    ]
}

#[test]
#[ignore = "compiles a local Codex stdio fixture using the repo Bun toolchain"]
fn codex_sign_in_catalog_quota_chat_and_logout_are_isolated() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "wind-fixture-contents")]);
    let fallback = MockProvider::start(vec![MockStep::Text("unexpected paid request".into())]);
    profile.write_catalog(&[("mock".to_string(), fallback.port)]);
    let (mut client, _) = Client::open_with_env(&profile, &codex_fixture(&profile));
    let provider = json!({"provider_id":"openai-codex"});
    let sign_in = client.call(
        "credential.prompt",
        json!({"provider_id":"openai-codex","parent_hwnd":0}),
    );
    assert_eq!(sign_in["stored"], true, "{sign_in}");
    assert!(sign_in["error_code"].is_null(), "{sign_in}");
    let quota = client.call("provider.test", provider.clone());
    assert_eq!(
        quota["codex_limits"],
        json!([{"used_percent":31,"window_minutes":300}]),
        "{quota}"
    );
    let models = client.call("model.list", json!({}));
    let entries: Vec<_> = models["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["provider_id"] == "openai-codex")
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["model_id"], "fixture-gpt");
    assert_ne!(entries[0]["free"], true);
    let workspace_id = client.open_workspace(workspace.path());
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": {"provider_id":"openai-codex","model_id":"fixture-gpt"},
        }),
    );
    let session = created["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let completed = client.talk(&session, "ping");
    let received = serde_json::to_string(&client.host.received_frames()).unwrap();
    assert!(received.contains("codex-stdio-ok"), "{completed}");
    assert!(!received.contains("private-canary") && !received.contains("api-canary"));
    client.store_key("mock", "good-key");
    client.call(
        "model.enabled.set",
        json!({
            "provider_id": "mock",
            "models": [{"model_id":"mock","enabled":true}],
        }),
    );
    let current = client.call("setting.get", json!({}));
    let chain = json!([{"provider_id":"mock","model_id":"mock"}]);
    client.call(
        "setting.update",
        json!({
            "expected_revision": current["setting"]["revision"],
            "routing": {
                "free_first": false,
                "fallback_chain": chain,
                "breaker": {"failures":5,"window_ms":60_000,"cooldown_ms":60_000}
            }
        }),
    );
    for code in ["usageLimitExceeded", "rateLimitExceeded"] {
        std::fs::write(profile.root().join("catalog/codex/quota-exhausted"), code).unwrap();
        let turn_id = client.prompt(&session, "quota");
        let failed = client.wait_for_turn_end(&session, &turn_id, Duration::from_secs(30));
        assert_eq!(failed["state"], "failed", "{failed}");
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
    let probe = client.call("provider.test", provider.clone());
    assert_eq!(probe["error_code"], "auth", "{probe}");
    std::fs::write(slot, "chatgpt").unwrap();
    client.call("credential.delete", provider);
    let models = client.call("model.list", json!({}));
    assert!(
        !models["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["provider_id"] == "openai-codex")
    );
    client.close();
}

#[test]
#[ignore = "compiles a local Codex stdio fixture using the repo Bun toolchain"]
fn v4_shows_the_codex_account_and_its_models_while_signed_in() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open_with_env(&profile, &codex_fixture(&profile));
    let codex = json!({ "provider_id": "openai-codex" });
    let provider = |client: &mut Client| -> Value {
        let listed = client.call("provider.list", json!({}));
        listed["items"]
            .as_array()
            .expect("providers")
            .iter()
            .find(|item| item["provider_id"] == "openai-codex")
            .expect("codex")
            .clone()
    };
    let before = provider(&mut client);
    assert_eq!(before["auth"], "account", "{before}");
    assert_eq!(before["credential_saved"], false, "{before}");

    let signed_in = client.call("credential.prompt", codex.clone());
    assert_eq!(signed_in["stored"], true, "{signed_in}");
    assert!(signed_in["error_code"].is_null(), "{signed_in}");
    let after = provider(&mut client);
    assert_eq!(after["credential_saved"], true, "{after}");
    let models = client.call("model.list", codex.clone());
    assert_eq!(models["items"][0]["model_id"], "fixture-gpt", "{models}");

    let signed_out = client.call("credential.delete", codex.clone());
    assert_eq!(signed_out["has_key"], false, "{signed_out}");
    assert_eq!(provider(&mut client)["credential_saved"], false);
    let models = client.call("model.list", codex);
    assert_eq!(models["items"], json!([]), "{models}");
    client.close();
}
