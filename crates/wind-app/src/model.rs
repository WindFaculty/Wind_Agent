//! Model runtime composition (G03): catalog, provider adapters, secret store,
//! gateway and the direct-strategy agent runtime.
//!
//! Clients never see provider handles, credentials or the gateway internals;
//! they use `Runtime` methods.

use crate::error::AppError;
use std::collections::BTreeMap;
use std::sync::Arc;
use wind_agent_runtime::{AgentConfig, AgentRuntime};
use wind_config::{ConfigError, ProviderConfig};
use wind_context_core::TruncationStrategy;
use wind_contracts::model::RequestTimeouts;
use wind_contracts::{Clock, IdSource};
use wind_event_runtime::{EventBus, EventStore};
use wind_model_catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model_gateway::{
    GatewayConfig, GatewayLimits, ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_providers::{OpenRouterAdapter, ProviderAdapter, ScriptedAdapter, ScriptedScenario};
use wind_secrets::{EnvSecretStore, LayeredSecretStore, OsCredentialStore, SecretRef, SecretStore};
use wind_storage::Storage;

/// Composed model runtime.
pub struct ModelRuntime {
    catalog: Arc<StaticModelCatalog>,
    gateway: Arc<ModelGatewayService>,
    agent: Arc<AgentRuntime>,
    providers: ProviderConfig,
}

impl ModelRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        storage: Arc<Storage>,
        events: EventStore,
        bus: Arc<EventBus>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        providers: ProviderConfig,
        env: BTreeMap<String, String>,
    ) -> Result<Self, AppError> {
        let catalog = Arc::new(StaticModelCatalog::builtin());

        let mut instances = Vec::new();
        let mut adapters: Vec<Arc<dyn ProviderAdapter>> = Vec::new();
        for instance in &providers.instances {
            let protocol = ProviderProtocol::from_str(&instance.protocol).ok_or_else(|| {
                AppError::Model(format!(
                    "instance {} has unknown protocol {}",
                    instance.id, instance.protocol
                ))
            })?;
            let credential_ref = match &instance.credential_ref {
                Some(raw) => Some(SecretRef::parse(raw).map_err(|error| {
                    AppError::Model(format!(
                        "instance {} credential reference: {error}",
                        instance.id
                    ))
                })?),
                None => None,
            };
            instances.push(ProviderInstanceConfig {
                instance_id: instance.id.clone(),
                provider_id: instance.provider.clone(),
                protocol,
                endpoint: instance.endpoint.clone(),
                credential_ref,
                model_id: instance.model.clone(),
                fallback_model_ids: instance.fallback_models.clone(),
                timeouts: RequestTimeouts {
                    connect_timeout_ms: instance.connect_timeout_ms,
                    first_token_timeout_ms: instance.first_token_timeout_ms,
                    idle_timeout_ms: instance.idle_timeout_ms,
                    overall_timeout_ms: instance.overall_timeout_ms,
                },
                max_output_tokens: instance.max_output_tokens,
            });
            match protocol {
                ProviderProtocol::OpenRouter => {
                    adapters.push(Arc::new(OpenRouterAdapter::new(
                        instance.provider.clone(),
                        instance.endpoint.clone(),
                    )));
                }
                ProviderProtocol::Scripted => {
                    let scenario_id = instance
                        .scenario
                        .clone()
                        .unwrap_or_else(|| "text-basic".to_string());
                    let scenario = ScriptedScenario::builtin(&scenario_id)
                        .unwrap_or_else(|| ScriptedScenario::slow(&scenario_id));
                    adapters.push(Arc::new(ScriptedAdapter::new(
                        instance.provider.clone(),
                        scenario,
                    )));
                }
            }
        }

        let secrets: Arc<dyn SecretStore> = Arc::new(LayeredSecretStore::new(
            OsCredentialStore::with_default_prefix(),
            EnvSecretStore::from_map(env),
        ));

        let gateway_config = GatewayConfig {
            instances: instances.clone(),
            default_instance_id: providers
                .resolved_default_instance()
                .map(|instance| instance.id.clone()),
            limits: GatewayLimits {
                max_input_tokens: providers.gateway.max_input_tokens,
                max_output_tokens: providers.gateway.max_output_tokens,
                max_request_duration_ms: providers.gateway.max_request_duration_ms,
                max_concurrent_requests: providers.gateway.max_concurrent_requests,
                acquire_timeout_ms: providers.gateway.acquire_timeout_ms,
                max_estimated_cost_usd: providers.gateway.max_estimated_cost_usd,
            },
            retry: RetryPolicy {
                max_attempts: providers.gateway.retry_max_attempts,
                base_backoff_ms: providers.gateway.retry_base_backoff_ms,
                max_backoff_ms: providers.gateway.retry_max_backoff_ms,
            },
            fallback_enabled: providers.gateway.fallback_enabled,
            buffer_events: providers.gateway.buffer_events,
        };

        let gateway = Arc::new(ModelGatewayService::new(
            Arc::clone(&catalog),
            gateway_config,
            adapters,
            Arc::clone(&secrets),
            Arc::clone(&ids),
        ));

        let model_id = providers
            .agent
            .model
            .clone()
            .or_else(|| {
                providers
                    .resolved_default_instance()
                    .map(|instance| instance.model.clone())
            })
            .unwrap_or_default();
        let strategy = match providers.agent.context_strategy.as_str() {
            "drop_oldest_history" => TruncationStrategy::DropOldestHistory,
            _ => TruncationStrategy::Reject,
        };
        let agent_config = AgentConfig {
            model_id,
            strategy: wind_domain::AgentStrategy::Direct,
            product_instruction: providers
                .agent
                .product_instruction
                .clone()
                .unwrap_or_else(|| wind_agent_runtime::DEFAULT_PRODUCT_INSTRUCTION.to_string()),
            workspace_instruction: providers.agent.workspace_instruction.clone(),
            tool_schemas: Vec::new(),
            reserved_output_tokens: providers.agent.reserved_output_tokens,
            safety_reserve_tokens: providers.agent.safety_reserve_tokens,
            context_strategy: strategy,
            max_input_tokens: providers.gateway.max_input_tokens,
            timeouts: RequestTimeouts::default(),
        };
        let agent = Arc::new(AgentRuntime::new(
            storage,
            events,
            bus,
            ids,
            clock,
            Arc::clone(&gateway),
            Arc::clone(&catalog),
            agent_config,
        ));

        Ok(Self {
            catalog,
            gateway,
            agent,
            providers,
        })
    }

    pub fn catalog(&self) -> &Arc<StaticModelCatalog> {
        &self.catalog
    }

    pub fn gateway(&self) -> &Arc<ModelGatewayService> {
        &self.gateway
    }

    pub fn agent(&self) -> &Arc<AgentRuntime> {
        &self.agent
    }

    pub fn providers_config(&self) -> &ProviderConfig {
        &self.providers
    }

    /// The model selected by configuration, if any.
    pub fn selected_model(&self) -> Option<&str> {
        let model = self.agent.config().model_id.as_str();
        (!model.is_empty()).then_some(model)
    }
}

/// Validate provider configuration loaded from disk; kept next to the mapping
/// so `wind config check --providers` can reuse it.
pub fn validate_provider_config(config: &ProviderConfig) -> Result<(), ConfigError> {
    if config.instances.is_empty() {
        return Ok(());
    }
    for instance in &config.instances {
        if instance.model.trim().is_empty() {
            return Err(ConfigError::validation(
                format!("instance[{}].model", instance.id),
                "model must not be empty",
            ));
        }
    }
    Ok(())
}
