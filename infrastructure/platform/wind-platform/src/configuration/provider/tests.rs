//! Provider configuration tests (moved from the former single module).

use super::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

fn options(root: &Path) -> ProviderLoadOptions {
    ProviderLoadOptions {
        workspace_root: root.to_path_buf(),
        profile: "local".to_string(),
        env: BTreeMap::new(),
    }
}

#[test]
fn missing_file_yields_empty_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    assert!(config.instances.is_empty());
}

#[test]
fn valid_scripted_config_loads() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[agent]
model = "scripted/main"

[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
"#,
    )
    .unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    assert_eq!(config.instances.len(), 1);
    assert_eq!(
        config.resolved_default_instance().unwrap().id,
        "scripted-main"
    );
    assert_eq!(config.agent.model.as_deref(), Some("scripted/main"));
}

#[test]
fn plaintext_credential_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[[instance]]
id = "openrouter-main"
provider = "openrouter"
protocol = "openrouter"
model = "openai/gpt-4o-mini"
credential_ref = "sk-plaintext-secret"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(
        error.kind,
        crate::configuration::ConfigErrorKind::SecretDetected
    );
}

#[test]
fn openrouter_requires_credential_reference() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[[instance]]
id = "openrouter-main"
provider = "openrouter"
protocol = "openrouter"
model = "openai/gpt-4o-mini"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(
        error.field.as_deref(),
        Some("instance[openrouter-main].credential_ref")
    );
}

#[test]
fn unknown_protocol_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[[instance]]
id = "x"
provider = "x"
protocol = "magic"
model = "m"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(
        error.kind,
        crate::configuration::ConfigErrorKind::Validation
    );
}

/// P36: a P35 config without `[routing.cost]` loads unchanged and means
/// FREE_ONLY / deny unknown / no paid authorization.
#[test]
fn missing_cost_section_defaults_to_free_only() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[agent]
model = "scripted/main"

[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
"#,
    )
    .unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    assert_eq!(config.cost.mode, "free_only");
    assert_eq!(config.cost.unknown_model_policy, "deny");
    assert_eq!(config.cost.pricing_ttl_ms, None);
    assert!(config.cost.authorized_paid_models.is_empty());
    let safe = config.to_safe_json();
    assert_eq!(safe["routing"]["cost"]["mode"], "free_only");
    assert_eq!(safe["routing"]["cost"]["unknown_model_policy"], "deny");
    assert!(safe["routing"]["cost"]["pricing_ttl_ms"].is_null());
}

/// P36: the explicit paid authorization contract is provider+model scoped.
#[test]
fn cost_section_parses_mode_and_authorizations() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[routing.cost]
mode = "authorized_paid_fallback"
unknown_model_policy = "deny"

[[routing.cost.authorized_paid_models]]
provider = "openrouter"
model = "openai/gpt-4o-mini"
enabled = true

[[routing.cost.authorized_paid_models]]
provider = "kira"
model = "glm-5.3-flash"

[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
"#,
    )
    .unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    assert_eq!(config.cost.mode, "authorized_paid_fallback");
    assert_eq!(config.cost.authorized_paid_models.len(), 2);
    assert_eq!(config.cost.authorized_paid_models[0].provider, "openrouter");
    assert!(config.cost.authorized_paid_models[0].enabled);
    // Declaring the entry authorizes; `enabled` is optional and defaults true.
    assert!(config.cost.authorized_paid_models[1].enabled);
    let safe = config.to_safe_json();
    assert_eq!(
        safe["routing"]["cost"]["authorized_paid_models"][0]["model"],
        "openai/gpt-4o-mini"
    );
}

#[test]
fn disabled_authorization_is_persisted_as_revoked() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[[routing.cost.authorized_paid_models]]
provider = "openrouter"
model = "openai/gpt-4o-mini"
enabled = false
"#,
    )
    .unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    assert!(!config.cost.authorized_paid_models[0].enabled);
}

#[test]
fn unknown_cost_mode_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[routing.cost]
mode = "allow_everything"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("routing.cost.mode"));
}

