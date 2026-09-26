//! Discovery, layer merge and validation of the provider configuration.

use super::validate::{require, validate_secret_ref};
use super::*;
use crate::configuration::error::ConfigError;
use crate::configuration::secret;
use std::fs;
use std::path::{Path, PathBuf};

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
    if let Some(value) = g.router_max_total_attempts {
        if !(1..=32).contains(&value) {
            return Err(ConfigError::validation(
                "gateway.router_max_total_attempts",
                "must be within 1..=32",
            ));
        }
        gateway.router_max_total_attempts = value;
    }
    if let Some(value) = g.router_max_provider_switches {
        gateway.router_max_provider_switches = value.min(32);
    }
    if let Some(value) = g.router_max_model_switches {
        gateway.router_max_model_switches = value.min(32);
    }
    if let Some(value) = g.circuit_breaker_enabled {
        gateway.circuit_breaker_enabled = value;
    }
    if let Some(value) = g.circuit_breaker_failure_threshold {
        if value == 0 {
            return Err(ConfigError::validation(
                "gateway.circuit_breaker_failure_threshold",
                "must be >= 1",
            ));
        }
        gateway.circuit_breaker_failure_threshold = value.min(100);
    }
    if let Some(value) = g.circuit_breaker_window_ms {
        if value == 0 {
            return Err(ConfigError::validation(
                "gateway.circuit_breaker_window_ms",
                "must be >= 1",
            ));
        }
        gateway.circuit_breaker_window_ms = value;
    }
    if let Some(value) = g.circuit_breaker_cooldown_ms {
        if value == 0 {
            return Err(ConfigError::validation(
                "gateway.circuit_breaker_cooldown_ms",
                "must be >= 1",
            ));
        }
        gateway.circuit_breaker_cooldown_ms = value;
    }
    if let Some(value) = g.rate_limit_cooldown_ms {
        if value == 0 {
            return Err(ConfigError::validation(
                "gateway.rate_limit_cooldown_ms",
                "must be >= 1",
            ));
        }
        gateway.rate_limit_cooldown_ms = value;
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
    if let Some(route) = a.model_route {
        if !MODEL_ROUTES.contains(&route.as_str()) {
            return Err(
                ConfigError::validation("agent.model_route", "unknown model route")
                    .with_expected(MODEL_ROUTES.join("|"))
                    .with_actual(route),
            );
        }
        agent.model_route = route;
    }
    agent.product_instruction = a.product_instruction;
    agent.workspace_instruction = a.workspace_instruction;

    let mut cost = CostRoutingSettings::default();
    let c = layer.routing.cost;
    if let Some(mode) = c.mode {
        if !COST_ROUTING_MODES.contains(&mode.as_str()) {
            return Err(ConfigError::validation("routing.cost.mode", "unknown mode")
                .with_expected(COST_ROUTING_MODES.join("|"))
                .with_actual(mode));
        }
        cost.mode = mode;
    }
    if let Some(policy) = c.unknown_model_policy {
        if !UNKNOWN_COST_POLICIES.contains(&policy.as_str()) {
            return Err(ConfigError::validation(
                "routing.cost.unknown_model_policy",
                "unsupported policy",
            )
            .with_expected(UNKNOWN_COST_POLICIES.join("|"))
            .with_actual(policy));
        }
        cost.unknown_model_policy = policy;
    }
    if let Some(ttl) = c.pricing_ttl_ms {
        if ttl == 0 {
            return Err(ConfigError::validation(
                "routing.cost.pricing_ttl_ms",
                "must be >= 1; omit the key to use the fail-closed default (7 days)",
            ));
        }
        cost.pricing_ttl_ms = Some(ttl);
    }
    let mut seen_authorizations = std::collections::BTreeSet::new();
    for (index, entry) in c.authorized_paid_models.into_iter().enumerate() {
        let provider = require(
            entry.provider,
            &format!("routing.cost.authorized_paid_models[{index}].provider"),
        )?;
        let model = require(
            entry.model,
            &format!("routing.cost.authorized_paid_models[{index}].model"),
        )?;
        if !seen_authorizations.insert((provider.clone(), model.clone())) {
            return Err(ConfigError::validation(
                format!("routing.cost.authorized_paid_models[{index}]"),
                "duplicate provider+model authorization",
            ));
        }
        cost.authorized_paid_models
            .push(AuthorizedPaidModelSetting {
                provider,
                model,
                // Declaring the entry is the authorizing act; `enabled = false`
                // withholds/revokes it explicitly.
                enabled: entry.enabled.unwrap_or(true),
            });
    }

    Ok(ProviderConfig {
        config_version,
        default_instance,
        instances,
        gateway,
        cost,
        agent,
        loaded_files,
    })
}
