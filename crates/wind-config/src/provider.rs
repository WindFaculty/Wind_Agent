//! Provider/model configuration (G03).
//!
//! `config/providers.toml` (plus `config/profiles/<profile>.providers.toml`)
//! declares provider instances, gateway limits and the direct-strategy agent
//! settings. Credentials are references only: the secret policy rejects any
//! file that contains plaintext credential material.

use crate::error::ConfigError;
use crate::secret;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const PROVIDERS_CONFIG_VERSION: u32 = 1;
pub const PROVIDERS_FILE: &str = "providers.toml";

/// One provider instance layer (all fields optional).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderInstanceLayer {
    pub id: Option<String>,
    pub provider: Option<String>,
    pub protocol: Option<String>,
    pub endpoint: Option<String>,
    pub credential_ref: Option<String>,
    pub model: Option<String>,
    /// Scripted-protocol scenario id (deterministic CI/demo provider).
    pub scenario: Option<String>,
    #[serde(default)]
    pub fallback_models: Option<Vec<String>>,
    pub connect_timeout_ms: Option<u64>,
    pub first_token_timeout_ms: Option<u64>,
    pub idle_timeout_ms: Option<u64>,
    pub overall_timeout_ms: Option<u64>,
    pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayLayer {
    pub max_concurrent_requests: Option<usize>,
    pub max_request_duration_ms: Option<u64>,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_estimated_cost_usd: Option<f64>,
    pub retry_max_attempts: Option<u32>,
    pub retry_base_backoff_ms: Option<u64>,
    pub retry_max_backoff_ms: Option<u64>,
    pub fallback_enabled: Option<bool>,
    pub buffer_events: Option<usize>,
    pub acquire_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentLayer {
    pub model: Option<String>,
    pub reserved_output_tokens: Option<u64>,
    pub safety_reserve_tokens: Option<u64>,
    pub context_strategy: Option<String>,
    pub product_instruction: Option<String>,
    pub workspace_instruction: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProvidersLayer {
    #[serde(default)]
    config_version: Option<u32>,
    #[serde(default)]
    default_instance: Option<String>,
    #[serde(default)]
    gateway: GatewayLayer,
    #[serde(default)]
    agent: AgentLayer,
    #[serde(default)]
    instance: Vec<ProviderInstanceLayer>,
}

impl ProvidersLayer {
    fn merge_over(&mut self, higher: ProvidersLayer) {
        if higher.config_version.is_some() {
            self.config_version = higher.config_version;
        }
        if higher.default_instance.is_some() {
            self.default_instance = higher.default_instance;
        }
        if !higher.instance.is_empty() {
            self.instance = higher.instance;
        }
        merge_gateway(&mut self.gateway, &higher.gateway);
        merge_agent(&mut self.agent, &higher.agent);
    }
}

fn merge_gateway(base: &mut GatewayLayer, higher: &GatewayLayer) {
    macro_rules! take {
        ($field:ident) => {
            if higher.$field.is_some() {
                base.$field = higher.$field;
            }
        };
    }
    take!(max_concurrent_requests);
    take!(max_request_duration_ms);
    take!(max_input_tokens);
    take!(max_output_tokens);
    take!(max_estimated_cost_usd);
    take!(retry_max_attempts);
    take!(retry_base_backoff_ms);
    take!(retry_max_backoff_ms);
    take!(fallback_enabled);
    take!(buffer_events);
    take!(acquire_timeout_ms);
}

fn merge_agent(base: &mut AgentLayer, higher: &AgentLayer) {
    macro_rules! take {
        ($field:ident) => {
            if higher.$field.is_some() {
                base.$field = higher.$field.clone();
            }
        };
    }
    take!(model);
    take!(reserved_output_tokens);
    take!(safety_reserve_tokens);
    take!(context_strategy);
    take!(product_instruction);
    take!(workspace_instruction);
}

/// Validated provider instance.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderInstanceSettings {
    pub id: String,
    pub provider: String,
    pub protocol: String,
    pub endpoint: Option<String>,
    pub credential_ref: Option<String>,
    pub model: String,
    pub scenario: Option<String>,
    pub fallback_models: Vec<String>,
    pub connect_timeout_ms: Option<u64>,
    pub first_token_timeout_ms: Option<u64>,
    pub idle_timeout_ms: Option<u64>,
    pub overall_timeout_ms: Option<u64>,
    pub max_output_tokens: Option<u32>,
}

/// Validated gateway settings.
#[derive(Debug, Clone, PartialEq)]
pub struct GatewaySettings {
    pub max_concurrent_requests: usize,
    pub max_request_duration_ms: u64,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_estimated_cost_usd: Option<f64>,
    pub retry_max_attempts: u32,
    pub retry_base_backoff_ms: u64,
    pub retry_max_backoff_ms: u64,
    pub fallback_enabled: bool,
    pub buffer_events: usize,
    pub acquire_timeout_ms: u64,
}

impl Default for GatewaySettings {
    fn default() -> Self {
        Self {
            max_concurrent_requests: 2,
            max_request_duration_ms: 120_000,
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_estimated_cost_usd: None,
            retry_max_attempts: 2,
            retry_base_backoff_ms: 25,
            retry_max_backoff_ms: 250,
            fallback_enabled: false,
            buffer_events: 64,
            acquire_timeout_ms: 5_000,
        }
    }
}

/// Validated agent settings.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSettings {
    pub model: Option<String>,
    pub reserved_output_tokens: u64,
    pub safety_reserve_tokens: u64,
    pub context_strategy: String,
    pub product_instruction: Option<String>,
    pub workspace_instruction: Option<String>,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            model: None,
            reserved_output_tokens: 1_024,
            safety_reserve_tokens: 256,
            context_strategy: "reject".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        }
    }
}

