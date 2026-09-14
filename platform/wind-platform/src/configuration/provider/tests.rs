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
