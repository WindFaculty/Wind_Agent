//! In-process scripted router service for integration harnesses and demos.
//!
//! Production runs the standalone `wind-router` binary. Tests and first-run
//! demos need the same service without a second process; this module builds the
//! deterministic scripted backend and owns the loopback endpoint on an
//! ephemeral port. It lives in the composition root so no other crate learns
//! how to assemble adapters + router.

use std::path::Path;
use std::sync::Arc;

use wind_adapters::providers::{ScriptedAdapter, ScriptedScenario};
use wind_kernel::IdSource;
use wind_model::application::{
    GatewayConfig, GatewayLimits, ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CredentialError, CredentialMaterial, CredentialReference, ProviderInstanceId, RequestTimeouts,
};
use wind_model::ports::{CredentialResolver, ProviderPort};
use wind_model::routing::{ModelAccessPolicy, ReliabilityPolicy};
use wind_router::{RouterIdSource, RouterService};

use crate::bootstrap::error::AppError;

const SCRIPTED_MODEL: &str = "scripted/main";

/// A running scripted router service on an ephemeral loopback port.
pub struct ScriptedRouter {
    pub base_url: String,
    pub token: String,
    /// Keeps the serving thread bound for the lifetime of the handle.
    _spawned: wind_router::http::SpawnedRouter,
}

/// Start the router service with one deterministic scripted provider.
///
/// `scenario_id` selects a builtin scenario (`text-basic`, `usage-partial`,
/// `rate-limit`, …); an unknown id falls back to the slow scenario. `db_path`
/// is the durable request store for the service.
pub fn start_scripted_router(
    scenario_id: &str,
    db_path: &Path,
) -> Result<ScriptedRouter, AppError> {
    let scenario = ScriptedScenario::builtin(scenario_id)
        .unwrap_or_else(|| ScriptedScenario::slow(scenario_id));
    let adapter: Arc<dyn ProviderPort> = Arc::new(ScriptedAdapter::new("scripted", scenario));
    let instance = ProviderInstanceConfig {
        instance_id: ProviderInstanceId::new("scripted-main"),
        provider_id: "scripted".to_string(),
        protocol: ProviderProtocol::Scripted,
        endpoint: None,
        credential_ref: None,
        model_id: SCRIPTED_MODEL.to_string(),
        fallback_model_ids: Vec::new(),
        timeouts: RequestTimeouts::default(),
        max_output_tokens: None,
    };
    let gateway = Arc::new(ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances: vec![instance],
            default_instance_id: Some("scripted-main".to_string()),
            limits: GatewayLimits::default(),
            retry: RetryPolicy::default(),
            fallback_enabled: false,
            buffer_events: 64,
            reliability: ReliabilityPolicy::default(),
            access: ModelAccessPolicy::default(),
        },
        vec![adapter],
        Arc::new(NoCredentials),
        Arc::new(RouterIdSource::new()) as Arc<dyn IdSource>,
    ));
    let token = "scripted-router-token".to_string();
    let service = Arc::new(
        RouterService::open(gateway, Some(token.clone()), db_path)
            .map_err(|error| AppError::Model(format!("router store: {error}")))?,
    );
    let spawned =
        wind_router::http::spawn(service, "127.0.0.1:0".parse().expect("loopback address"))
            .map_err(|error| AppError::Model(format!("router bind: {error}")))?;
    Ok(ScriptedRouter {
        base_url: format!("http://{}", spawned.addr),
        token,
        _spawned: spawned,
    })
}

/// No configured instance declares a credential reference; resolution is an
/// explicit failure (never a leak).
struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        Err(CredentialError::NotFound(reference.name().to_string()))
    }
}