/// Effective provider configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderConfig {
    pub config_version: u32,
    pub default_instance: Option<String>,
    pub instances: Vec<ProviderInstanceSettings>,
    pub gateway: GatewaySettings,
    pub agent: AgentSettings,
    pub loaded_files: Vec<PathBuf>,
}

impl ProviderConfig {
    pub fn instance(&self, id: &str) -> Option<&ProviderInstanceSettings> {
        self.instances.iter().find(|instance| instance.id == id)
    }

    /// The default instance: explicit `default_instance`, else the single
    /// instance, else the first declared one.
    pub fn resolved_default_instance(&self) -> Option<&ProviderInstanceSettings> {
        if let Some(id) = &self.default_instance {
            return self.instance(id);
        }
        self.instances.first()
    }

    /// Safe view for `wind providers` / `config show`; no credential value.
    pub fn to_safe_json(&self) -> serde_json::Value {
        serde_json::json!({
            "config_version": self.config_version,
            "default_instance": self.resolved_default_instance().map(|instance| instance.id.clone()),
            "instances": self.instances.iter().map(|instance| serde_json::json!({
                "id": instance.id,
                "provider": instance.provider,
                "protocol": instance.protocol,
                "endpoint": instance.endpoint,
                "credential_ref": instance.credential_ref,
                "model": instance.model,
                "scenario": instance.scenario,
                "fallback_models": instance.fallback_models,
            })).collect::<Vec<_>>(),
            "gateway": {
                "max_concurrent_requests": self.gateway.max_concurrent_requests,
                "max_request_duration_ms": self.gateway.max_request_duration_ms,
                "max_input_tokens": self.gateway.max_input_tokens,
                "max_output_tokens": self.gateway.max_output_tokens,
                "max_estimated_cost_usd": self.gateway.max_estimated_cost_usd,
                "retry_max_attempts": self.gateway.retry_max_attempts,
                "fallback_enabled": self.gateway.fallback_enabled,
                "buffer_events": self.gateway.buffer_events,
            },
            "agent": {
                "model": self.agent.model,
                "reserved_output_tokens": self.agent.reserved_output_tokens,
                "safety_reserve_tokens": self.agent.safety_reserve_tokens,
                "context_strategy": self.agent.context_strategy,
            },
            "loaded_files": self.loaded_files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        })
    }
}

/// Discovery options for the provider configuration.
#[derive(Debug, Clone)]
pub struct ProviderLoadOptions {
    pub workspace_root: PathBuf,
    pub profile: String,
    pub env: BTreeMap<String, String>,
}

impl ProviderLoadOptions {
    pub fn from_process(workspace_root: impl Into<PathBuf>, profile: impl Into<String>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            profile: profile.into(),
            env: std::env::vars().collect(),
        }
    }
}

/// Load and validate the effective provider configuration. Missing files yield
/// an empty configuration (the runtime still boots; chat reports that no
/// provider instance is configured).
pub fn load_providers(options: &ProviderLoadOptions) -> Result<ProviderConfig, ConfigError> {
    let mut loaded_files = Vec::new();
    let mut merged = ProvidersLayer {
        config_version: Some(PROVIDERS_CONFIG_VERSION),
        ..ProvidersLayer::default()
    };

    // Global -> workspace -> profile (lowest to highest priority).
    let global = options
        .env
        .get("WIND_GLOBAL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            options
                .env
                .get("APPDATA")
                .map(|appdata| PathBuf::from(appdata).join("WindAgent").join("config"))
        });
    if let Some(dir) = &global {
        if let Some(layer) = read_layer(&dir.join(PROVIDERS_FILE), &mut loaded_files)? {
            merged.merge_over(layer);
        }
    }
    let config_dir = options.workspace_root.join("config");
    if let Some(layer) = read_layer(&config_dir.join(PROVIDERS_FILE), &mut loaded_files)? {
        merged.merge_over(layer);
    }
    let profile_path = config_dir
        .join("profiles")
        .join(format!("{}.providers.toml", options.profile));
    if let Some(layer) = read_layer(&profile_path, &mut loaded_files)? {
        merged.merge_over(layer);
    }

    validate(merged, loaded_files)
}

