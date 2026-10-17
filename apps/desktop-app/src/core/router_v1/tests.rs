//! Unit tests for the V1 router administration module. Every test drives the
//! real `AppCore` over a temp workspace; the OS credential store is touched
//! only by the credential tests, which use a unique alias and clean up.

use serde_json::{json, Value};

use super::*;

fn temp_core() -> (tempfile::TempDir, AppCore) {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();
    (dir, core)
}

fn save(core: &mut AppCore, id: &str, kind: &str, endpoint: &str) -> ProviderDetailDto {
    core.router_provider_save_v1(&ProviderSaveQuery {
        provider_id: id.to_string(),
        label: id.to_string(),
        kind: kind.to_string(),
        endpoint: endpoint.to_string(),
        enabled: true,
    })
    .unwrap()
}

fn read_config(core: &AppCore) -> Value {
    let text = std::fs::read_to_string(core.router_config_path_v1().unwrap()).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn save_writes_a_multi_provider_config_and_preserves_operator_sections() {
    let (dir, mut core) = temp_core();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(
        dir.path().join("config").join("router.json"),
        r#"{"service":{"token":"operator-token"},"providers":[]}"#,
    )
    .unwrap();

    let openrouter = save(&mut core, "openrouter", "openrouter", "");
    assert_eq!(openrouter.provider.kind, "openrouter");
    assert_eq!(openrouter.provider.model_count, 1);
    assert_eq!(openrouter.models.len(), 1);
    assert!(!openrouter.models[0].id.is_empty());

    let anthropic = save(
        &mut core,
        "anthropic",
        "anthropic",
        "https://api.anthropic.com/v1",
    );
    assert_eq!(anthropic.provider.kind, "anthropic");
    assert_eq!(anthropic.provider.label, "anthropic");

    let config = read_config(&core);
    assert_eq!(
        config["service"]["token"], "operator-token",
        "a section this module does not own must survive a save"
    );
    let providers = config["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 2);
    assert_eq!(providers[0]["id"], "openrouter");
    assert_eq!(providers[0]["provider"], "openrouter");
    assert_eq!(providers[0]["protocol"], "openrouter");
    assert_eq!(providers[0]["endpoint"], DEFAULT_OPENROUTER_ENDPOINT);
    assert_eq!(providers[0]["credential_ref"], "secret://openrouter");
    assert_eq!(providers[1]["id"], "anthropic");
    assert_eq!(providers[1]["endpoint"], "https://api.anthropic.com/v1");
    assert!(
        providers
            .iter()
            .all(|layer| layer["model"].as_str().is_some_and(|m| !m.is_empty())),
        "the production ProviderLayer requires a non-empty model: {providers:?}"
    );

    let summaries = core.router_providers_v1().unwrap();
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0].id, "openrouter");
    assert_eq!(summaries[0].label, "OpenRouter");
    assert_eq!(summaries[1].id, "anthropic");
    assert_eq!(summaries[1].label, "anthropic");
    assert_eq!(summaries[1].kind, "anthropic");
    assert!(summaries.iter().all(|summary| summary.health == "unknown"));
}

#[test]
fn save_rejects_unmappable_kinds_and_invalid_input() {
    let (_dir, mut core) = temp_core();
    let base = |kind: &str| ProviderSaveQuery {
        provider_id: "acme".to_string(),
        label: "Acme".to_string(),
        kind: kind.to_string(),
        endpoint: "https://api.acme.example/v1".to_string(),
        enabled: true,
    };

    let google = core.router_provider_save_v1(&base("google")).unwrap_err();
    assert!(
        google.to_string().contains("INVALID") && google.to_string().contains("google"),
        "google must be a typed INVALID rejection: {google}"
    );
    assert!(core.router_provider_save_v1(&base("bogus")).is_err());
    assert!(
        core.router_provider_save_v1(&ProviderSaveQuery {
            enabled: false,
            ..base("custom")
        })
        .is_err(),
        "a disabled provider cannot be represented by the production schema"
    );
    assert!(core
        .router_provider_save_v1(&ProviderSaveQuery {
            provider_id: "Has Space".to_string(),
            ..base("custom")
        })
        .is_err());
    assert!(core
        .router_provider_save_v1(&ProviderSaveQuery {
            label: "   ".to_string(),
            ..base("custom")
        })
        .is_err());
    assert!(
        core.router_provider_save_v1(&ProviderSaveQuery {
            endpoint: "api.acme.example/v1".to_string(),
            ..base("custom")
        })
        .is_err(),
        "a non-http endpoint must be rejected before it reaches the sidecar"
    );
    assert!(
        core.router_provider_save_v1(&ProviderSaveQuery {
            endpoint: String::new(),
            ..base("custom")
        })
        .is_err(),
        "a non-openrouter kind needs an explicit endpoint"
    );
    assert!(
        !core.router_config_path_v1().unwrap().exists(),
        "no rejected save may leave a config file behind"
    );
}

