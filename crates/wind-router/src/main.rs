//! Standalone `wind-router` binary (ADR-017, Phase 1).
//!
//! Phase 1 ships a deterministic offline backend so the service can be started
//! and exercised without secrets, mirrors or provider uptime. Real provider
//! configuration and the credential pool arrive with the credential phases.
//!
//! Environment:
//!
//! ```text
//! WIND_ROUTER_ADDR       bind address            (default 127.0.0.1:8099)
//! WIND_ROUTER_TOKEN      local auth token        (default: no token, loopback only)
//! WIND_ROUTER_SCENARIO   scripted scenario id    (default text-basic)
//! WIND_ROUTER_DB         SQLite database path    (default .wind/router.db)
//! ```

use std::net::SocketAddr;
use std::path::PathBuf;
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

const DEFAULT_ADDR: &str = "127.0.0.1:8099";
const DEFAULT_DB: &str = ".wind/router.db";
const SCRIPTED_MODEL: &str = "scripted/main";

fn main() -> std::io::Result<()> {
    let addr = bind_address()?;
    let token = std::env::var("WIND_ROUTER_TOKEN")
        .ok()
        .filter(|value| !value.is_empty());
    let scenario =
        std::env::var("WIND_ROUTER_SCENARIO").unwrap_or_else(|_| "text-basic".to_string());
    let db_path = database_path()?;

    let gateway = Arc::new(scripted_gateway(&scenario));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let service = Arc::new(RouterService::open(gateway, token, &db_path).map_err(store_io)?);
        service.resume();
        wind_router::http::serve(service, addr).await
    })
}

fn bind_address() -> std::io::Result<SocketAddr> {
    let raw = std::env::var("WIND_ROUTER_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_string());
    raw.parse().map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid WIND_ROUTER_ADDR {raw:?}: {error}"),
        )
    })
}

fn database_path() -> std::io::Result<PathBuf> {
    let raw = std::env::var("WIND_ROUTER_DB").unwrap_or_else(|_| DEFAULT_DB.to_string());
    let path = PathBuf::from(raw);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    Ok(path)
}

fn store_io(error: wind_router::StoreError) -> std::io::Error {
    std::io::Error::other(error.to_string())
}

/// Offline standalone backend: one scripted provider instance serving
/// `scripted/main`.
fn scripted_gateway(scenario_id: &str) -> ModelGatewayService {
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
    ModelGatewayService::new(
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
    )
}

/// No configured instance declares a credential reference; any resolution
/// attempt is an explicit failure (never a leak).
struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        Err(CredentialError::NotFound(reference.name().to_string()))
    }
}
