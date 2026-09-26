//! Provider/model configuration (G03, split in P10).
//!
//! `config/providers.toml` (plus `config/profiles/<profile>.providers.toml`)
//! declares provider instances, gateway limits and the direct-strategy agent
//! settings. Credentials are references only: the secret policy rejects any
//! file that contains plaintext credential material.
//!
//! Layout: this module owns the config vocabulary; `load` owns discovery and
//! merging; `validate` owns the pure reference checks.

use std::collections::BTreeMap;
use std::path::PathBuf;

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
    /// P35 reliability layer: bounded fallback accounting.
    pub router_max_total_attempts: Option<u32>,
    pub router_max_provider_switches: Option<u32>,
    pub router_max_model_switches: Option<u32>,
    /// P35 reliability layer: circuit breaker and cooldowns.
    pub circuit_breaker_enabled: Option<bool>,
    pub circuit_breaker_failure_threshold: Option<u32>,
    pub circuit_breaker_window_ms: Option<u64>,
    pub circuit_breaker_cooldown_ms: Option<u64>,
    pub rate_limit_cooldown_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentLayer {
    pub model: Option<String>,
    pub reserved_output_tokens: Option<u64>,
    pub safety_reserve_tokens: Option<u64>,
    pub context_strategy: Option<String>,
    /// Which port the agent's model calls go through (ADR-017 Phase 6).
    /// Omitted keeps the fail-closed `router` default.
    pub model_route: Option<String>,
    pub product_instruction: Option<String>,
    pub workspace_instruction: Option<String>,
}

/// P36 cost/access policy layer. Optional and additive: an old P35 file that
/// omits `[routing.cost]` keeps loading and means FREE_ONLY + deny unknown +
/// no paid authorization.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostRoutingLayer {
    pub mode: Option<String>,
    pub unknown_model_policy: Option<String>,
    /// P37 maximum age (ms) of pricing evidence. Omitted -> 7 days.
    pub pricing_ttl_ms: Option<u64>,
    #[serde(default)]
    pub authorized_paid_models: Vec<PaidModelAuthorizationLayer>,
}

/// One explicit paid-model authorization entry (`provider` + `model` scoped).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaidModelAuthorizationLayer {
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Declaring the entry authorizes; `false` persists a revoked state.
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingLayer {
    #[serde(default)]
    pub cost: CostRoutingLayer,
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
    routing: RoutingLayer,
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
        merge_routing(&mut self.routing, &higher.routing);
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
    take!(router_max_total_attempts);
    take!(router_max_provider_switches);
    take!(router_max_model_switches);
    take!(circuit_breaker_enabled);
    take!(circuit_breaker_failure_threshold);
    take!(circuit_breaker_window_ms);
    take!(circuit_breaker_cooldown_ms);
    take!(rate_limit_cooldown_ms);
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
    take!(model_route);
    take!(product_instruction);
    take!(workspace_instruction);
}

fn merge_routing(base: &mut RoutingLayer, higher: &RoutingLayer) {
    if higher.cost.mode.is_some() {
        base.cost.mode = higher.cost.mode.clone();
    }
    if higher.cost.unknown_model_policy.is_some() {
        base.cost.unknown_model_policy = higher.cost.unknown_model_policy.clone();
    }
    if higher.cost.pricing_ttl_ms.is_some() {
        base.cost.pricing_ttl_ms = higher.cost.pricing_ttl_ms;
    }
    if !higher.cost.authorized_paid_models.is_empty() {
        base.cost.authorized_paid_models = higher.cost.authorized_paid_models.clone();
    }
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
    pub router_max_total_attempts: u32,
    pub router_max_provider_switches: u32,
    pub router_max_model_switches: u32,
    pub circuit_breaker_enabled: bool,
    pub circuit_breaker_failure_threshold: u32,
    pub circuit_breaker_window_ms: u64,
    pub circuit_breaker_cooldown_ms: u64,
    pub rate_limit_cooldown_ms: u64,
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
            router_max_total_attempts: 6,
            router_max_provider_switches: 3,
            router_max_model_switches: 3,
            circuit_breaker_enabled: true,
            circuit_breaker_failure_threshold: 3,
            circuit_breaker_window_ms: 30_000,
            circuit_breaker_cooldown_ms: 30_000,
            rate_limit_cooldown_ms: 30_000,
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
    pub model_route: String,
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
            model_route: MODEL_ROUTE_ROUTER.to_string(),
            product_instruction: None,
            workspace_instruction: None,
        }
    }
}