fn read_layer(
    path: &Path,
    loaded_files: &mut Vec<PathBuf>,
) -> Result<Option<ProvidersLayer>, ConfigError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ConfigError::io(path.to_path_buf(), error.to_string())),
    };
    secret::detect_toml_secrets(&text)
        .map_err(|(field, reason)| ConfigError::secret_detected(field, reason).with_file(path))?;
    let layer: ProvidersLayer = toml::from_str(&text)
        .map_err(|error| ConfigError::parse(Some(path.to_path_buf()), error.to_string()))?;
    loaded_files.push(path.to_path_buf());
    Ok(Some(layer))
}

fn validate(
    layer: ProvidersLayer,
    loaded_files: Vec<PathBuf>,
) -> Result<ProviderConfig, ConfigError> {
    let config_version = layer.config_version.unwrap_or(PROVIDERS_CONFIG_VERSION);
    if config_version != PROVIDERS_CONFIG_VERSION {
        return Err(ConfigError::unsupported_version(
            config_version,
            PROVIDERS_CONFIG_VERSION,
        ));
    }
    let mut instances = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for instance in layer.instance {
        let id = require(instance.id, "instance.id")?;
        if !seen.insert(id.clone()) {
            return Err(ConfigError::validation(
                format!("instance[{id}].id"),
                "duplicate provider instance id",
            ));
        }
        let protocol = require(instance.protocol, "instance.protocol")?;
        if !matches!(protocol.as_str(), "openrouter" | "scripted") {
            return Err(ConfigError::validation(
                format!("instance[{id}].protocol"),
                "unknown protocol",
            )
            .with_expected("openrouter|scripted")
            .with_actual(protocol));
        }
        let provider = instance.provider.unwrap_or_else(|| protocol.clone());
        let model = require(instance.model, "instance.model")?;
        let credential_ref = instance.credential_ref;
        if let Some(reference) = &credential_ref {
            validate_secret_ref(reference, &format!("instance[{id}].credential_ref"))?;
        }
        if protocol == "openrouter" && credential_ref.is_none() {
            return Err(ConfigError::validation(
                format!("instance[{id}].credential_ref"),
                "openrouter instances require a credential reference",
            )
            .with_expected("secret://name or env://VAR"));
        }
        if let Some(endpoint) = &instance.endpoint {
            if endpoint.trim().is_empty() {
                return Err(ConfigError::validation(
                    format!("instance[{id}].endpoint"),
                    "endpoint must not be empty",
                ));
            }
        }
        let fallback_models = instance.fallback_models.unwrap_or_default();
        if fallback_models.iter().any(|model| model.trim().is_empty()) {
            return Err(ConfigError::validation(
                format!("instance[{id}].fallback_models"),
                "fallback model ids must not be empty",
            ));
        }
        if let Some(scenario) = &instance.scenario {
            if scenario.trim().is_empty() {
                return Err(ConfigError::validation(
                    format!("instance[{id}].scenario"),
                    "scenario must not be empty",
                ));
            }
        }
        if let Some(max_output_tokens) = instance.max_output_tokens {
            if max_output_tokens == 0 {
                return Err(ConfigError::validation(
                    format!("instance[{id}].max_output_tokens"),
                    "must be >= 1",
                ));
            }
        }
        instances.push(ProviderInstanceSettings {
            id,
            provider,
            protocol,
            endpoint: instance.endpoint,
            credential_ref,
            model,
            scenario: instance.scenario,
            fallback_models,
            connect_timeout_ms: instance.connect_timeout_ms,
            first_token_timeout_ms: instance.first_token_timeout_ms,
            idle_timeout_ms: instance.idle_timeout_ms,
            overall_timeout_ms: instance.overall_timeout_ms,
            max_output_tokens: instance.max_output_tokens,
        });
    }

    let default_instance = layer.default_instance;
    if let Some(default) = &default_instance {
        if !instances.iter().any(|instance| &instance.id == default) {
            return Err(ConfigError::validation(
                "default_instance",
                "does not match any configured instance",
            )
            .with_actual(default.clone()));
        }
    }

    let mut gateway = GatewaySettings::default();
    let g = layer.gateway;
    if let Some(value) = g.max_concurrent_requests {
        if value == 0 || value > 64 {
            return Err(ConfigError::validation(
                "gateway.max_concurrent_requests",
                "must be within 1..=64",
            ));
        }
        gateway.max_concurrent_requests = value;
    }
    if let Some(value) = g.max_request_duration_ms {
        if value == 0 {
            return Err(ConfigError::validation(
                "gateway.max_request_duration_ms",
                "must be >= 1",
            ));
        }
        gateway.max_request_duration_ms = value;
    }
    if let Some(value) = g.max_input_tokens {
        gateway.max_input_tokens = (value > 0).then_some(value);
    }
    if let Some(value) = g.max_output_tokens {
        gateway.max_output_tokens = (value > 0).then_some(value);
    }
    if let Some(value) = g.max_estimated_cost_usd {
        if value < 0.0 || !value.is_finite() {
            return Err(ConfigError::validation(
                "gateway.max_estimated_cost_usd",
                "must be a finite value >= 0",
            ));
        }
        gateway.max_estimated_cost_usd = Some(value);
    }
    if let Some(value) = g.retry_max_attempts {
        if !(1..=5).contains(&value) {
            return Err(ConfigError::validation(
                "gateway.retry_max_attempts",
                "must be within 1..=5",
            ));
        }
        gateway.retry_max_attempts = value;
    }
    if let Some(value) = g.retry_base_backoff_ms {
        gateway.retry_base_backoff_ms = value;
    }
    if let Some(value) = g.retry_max_backoff_ms {
        gateway.retry_max_backoff_ms = value;
    }
    if gateway.retry_max_backoff_ms < gateway.retry_base_backoff_ms {
        return Err(ConfigError::validation(
            "gateway.retry_max_backoff_ms",
            "must be >= retry_base_backoff_ms",
        ));
    }
    if let Some(value) = g.fallback_enabled {
        gateway.fallback_enabled = value;
    }
    if let Some(value) = g.buffer_events {
        if value == 0 || value > 10_000 {
            return Err(ConfigError::validation(
                "gateway.buffer_events",
                "must be within 1..=10000",
            ));
        }
        gateway.buffer_events = value;
    }
    if let Some(value) = g.acquire_timeout_ms {
        if value == 0 {
            return Err(ConfigError::validation(
                "gateway.acquire_timeout_ms",
                "must be >= 1",
            ));
        }
        gateway.acquire_timeout_ms = value;
    }

    let mut agent = AgentSettings::default();
    let a = layer.agent;
    if let Some(model) = a.model {
        if model.trim().is_empty() {
            return Err(ConfigError::validation("agent.model", "must not be empty"));
        }
        agent.model = Some(model);
    }
    if let Some(value) = a.reserved_output_tokens {
        agent.reserved_output_tokens = value;
    }
    if let Some(value) = a.safety_reserve_tokens {
        agent.safety_reserve_tokens = value;
    }
    if let Some(strategy) = a.context_strategy {
        if !matches!(strategy.as_str(), "reject" | "drop_oldest_history") {
            return Err(
                ConfigError::validation("agent.context_strategy", "unknown strategy")
                    .with_expected("reject|drop_oldest_history")
                    .with_actual(strategy),
            );
        }
        agent.context_strategy = strategy;
    }
    agent.product_instruction = a.product_instruction;
    agent.workspace_instruction = a.workspace_instruction;

    Ok(ProviderConfig {
        config_version,
        default_instance,
        instances,
        gateway,
        agent,
        loaded_files,
    })
}

fn require(value: Option<String>, field: &str) -> Result<String, ConfigError> {
    match value {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(ConfigError::validation(
            field,
            "is required and must not be empty",
        )),
    }
}

fn validate_secret_ref(reference: &str, field: &str) -> Result<(), ConfigError> {
    if reference.starts_with("secret://") || reference.starts_with("env://") {
        let name = reference
            .split_once("://")
            .map(|(_, name)| name)
            .unwrap_or_default();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(ConfigError::validation(
                field,
                "invalid secret reference name",
            ));
        }
        return Ok(());
    }
    if reference.starts_with("sk-") || reference.starts_with("Bearer ") || reference.len() > 64 {
        return Err(ConfigError::secret_detected(
            field,
            "credential reference looks like a plaintext secret",
        ));
    }
    // Bare names default to the OS credential store.
    if reference
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Ok(());
    }
    Err(ConfigError::validation(
        field,
        "invalid credential reference",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(error.kind, crate::ConfigErrorKind::SecretDetected);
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
        assert_eq!(error.kind, crate::ConfigErrorKind::Validation);
    }
}
