//! Application composition root and lifecycle (G01-06).
//!
//! Clients (CLI today, daemon/TUI/Desktop later) only enter through this
//! facade. `wind-app` is the single place that wires configuration,
//! observability and future runtime ports; it never exposes storage, provider
//! or Python handles to callers.

// AppError wraps structured ConfigError provenance; see wind-config note.
#![allow(clippy::result_large_err)]

pub mod agent_workspace;
pub mod app;
pub mod chat_handler;
pub mod command_handler;
pub mod doctor;
pub mod error;
pub mod id_source;
pub mod lifecycle;
pub mod model;
pub mod recovery;
pub mod runtime;
pub mod tooling;

pub use agent_workspace::AgentWorkspace;
pub use app::{App, AppDependencies, AppOptions, LoggingMode};
pub use chat_handler::ChatCommandHandler;
pub use command_handler::SessionCommandHandler;
pub use doctor::{run_doctor, CheckStatus, DoctorOptions, DoctorReport};
pub use error::AppError;
pub use id_source::SystemIdSource;
pub use lifecycle::AppState;
pub use model::ModelRuntime;
pub use recovery::{RecoveryCoordinator, RecoverySummary};
pub use runtime::{CancelTurnOutcome, ChatOutcome, CodingTaskOutcome, Runtime, RuntimeOptions};
pub use tooling::{
    AgentDefinition, AgentDefinitions, DispatchAdapter, Tooling, ToolingConfig, ToolsConfig,
};

// Durable runtime facade types: clients render these, they never construct
// storage/services themselves.
pub use wind_artifacts::{
    ArtifactInspection, ArtifactStore, ArtifactView, OrphanScanReport, WriteRequest,
};
pub use wind_command_runtime::{CommandHandler, CommandRuntime, CommandScope};
pub use wind_contracts::{
    CommandEnvelope, CommandKind, CommandReceipt, EventCursor, EventEnvelope, IdKind, IdSource,
    ReceiptDisposition,
};
pub use wind_event_runtime::{EventBus, EventPointer, EventStore};
pub use wind_session_runtime::{
    ProjectionReport, SessionMutation, SessionProjection, SessionService, SessionSummary,
    SessionView, SnapshotLoad, SnapshotReport, SnapshotService, TurnFixture,
};
pub use wind_storage::backup::{
    create_backup, inspect_backup, restore_backup, BackupArtifactEntry, BackupInspection,
    BackupManifest, BackupReport, RestoreReport,
};

/// Newest backup directory under a runtime root, if any.
pub fn latest_backup_dir(runtime_root: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = runtime_root.join("backups");
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if path.is_dir() && path.join(wind_storage::backup::MANIFEST_FILE).is_file() {
            entries.push(path);
        }
    }
    entries.sort();
    entries.pop()
}
pub use wind_storage::{
    ArtifactOrphanRepository, BootstrapReport, Durability, FaultPoint, Storage, StorageError,
    StorageOptions, StoragePaths, FAULT_ENV,
};
pub use wind_workspace::{local_principal_id, ResolvedWorkspace, WorkspaceError, WorkspaceService};

// Facade re-exports: clients use application types, not crate internals.
pub use wind_config::{
    load as load_config, load_providers, validate_logging_file, validate_logging_file_semantically,
    validate_wind_file, validate_wind_file_semantically, AgentSettings, ConfigError,
    EffectiveConfig, GatewaySettings, LoadOptions, LogDestination, LogFormat, LogLevel,
    LoggingLayer, LoggingSettings, ProviderConfig, ProviderInstanceSettings, ProviderLoadOptions,
    WindLayer,
};
pub use wind_contracts::model::CancelToken;
pub use wind_contracts::{Clock, ModelGateway, ToolExecutor, WorkerClient};
pub use wind_domain::{
    ArtifactId, CorrelationId, ErrorCode, PrincipalId, SessionId, SnapshotId, TurnId, WorkspaceId,
};
pub use wind_observability::LoggingGuard;
pub use wind_secrets::{SecretRef, SecretStore, SecretValue};

// G03 model/agent facade re-exports.
pub use wind_agent_runtime::{
    command_plan, AgentConfig, AgentError, CodingBudget, CodingLoop, CodingOutcome, CodingReport,
    ConsumeOutcome, ContextStrategy, GatewayConsumer, InterruptReport, ToolDispatch,
    ToolDispatchOutcome, TurnInput, TurnOutcome, TurnRunReport, VerificationRunner,
    WorkspaceContext,
};
pub use wind_context_core::{BuiltContext, ContextError, TruncationStrategy};
pub use wind_contracts::model::ModelCapability;
pub use wind_model::application::{
    AttemptRecord, GatewayConfig, GatewayError, GatewayLimits, GatewayMetrics, GatewayOutcome,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
pub use wind_model::catalog::{ModelRecord, ProviderProtocol, StaticModelCatalog};
pub use wind_model::domain::CostEstimate;
pub use wind_storage::{ModelToolCallRow, ModelUsageRow, TurnMessageRow, UsageTotals};

/// Initialize process logging for diagnostics with safe defaults. Repeated
/// calls are harmless (an already-installed subscriber is left untouched).
pub fn init_diagnostics_logging() -> Result<(), AppError> {
    use wind_observability::{
        LogDestination as ObsDestination, LogFormat as ObsFormat, LoggingInit,
    };
    let settings = LoggingInit {
        level: tracing::Level::INFO,
        format: ObsFormat::Json,
        destination: ObsDestination::Stderr,
    };
    match wind_observability::init(settings) {
        Ok(_) => Ok(()),
        Err(wind_observability::LoggingError::AlreadyInitialized) => Ok(()),
        Err(error) => Err(AppError::Logging(error)),
    }
}