/// Allowed `[agent].model_route` values.
///
/// `router` (default) keeps the ADR-017 Phase 6 fail-closed contract: a live
/// provider without a configured standalone router can never dispatch.
/// `in_process` is the operator-declared opt-in that routes a live provider
/// through the in-process gateway, for single-process deployments that ship no
/// router.
pub const MODEL_ROUTE_ROUTER: &str = "router";
pub const MODEL_ROUTE_IN_PROCESS: &str = "in_process";
pub const MODEL_ROUTES: [&str; 2] = [MODEL_ROUTE_ROUTER, MODEL_ROUTE_IN_PROCESS];

/// Allowed `[routing.cost].mode` values (P37). `authorized_paid_preferred` is
/// gone: a paid model never precedes an eligible free candidate, so only the
/// unambiguous modes remain.
pub const COST_ROUTING_MODES: [&str; 2] = ["free_only", "authorized_paid_fallback"];

/// Allowed `[routing.cost].unknown_model_policy` values. Only the fail-closed
/// value exists; an unknown-cost model is never assumed free.
pub const UNKNOWN_COST_POLICIES: [&str; 1] = ["deny"];

/// One validated paid-model authorization (provider+model scoped).
#[derive(Debug, Clone, PartialEq)]
pub struct AuthorizedPaidModelSetting {
    pub provider: String,
    pub model: String,
    pub enabled: bool,
}

/// Validated cost/access routing settings (P36/P37).
#[derive(Debug, Clone, PartialEq)]
pub struct CostRoutingSettings {
    pub mode: String,
    pub unknown_model_policy: String,
    /// Maximum age of pricing evidence in milliseconds (P37); `None` in the
    /// file means the fail-closed default (`DEFAULT_PRICING_TTL_MS`).
    pub pricing_ttl_ms: Option<u64>,
    pub authorized_paid_models: Vec<AuthorizedPaidModelSetting>,
}

impl Default for CostRoutingSettings {
    fn default() -> Self {
        Self {
            mode: "free_only".to_string(),
            unknown_model_policy: "deny".to_string(),
            pricing_ttl_ms: None,
            authorized_paid_models: Vec::new(),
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
    /// P36 cost/access policy (defaults to FREE_ONLY / deny / no paid).
    pub cost: CostRoutingSettings,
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
                "router_max_total_attempts": self.gateway.router_max_total_attempts,
                "router_max_provider_switches": self.gateway.router_max_provider_switches,
                "router_max_model_switches": self.gateway.router_max_model_switches,
                "circuit_breaker_enabled": self.gateway.circuit_breaker_enabled,
                "circuit_breaker_failure_threshold": self.gateway.circuit_breaker_failure_threshold,
                "circuit_breaker_window_ms": self.gateway.circuit_breaker_window_ms,
                "circuit_breaker_cooldown_ms": self.gateway.circuit_breaker_cooldown_ms,
                "rate_limit_cooldown_ms": self.gateway.rate_limit_cooldown_ms,
            },
            "routing": {
                "cost": {
                    "mode": self.cost.mode,
                    "unknown_model_policy": self.cost.unknown_model_policy,
                    "pricing_ttl_ms": self.cost.pricing_ttl_ms,
                    "authorized_paid_models": self.cost.authorized_paid_models.iter().map(|entry| serde_json::json!({
                        "provider": entry.provider,
                        "model": entry.model,
                        "enabled": entry.enabled,
                    })).collect::<Vec<_>>(),
                },
            },
            "agent": {
                "model": self.agent.model,
                "reserved_output_tokens": self.agent.reserved_output_tokens,
                "safety_reserve_tokens": self.agent.safety_reserve_tokens,
                "context_strategy": self.agent.context_strategy,
                "model_route": self.agent.model_route,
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

mod load;
mod validate;

pub use load::load_providers;

#[cfg(test)]
mod tests;