#[test]
fn save_keeps_an_operator_declared_credential_reference() {
    let (dir, mut core) = temp_core();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(
        dir.path().join("config").join("router.json"),
        json!({
            "providers": [{
                "id": "openrouter",
                "provider": "openrouter",
                "protocol": "openrouter",
                "credential_ref": "env://OPENROUTER_API_KEY",
                "model": "model-a",
                "connect_timeout_ms": 1234
            }]
        })
        .to_string(),
    )
    .unwrap();

    save(&mut core, "openrouter", "openrouter", "");
    let layer = &read_config(&core)["providers"][0];
    assert_eq!(
        layer["credential_ref"], "env://OPENROUTER_API_KEY",
        "an operator-declared reference must survive the desktop upsert"
    );
    assert_eq!(
        layer["connect_timeout_ms"], 1234,
        "unowned keys must survive"
    );
    assert_eq!(layer["protocol"], "openrouter");
}

#[test]
fn commands_require_a_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    let error = core.router_providers_v1().unwrap_err();
    assert!(error.to_string().contains("select a workspace first"));
}

#[test]
fn select_moves_the_provider_to_the_front_and_unknown_is_not_found() {
    let (_dir, mut core) = temp_core();
    save(&mut core, "openrouter", "openrouter", "");
    save(
        &mut core,
        "anthropic",
        "anthropic",
        "https://api.anthropic.com/v1",
    );

    assert!(core.router_provider_select_v1("anthropic").unwrap());
    let providers = core.router_providers_v1().unwrap();
    assert_eq!(providers[0].id, "anthropic");
    assert_eq!(providers[1].id, "openrouter");
    assert_eq!(read_config(&core)["providers"][0]["id"], "anthropic");

    let error = core.router_provider_select_v1("nope").unwrap_err();
    assert!(error.to_string().contains("NOT_FOUND"), "{error}");
}

#[test]
fn remove_drops_every_instance_and_credential_but_never_the_last_provider() {
    let (_dir, mut core) = temp_core();
    save(&mut core, "openrouter", "openrouter", "");
    save(
        &mut core,
        "anthropic",
        "anthropic",
        "https://api.anthropic.com/v1",
    );

    assert!(core.router_provider_remove_v1("anthropic").unwrap());
    assert!(!core.router_provider_remove_v1("anthropic").unwrap());
    let providers = core.router_providers_v1().unwrap();
    assert_eq!(providers.len(), 1);

    let error = core.router_provider_remove_v1("openrouter").unwrap_err();
    assert!(error.to_string().contains("INVALID"), "{error}");
    assert_eq!(core.router_providers_v1().unwrap().len(), 1);
}

#[test]
fn provider_get_unknown_is_not_found_and_models_filter_by_provider() {
    let (_dir, mut core) = temp_core();
    let error = core.router_provider_v1("ghost").unwrap_err();
    assert!(error.to_string().contains("NOT_FOUND"), "{error}");
    assert!(
        core.router_models_v1(Some("ghost")).unwrap().is_empty(),
        "an unknown model filter is an empty list, not an error"
    );

    save(&mut core, "openrouter", "openrouter", "");
    let models = core.router_models_v1(Some("openrouter")).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].provider_id, "openrouter");
    assert!(models[0].available);
    assert_eq!(
        models[0].requests, None,
        "unmeasured telemetry is null, not 0"
    );
    assert_eq!(core.router_models_v1(None).unwrap().len(), 1);
}

