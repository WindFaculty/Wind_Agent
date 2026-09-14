//! Wind runtime — the single composition root (P12).
//!
//! Clients (CLI today, daemon/TUI/desktop later) only enter through the public
//! facades of [`WindRuntime`]:
//!
//! ```text
//! agents     chat turns and the coding loop
//! sessions   lifecycle commands, history, snapshots
//! models     catalog, provider configuration, usage
//! tools      schemas, approvals, tool ledger
//! artifacts  artifact writes, integrity, backups
//! ```
//!
//! This is the only crate allowed to know the whole graph: capability cores,
//! adapters and platform services are wired here and nowhere else. Storage,
//! repositories, the gateway and provider clients are never exposed to
//! callers.

// AppError wraps structured ConfigError provenance; see wind-config note.
#![allow(clippy::result_large_err)]

pub mod bootstrap;
pub(crate) mod composition;
pub mod diagnostics;
pub mod facade;

// Composition root.
pub use composition::adapters::{AgentWorkspace, DispatchAdapter};
pub use composition::providers::{validate_provider_config, ModelRuntime};
pub use composition::recovery::{RecoveryCoordinator, RecoverySummary};
pub use composition::tooling::{
    AgentDefinition, AgentDefinitions, Tooling, ToolingConfig, ToolsConfig,
};
pub use composition::{
    ChatCommandHandler, Runtime, RuntimeOptions, SessionCommandHandler, WindRuntime,
};

// Public facades.
pub use facade::{
    AgentFacade, ArtifactFacade, CancelTurnOutcome, ChatOutcome, CodingTaskOutcome, ModelFacade,
    SessionFacade, ToolFacade, ToolLedgerSummary,
};

// Bootstrap / diagnostics.
pub use bootstrap::{
    App, AppDependencies, AppError, AppOptions, AppState, LoggingMode, SystemIdSource,
};
pub use diagnostics::doctor::{run_doctor, Check, CheckStatus, DoctorOptions, DoctorReport};
pub use diagnostics::schema;

/// Generate every committed schema artifact (protocol + model protocol).
pub fn generate_all_schemas() -> Vec<wind_protocol::schema::GeneratedSchema> {
    schema::generate_all()
}

// Durable runtime facade types: clients render these, they never construct
// storage/services themselves.
pub use wind_artifacts::{
    ArtifactInspection, ArtifactStore, ArtifactView, OrphanScanReport, WriteRequest,
};
pub use wind_command_runtime::{CommandHandler, CommandRuntime, CommandScope};
pub use wind_event_runtime::{EventBus, EventPointer, EventStore};
pub use wind_kernel::{Clock, IdKind, IdSource};
pub use wind_protocol::{
    CommandEnvelope, CommandKind, CommandReceipt, EventCursor, EventEnvelope, ReceiptDisposition,
};
pub use wind_session::{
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
pub use wind_domain::{
    ArtifactId, CorrelationId, ErrorCode, OperationId, PrincipalId, SessionId, SessionState,
    SnapshotId, TurnId, TurnState, WorkspaceId,
};
pub use wind_model::domain::{CancelToken, ModelCapability, ModelStreamEvent, ProviderError};
pub use wind_observability::LoggingGuard;
pub use wind_secrets::{SecretRef, SecretStore, SecretValue};

// G03 model/agent facade re-exports.
pub use wind_agent_runtime::verification::VerificationResult;
pub use wind_agent_runtime::{
    command_plan, AgentConfig, AgentError, CodingBudget, CodingLoop, CodingOutcome, CodingReport,
    ConsumeOutcome, ContextStrategy, GatewayConsumer, InterruptReport, ToolDispatch,
    ToolDispatchOutcome, TurnInput, TurnOutcome, TurnRunReport, VerificationRunner,
    WorkspaceContext,
};
pub use wind_context::{BuiltContext, ContextError, TruncationStrategy};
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
