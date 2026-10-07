//! Local Decision Model facade: the composition root for `desktop/13`.
//!
//! The port and the service live in the leaf crate `wind-decision`; the SQL
//! repository lives in `wind-adapters::persistence`. This module is the only
//! place that wires them, exactly like every other capability: clients receive
//! a [`LocalDecisionService`], never a database handle.
//!
//! No engine is locked and none is faked. The production composition registers
//! [`UnavailableRuntime`] only; `desktop/15` registers the benchmark winner by
//! calling [`LocalDecisionService::register_runtime`].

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
    service.register_runtime(Arc::new(UnavailableRuntime::new()));
    Ok(service)
}