#[test]
fn probe_maps_a_live_listener_to_healthy_and_a_dead_port_to_offline() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (_dir, mut core) = temp_core();
    save(
        &mut core,
        "local-probe",
        "local",
        &format!("http://127.0.0.1:{port}/v1"),
    );

    let healthy = core.router_provider_probe_v1("local-probe").unwrap();
    assert_eq!(healthy.health, "healthy");
    assert!(healthy.latency_ms.is_some());
    let message = healthy.message.unwrap();
    assert!(
        message.contains("not an API round trip"),
        "the probe must label itself a TCP connect: {message}"
    );

    save(&mut core, "dead-probe", "custom", "http://127.0.0.1:1/v1");
    let offline = core.router_provider_probe_v1("dead-probe").unwrap();
    assert_eq!(offline.health, "offline");
    assert!(offline.latency_ms.is_none());

    let error = core.router_provider_probe_v1("ghost").unwrap_err();
    assert!(error.to_string().contains("NOT_FOUND"), "{error}");
}

#[test]
fn credential_validation_and_unknown_provider_paths_are_typed() {
    let (_dir, mut core) = temp_core();
    save(&mut core, "openrouter", "openrouter", "");
    let request = |provider: &str, alias: &str| CredentialSaveQuery {
        provider_id: provider.to_string(),
        alias: alias.to_string(),
        secret: "sk-test-not-a-real-key".to_string(),
    };

    let unknown = core
        .router_credential_save_v1(&request("ghost", "cred-ghost"))
        .unwrap_err();
    assert!(unknown.to_string().contains("NOT_FOUND"), "{unknown}");
    let bad_alias = core
        .router_credential_save_v1(&request("openrouter", "bad alias"))
        .unwrap_err();
    assert!(bad_alias.to_string().contains("INVALID"), "{bad_alias}");
    let blank = core
        .router_credential_save_v1(&CredentialSaveQuery {
            provider_id: "openrouter".to_string(),
            alias: "cred-blank".to_string(),
            secret: "   ".to_string(),
        })
        .unwrap_err();
    assert!(blank.to_string().contains("INVALID"), "{blank}");
    assert!(core.router_credentials_v1(None).unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn credential_save_stores_only_a_reference_and_delete_is_idempotent() {
    const SECRET: &str = "sk-v1-router-test-secret-material";
    let alias = format!("wind-v1-test-{}", std::process::id());

    let (_dir, mut core) = temp_core();
    save(&mut core, "openrouter", "openrouter", "");
    let summary = core
        .router_credential_save_v1(&CredentialSaveQuery {
            provider_id: "openrouter".to_string(),
            alias: alias.clone(),
            secret: SECRET.to_string(),
        })
        .unwrap();

    // The non-disclosure proof: the secret exists only in the OS store.
    let config_text = std::fs::read_to_string(core.router_config_path_v1().unwrap()).unwrap();
    assert!(
        !config_text.contains(SECRET),
        "the persisted config must never contain the secret: {config_text}"
    );
    assert!(config_text.contains(&format!("secret://{alias}")));
    let serialized = serde_json::to_string(&summary).unwrap();
    assert!(!serialized.contains(SECRET), "{serialized}");
    assert_eq!(summary.state, "healthy");
    assert_eq!(summary.alias, alias);
    assert!(summary.fingerprint.starts_with("fp_"));
    assert!(
        !summary.fingerprint.contains(SECRET),
        "the fingerprint must not embed the secret"
    );

    let config = read_config(&core);
    let layer = &config["credentials"][0];
    assert_eq!(layer["credential_id"], alias);
    assert_eq!(layer["secret_ref"], format!("secret://{alias}"));
    assert_eq!(layer["provider_id"], "openrouter");
    assert_eq!(layer["quota_group"], "openrouter");
    assert_eq!(layer["enabled"], true);

    // The same alias on another provider is a global credential-id collision.
    save(
        &mut core,
        "anthropic",
        "anthropic",
        "https://api.anthropic.com/v1",
    );
    let duplicate = core
        .router_credential_save_v1(&CredentialSaveQuery {
            provider_id: "anthropic".to_string(),
            alias: alias.clone(),
            secret: "sk-another-secret".to_string(),
        })
        .unwrap_err();
    assert!(duplicate.to_string().contains("INVALID"), "{duplicate}");

    assert!(core
        .router_credential_delete_v1("openrouter", &alias)
        .unwrap());
    assert!(!core
        .router_credential_delete_v1("openrouter", &alias)
        .unwrap());
    assert!(core.router_credentials_v1(None).unwrap().is_empty());
    assert_eq!(
        credential_present(&alias),
        Some(false),
        "the value must be gone"
    );
}

#[test]
fn dto_json_uses_the_renderer_contract_keys() {
    let summary = ProviderSummaryDto {
        id: "openrouter".to_string(),
        label: "OpenRouter".to_string(),
        kind: "openrouter".to_string(),
        enabled: true,
        health: "unknown".to_string(),
        model_count: 2,
        requests_24h: 0,
        cost_24h_usd: None,
        last_used_at: None,
    };
    let value = serde_json::to_value(&summary).unwrap();
    for key in ["modelCount", "requests24h", "cost24hUsd", "lastUsedAt"] {
        assert!(value.get(key).is_some(), "missing `{key}` in {value}");
    }
    assert!(
        value.get("model_count").is_none(),
        "the renderer contract is camelCase: {value}"
    );

    let model = serde_json::to_value(ProviderModelDto {
        id: "m".to_string(),
        provider_id: "p".to_string(),
        label: "M".to_string(),
        context_window: None,
        available: true,
        requests: None,
        tokens: None,
        cost_usd: None,
        latency_p50_ms: None,
        errors: None,
        last_used_at: None,
    })
    .unwrap();
    assert!(model.get("contextWindow").is_some());
    assert!(model.get("latencyP50Ms").is_some());
    assert!(model.get("providerId").is_some());

    let credential = serde_json::to_value(CredentialSummaryDto {
        id: "cred".to_string(),
        provider_id: "p".to_string(),
        alias: "cred".to_string(),
        state: "healthy".to_string(),
        created_at: 1,
        last_used_at: None,
        fingerprint: "fp_x".to_string(),
    })
    .unwrap();
    assert!(credential.get("providerId").is_some());
    assert!(credential.get("createdAt").is_some());

    let detail = serde_json::to_value(ProviderDetailDto {
        provider: summary,
        models: Vec::new(),
        credentials: Vec::new(),
        quota: None,
        health_entry: None,
    })
    .unwrap();
    assert!(detail.get("healthEntry").is_some());
    assert!(detail["quota"].is_null());
}

#[test]
fn a_malformed_operator_config_fails_closed() {
    let (dir, core) = temp_core();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(dir.path().join("config").join("router.json"), "[]").unwrap();
    assert!(core.router_providers_v1().is_err());

    std::fs::write(
        dir.path().join("config").join("router.json"),
        json!({"providers": "not-an-array"}).to_string(),
    )
    .unwrap();
    assert!(core.router_providers_v1().is_err());
}

/// The written file must be a config the real sidecar boots on — not merely
/// JSON that parses. The `wind-router` binary is the authority on its own
/// vocabulary (`production/schema.rs`), so the generated config is handed to it
/// directly; a rejected config exits before the serve loop.
#[test]
fn the_generated_config_boots_the_real_router_sidecar() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let (dir, mut core) = temp_core();
    save(
        &mut core,
        "openrouter",
        "openrouter",
        "http://127.0.0.1:9/v1",
    );
    save(&mut core, "anthropic", "anthropic", "http://127.0.0.1:9/v1");
    let config = core.router_config_path_v1().unwrap();
    let binary =
        super::super::settings_diagnostics::locate_binary("wind-router", "WIND_ROUTER_BIN")
            .expect("build wind-router (`cargo build -p wind-router`) before this suite");
    let mut child = Command::new(binary)
        .env("WIND_ROUTER_CONFIG", &config)
        .env("WIND_ROUTER_ADDR", "127.0.0.1:0")
        .env("WIND_ROUTER_DB", dir.path().join("router.db"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            use std::io::Read;
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            panic!("the sidecar rejected the generated config ({status}): {stderr}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}
