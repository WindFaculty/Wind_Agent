//! Standalone `wind-router` binary (ADR-017).
//!
//! Two backends:
//!
//! * **Scripted (default)** — deterministic offline backend for smoke/tests;
//!   no secrets, no provider uptime required.
//! * **Production** — `WIND_ROUTER_CONFIG=<path.json>` loads provider
//!   instances, the credential pool, cost/access policy and the
//!   timeout/dispatch/retention profiles, and dispatches through the real
//!   `wind-model` gateway.
//!
//! Environment:
//!
//! ```text
//! WIND_ROUTER_ADDR       bind address            (default 127.0.0.1:8099)
//! WIND_ROUTER_TOKEN      local auth token        (default: no token, loopback only)
//! WIND_ROUTER_DB         SQLite database path    (default .wind/router.db)
//! WIND_ROUTER_BUDGET_DB  budget journal path     (default <db stem>.budget.db)
//! WIND_ROUTER_CONFIG     production JSON config  (default: scripted backend)
//! WIND_ROUTER_SCENARIO   scripted scenario id    (default text-basic)
//! ```

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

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
use wind_router::production::{self, RouterConfig};
use wind_router::{RetentionPolicy, RouterIdSource, RouterService};

const DEFAULT_ADDR: &str = "127.0.0.1:8099";
const DEFAULT_DB: &str = ".wind/router.db";
const SCRIPTED_MODEL: &str = "scripted/main";

fn main() -> std::io::Result<()> {
    init_tracing();
    let addr = bind_address()?;
    let env_token = std::env::var("WIND_ROUTER_TOKEN")
        .ok()
        .filter(|value| !value.is_empty());
    let db_path = database_path()?;
    let config_path = std::env::var("WIND_ROUTER_CONFIG")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        match config_path {
            Some(config_path) => serve_production(addr, env_token, &db_path, &config_path).await,
            None => serve_scripted(addr, env_token, &db_path).await,
        }
    })
}

/// Production path: real providers + credential pool from the config file.
async fn serve_production(
    addr: SocketAddr,
    env_token: Option<String>,
    db_path: &Path,
    config_path: &str,
) -> std::io::Result<()> {
    let config = RouterConfig::load(config_path).map_err(invalid_input)?;
    let token = env_token.or_else(|| config.token().map(str::to_string));
    wind_router::validate_bind_security(addr, token.as_deref()).map_err(invalid_input)?;
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let summary = production::summarize(&config);
    tracing::info!(
        component = "wind-router",
        event = "router.config_loaded",
        config = config_path,
        providers = summary.providers,
        credentials = summary.credentials,
        quota_groups = summary.quota_groups,
        access_mode = %summary.access_mode,
        retention_enabled = summary.retention_enabled,
        "production router configuration loaded"
    );
    let service = production::build_service_with_config_path(
        &config,
        &env,
        db_path,
        token,
        Some(std::path::Path::new(config_path)),
    )
    .map_err(invalid_input)?;
    service.resume();
    start_retention(Arc::clone(&service), config.retention().prune_interval_ms);
    wind_router::http::serve(service, addr).await
}

/// Deterministic offline path (no secrets required).
async fn serve_scripted(
    addr: SocketAddr,
    token: Option<String>,
    db_path: &Path,
) -> std::io::Result<()> {
    wind_router::validate_bind_security(addr, token.as_deref()).map_err(invalid_input)?;
    let scenario =
        std::env::var("WIND_ROUTER_SCENARIO").unwrap_or_else(|_| "text-basic".to_string());
    let gateway = Arc::new(scripted_gateway(&scenario));
    let service = Arc::new(
        RouterService::open(gateway, token, db_path)
            .map_err(|error| std::io::Error::other(error.to_string()))?
            .with_retention(RetentionPolicy::default()),
    );
    service.resume();
    start_retention(
        Arc::clone(&service),
        RetentionPolicy::default().prune_interval_ms,
    );
    wind_router::http::serve(service, addr).await
}

/// Prune once at startup, then on the configured cadence. Pruning never touches
/// non-terminal requests, so this is safe while the service is live.
fn start_retention(service: Arc<RouterService>, interval_ms: u64) {
    match service.prune() {
        Ok(deleted) if deleted > 0 => {
            tracing::info!(
                component = "wind-router",
                event = "router.retention_pruned",
                deleted_requests = deleted,
                "startup retention prune"
            );
        }
        Ok(_) => {}
        Err(error) => {
            tracing::error!(
                component = "wind-router",
                event = "router.retention_failed",
                error = %error,
                "startup retention prune failed"
            );
        }
    }
    if interval_ms == 0 {
        return;
    }
    tokio::spawn(async move {
        let period = Duration::from_millis(interval_ms.max(1_000));
        let mut ticker = tokio::time::interval(period);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            match service.prune() {
                Ok(deleted) if deleted > 0 => tracing::info!(
                    component = "wind-router",
                    event = "router.retention_pruned",
                    deleted_requests = deleted,
                    "periodic retention prune"
                ),
                Ok(_) => {}
                Err(error) => tracing::warn!(
                    component = "wind-router",
                    event = "router.retention_failed",
                    error = %error,
                    "retention prune failed; terminal data will be pruned on the next pass"
                ),
            }
        }
    });
}

fn invalid_input(message: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.to_string())
}

/// Install a `tracing` subscriber, but only when `RUST_LOG` asks for one.
///
/// The crate emits 22 `tracing::` events (see `grep -rc 'tracing::' src/`) that
/// used to be discarded, because a subscriber that is never installed makes
/// every one of them a no-op. Installing one unconditionally would change what
/// the binary writes to stderr for every existing caller, so the default stays
/// silent and the operator opts in with `RUST_LOG` — for example
/// `RUST_LOG=wind_router=debug`. This must run before the `block_on` below, so
/// the startup events in `serve_production` / `http::serve` are not lost.
fn init_tracing() {
    let Ok(raw) = std::env::var("RUST_LOG") else {
        return;
    };
    if raw.trim().is_empty() {
        return;
    }
    // `EnvFilter::new` cannot report a bad directive — it falls back to a
    // default filter, which reads as "the logs are empty" rather than "the
    // filter is wrong". Say so on stderr and stay silent instead.
    let filter = match tracing_subscriber::EnvFilter::try_new(&raw) {
        Ok(filter) => filter,
        Err(error) => {
            eprintln!("wind-router: ignoring invalid RUST_LOG {raw:?}: {error}");
            return;
        }
    };
    // `try_init` rather than `init`: a subscriber installed by an embedding
    // process must be left alone instead of aborting this one.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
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

fn database_path() -> std::io::Result<std::path::PathBuf> {
    let raw = std::env::var("WIND_ROUTER_DB").unwrap_or_else(|_| DEFAULT_DB.to_string());
    let path = std::path::PathBuf::from(raw);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    Ok(path)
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