/// P37: the ambiguous "paid preferred" mode was removed from the vocabulary.
#[test]
fn removed_authorized_paid_preferred_mode_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[routing.cost]
mode = "authorized_paid_preferred"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("routing.cost.mode"));
    assert_eq!(
        error.expected.as_deref(),
        Some("free_only|authorized_paid_fallback")
    );
}

#[test]
fn pricing_ttl_ms_parses_and_zero_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[routing.cost]
pricing_ttl_ms = 3600000
"#,
    )
    .unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    assert_eq!(config.cost.pricing_ttl_ms, Some(3_600_000));
    assert_eq!(
        config.to_safe_json()["routing"]["cost"]["pricing_ttl_ms"],
        3_600_000
    );

    // Zero would mean "every record is already stale"; that is almost always a
    // misreading of "no expiry", so the config rejects it explicitly.
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[routing.cost]
pricing_ttl_ms = 0
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("routing.cost.pricing_ttl_ms"));
}

/// Fail-closed: there is no policy that assumes unknown pricing is free.
#[test]
fn allow_unknown_cost_policy_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[routing.cost]
unknown_model_policy = "allow"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(
        error.field.as_deref(),
        Some("routing.cost.unknown_model_policy")
    );
}

#[test]
fn malformed_authorization_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[[routing.cost.authorized_paid_models]]
provider = "openrouter"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(
        error.field.as_deref(),
        Some("routing.cost.authorized_paid_models[0].model")
    );

    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[[routing.cost.authorized_paid_models]]
provider = "openrouter"
model = "m"

[[routing.cost.authorized_paid_models]]
provider = "openrouter"
model = "m"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert!(error
        .field
        .as_deref()
        .unwrap_or_default()
        .starts_with("routing.cost.authorized_paid_models"));
}

/// P36: config layering replaces the authorization list only when a higher
/// layer declares one.
#[test]
fn higher_layer_authorizations_replace_the_list() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config/profiles")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[routing.cost]
mode = "authorized_paid_fallback"

[[routing.cost.authorized_paid_models]]
provider = "openrouter"
model = "a"
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("config/profiles/local.providers.toml"),
        r#"
config_version = 1

[[routing.cost.authorized_paid_models]]
provider = "kira"
model = "b"
"#,
    )
    .unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    // The lower layer's mode survives; the higher layer's list wins.
    assert_eq!(config.cost.mode, "authorized_paid_fallback");
    assert_eq!(config.cost.authorized_paid_models.len(), 1);
    assert_eq!(config.cost.authorized_paid_models[0].provider, "kira");
}

/// A live instance with no `[agent].model_route` keeps the fail-closed
/// `router` default.
#[test]
fn missing_model_route_defaults_to_router() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[agent]
model = "openai/gpt-4o-mini"

[[instance]]
id = "openrouter-main"
provider = "openrouter"
protocol = "openrouter"
model = "openai/gpt-4o-mini"
credential_ref = "secret://openrouter"
"#,
    )
    .unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    assert_eq!(config.agent.model_route, MODEL_ROUTE_ROUTER);
    assert_eq!(config.to_safe_json()["agent"]["model_route"], "router");
}

/// The single-process opt-out resolves verbatim.
#[test]
fn in_process_model_route_is_resolved() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[agent]
model = "openai/gpt-4o-mini"
model_route = "in_process"

[[instance]]
id = "openrouter-main"
provider = "openrouter"
protocol = "openrouter"
model = "openai/gpt-4o-mini"
credential_ref = "secret://openrouter"
"#,
    )
    .unwrap();
    let config = load_providers(&options(dir.path())).unwrap();
    assert_eq!(config.agent.model_route, MODEL_ROUTE_IN_PROCESS);
    assert_eq!(config.to_safe_json()["agent"]["model_route"], "in_process");
}

/// Fail closed: an unrecognized route never silently degrades to a default.
#[test]
fn unknown_model_route_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[agent]
model_route = "nonsense"
"#,
    )
    .unwrap();
    let error = load_providers(&options(dir.path())).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("agent.model_route"));
    assert_eq!(error.expected.as_deref(), Some("router|in_process"));
    assert_eq!(error.actual.as_deref(), Some("nonsense"));
    assert_eq!(
        error.kind,
        crate::configuration::ConfigErrorKind::Validation
    );
}
