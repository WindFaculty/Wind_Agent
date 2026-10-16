//! Local Decision Model facade: the composition root for `desktop/13`.
//!
//! The port and the service live in the leaf crate `wind-decision`; the SQL
//! repository lives in `wind-adapters::persistence`. This module is the only
//! place that wires them, exactly like every other capability: clients receive
//! a [`LocalDecisionService`], never a database handle.
//!
//! The engine is **locked** to Deem-9B-v1 (Q4_K_M) served by `llama-server`
//! over loopback — the configuration the desktop benchmark measured. Three
//! environment variables configure it without a rebuild:
//!
//! * `WIND_DECISION_BASE_URL` — default `http://127.0.0.1:8080` (loopback only);
//! * `WIND_DECISION_MODEL_PATH` — the GGUF path, recorded on load;
//! * `WIND_DECISION_CONTEXT` — per-slot context window, default `4096`.
//!
//! `UnavailableRuntime` stays registered as the honest off switch; a
//! misconfigured URL degrades to it with the reason attached, instead of
//! failing the app.

use std::path::Path;
use std::sync::Arc;

use wind_adapters::persistence::DecisionTraceRepository;
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};

pub use wind_decision::{
    BenchmarkRun, DecisionError, DecisionKind, DecisionLogEntry, DecisionLogsQuery,
    DecisionMetrics, DecisionOutcome, DecisionRecord, DecisionRecordsQuery, DecisionRequest,
    DecisionResponse, DecisionResult, DecisionTraceStore, LocalDecisionService, LocalModelRuntime,
    LocalModelStatus, LocalRuntimeInfo, LocalRuntimeState, LogLevel, RuntimeLoadQuery, RuntimeProbe,
    ScriptedRuntime, TelemetrySample, UnavailableRuntime,
};
pub use wind_decision::safety::{LlamaServerConfig, LlamaServerRuntime};

/// Runtime name the app selects when nothing else is persisted.
pub const DEFAULT_DECISION_RUNTIME: &str = "llama.cpp";

pub const ENV_BASE_URL: &str = "WIND_DECISION_BASE_URL";
pub const ENV_MODEL_PATH: &str = "WIND_DECISION_MODEL_PATH";
pub const ENV_CONTEXT: &str = "WIND_DECISION_CONTEXT";

/// The locked engine's configuration, overridable through the three
/// environment variables documented on the module.
pub fn llama_config_from_env() -> LlamaServerConfig {
    let base_url = std::env::var(ENV_BASE_URL)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| LlamaServerConfig::default().base_url);
    let model_path = std::env::var(ENV_MODEL_PATH)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let context_window = std::env::var(ENV_CONTEXT)
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value > 0)
        .or(Some(4096));
    LlamaServerConfig {
        base_url,
        model_path,
        context_window,
        ..LlamaServerConfig::default()
    }
}

/// Open the app-local decision trace (`<state_root>/local-decision/state/wind.db`)
/// and return the production service.
///
/// The trace is deliberately not the host database: the desktop app owns its
/// local-model decisions, and the renderer still never touches host state.
pub fn open_local_decision(state_root: &Path) -> Result<LocalDecisionService, DecisionError> {
    let paths = StoragePaths::from_workspace(state_root, "local-decision")
        .map_err(|error| DecisionError::Store(error.to_string()))?;
    let owner = OwnerInfo::new(format!("desktop-decision-{}", std::process::id()));
    let storage = Arc::new(
        Storage::open(paths, StorageOptions::default(), owner)
            .map_err(|error| DecisionError::Store(error.to_string()))?,
    );
    let store = Arc::new(DecisionTraceRepository::new(storage));
    let mut service = LocalDecisionService::new(store);
    match LlamaServerRuntime::new(llama_config_from_env()) {
        Ok(runtime) => {
            service.register_runtime(Arc::new(runtime));
            service.register_runtime(Arc::new(UnavailableRuntime::new()));
        }
        Err(error) => {
            // A routable or malformed URL is a configuration error, not a
            // crash: the feature degrades to the honest off switch and the
            // status reason says exactly what is wrong.
            service.register_runtime(Arc::new(UnavailableRuntime::with_reason(format!(
                "the local decision engine is misconfigured: {error}"
            ))));
        }
    }
    Ok(service)
}
