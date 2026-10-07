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

// AppError wraps structured ConfigError provenance; see `wind-platform::configuration`.
#![allow(clippy::result_large_err)]

pub(crate) mod application;
pub mod bootstrap;
pub(crate) mod composition;
pub mod control;
// Desktop V1 Local Decision Model facade (desktop/13): wires the leaf
// `wind-decision` contract to the SQLite trace repository in adapters.
pub mod decision;
// The recording course binds `wind-capture`, whose real-input path is
// Windows-only. The dependency is target-gated in Cargo.toml, so this module
// must be gated to match -- otherwise the crate still cannot compile off
// Windows. See the note on `[target.'cfg(windows)'.dependencies]`.
#[cfg(windows)]
pub mod course;
pub mod delegation;
pub mod diagnostics;
pub mod evolution;
pub mod facade;
pub mod schedule;

// Composition root.
pub use composition::adapters::{AgentWorkspace, DispatchAdapter};
pub use composition::providers::{
    resolve_router_endpoint, validate_provider_config, ModelRuntime, RouterSettings,
};
pub use composition::recovery::{RecoveryCoordinator, RecoverySummary};
pub use composition::router_service::{start_scripted_router, ScriptedRouter};
pub use composition::tooling::{
    AgentDefinition, AgentDefinitions, Tooling, ToolingConfig, ToolsConfig,
};
pub use composition::{
    CapabilityView, DispatchCommand, DispatchOutcomeView, IntegrationRuntime,
    IntegrationRuntimeError, IntegrationsConfig, OperationView, PluginConfig,
};
pub use composition::{ChatCommandHandler, RuntimeOptions, SessionCommandHandler, WindRuntime};

// Sub-agent delegation: the durable inbox writer, so an out-of-process driver (or
// a test) can put a row where the real one would go.
pub use delegation::delegation_inbox_append;

// Public facades.
pub use facade::{
    AcceptedCodingExecution, AgentFacade, ArtifactFacade, CancelTurnOutcome, ChatOutcome,
    CodingExecutionCancelAck, CodingExecutionClaim, CodingExecutionOutcome,
    CodingExecutionReconcileView, CodingExecutionView, CodingTaskOutcome, DelegatedTask,
    DelegationBudgetView, DelegationOutcome, DelegationTaskView, DelegationView, ModelFacade,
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
pub use wind_adapters::filesystem::{
    ArtifactInspection, ArtifactStore, ArtifactView, OrphanScanReport, WriteRequest,
};
pub use wind_adapters::messaging::{CommandHandler, CommandRuntime, CommandScope, EventStore};
pub use wind_adapters::persistence::backup::{
    create_backup, inspect_backup, restore_backup, BackupArtifactEntry, BackupInspection,
    BackupManifest, BackupReport, RestoreReport,
};
pub use wind_adapters::persistence::{
    ArtifactOrphanRepository, ModelToolCallRow, ModelUsageRow, TurnMessageRow, UsageTotals,
};
pub use wind_kernel::{Clock, IdKind, IdSource};
pub use wind_platform::messaging::{EventBus, EventPointer};
pub use wind_protocol::{
    CommandEnvelope, CommandKind, CommandReceipt, EventCursor, EventEnvelope, ReceiptDisposition,
};
pub use wind_session::{
    ProjectionReport, SessionMutation, SessionProjection, SessionService, SessionState,
    SessionSummary, SessionView, SnapshotLoad, SnapshotReport, SnapshotService, TurnFixture,
};

/// Newest backup directory under a runtime root, if any.
pub fn latest_backup_dir(runtime_root: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = runtime_root.join("backups");
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if path.is_dir()
            && path
                .join(wind_adapters::persistence::backup::MANIFEST_FILE)
                .is_file()
        {
            entries.push(path);
        }
    }
    entries.sort();
    entries.pop()
}
pub use wind_platform::database::{
    BootstrapReport, ConnectionSettings, Durability, FaultPoint, ReadPool, Storage, StorageError,
    StorageOptions, StoragePaths, FAULT_ENV,
};
pub use wind_workspace::{local_principal_id, ResolvedWorkspace, WorkspaceError, WorkspaceService};

// Facade re-exports: clients use application types, not crate internals.
pub use wind_adapters::intelligence::persistence::{read_index_metadata, IndexMetadata};
pub use wind_adapters::secrets::{SecretRef, SecretStore, SecretValue};
pub use wind_agent::{
    command_plan, AgentConfig, AgentError, CodingBudget, CodingLoop, CodingOutcome, CodingReport,
    ConsumeOutcome, ContextStrategy, InterruptReport, ModelStreamConsumer as GatewayConsumer,
    ToolDispatch, ToolDispatchOutcome, TurnInput, TurnOutcome, TurnRunReport, TurnState,
    VerificationResult, VerificationRunner, WorkspaceContext,
};
pub use wind_kernel::{
    ArtifactId, CorrelationId, ErrorCode, OperationId, PrincipalId, SessionId, SnapshotId, TurnId,
    WorkspaceId,
};
pub use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, ContentBlock, GenerationOptions, ModelCapability,
    ModelStreamEvent, ProviderError, RequestTimeouts, TokenBudget,
};
pub use wind_platform::configuration::{
    load as load_config, load_providers, validate_logging_file, validate_logging_file_semantically,
    validate_wind_file, validate_wind_file_semantically, AgentSettings, AuthorizedPaidModelSetting,
    ConfigError, CostRoutingSettings, EffectiveConfig, GatewaySettings, LoadOptions,
    LogDestination, LogFormat, LogLevel, LoggingLayer, LoggingSettings, ProviderConfig,
    ProviderInstanceSettings, ProviderLoadOptions, WindLayer,
};
pub use wind_platform::observability::LoggingGuard;
pub use wind_platform::os::terminal::read_secret;
mod interrupt;
pub use interrupt::ConsoleCancellation;

// G03 model/agent facade re-exports.
pub use wind_context::{BuiltContext, ContextError, TruncationStrategy};
pub use wind_model::application::{
    AttemptRecord, GatewayConfig, GatewayError, GatewayLimits, GatewayMetrics, GatewayOutcome,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
pub use wind_model::catalog::{ModelRecord, ProviderProtocol, StaticModelCatalog};
pub use wind_model::domain::CostEstimate;

// ADR-017 Phase 6: standalone router client surface. The CLI reaches the
// router service through these owned types; it never imports reqwest/tokio.
pub use wind_router::{
    format_redacted_attempt_report, CreateRequest, ListRequestsResponse, RequestBudget,
    RequestState, RequestStatusResponse, RouterAdmin, RouterClient, RouterClientError,
    RouterModelPort, RouterProgress, RouterProgressSink, SseControl, StreamOutcome,
};

/// Initialize process logging for diagnostics with safe defaults. Repeated
/// calls are harmless (an already-installed subscriber is left untouched).
pub fn init_diagnostics_logging() -> Result<(), AppError> {
    use wind_platform::observability::{
        LogDestination as ObsDestination, LogFormat as ObsFormat, LoggingInit,
    };
    let settings = LoggingInit {
        level: tracing::Level::INFO,
        format: ObsFormat::Json,
        destination: ObsDestination::Stderr,
    };
    match wind_platform::observability::init(settings) {
        Ok(_) => Ok(()),
        Err(wind_platform::observability::LoggingError::AlreadyInitialized) => Ok(()),
        Err(error) => Err(AppError::Logging(error)),
    }
}

/// Initialize process logging in verbose debug mode (`wind --debug`, PHASE 13).
///
/// Emits DEBUG-level, human-readable records on stderr — always through the
/// redacting writer, so credential material can never reach the terminal. The
/// correlation/session spans already attached by the runtime make every record
/// traceable end to end. Repeated calls are harmless.
pub fn init_debug_logging() -> Result<(), AppError> {
    use wind_platform::observability::{
        LogDestination as ObsDestination, LogFormat as ObsFormat, LoggingInit,
    };
    let settings = LoggingInit {
        level: tracing::Level::DEBUG,
        format: ObsFormat::Text,
        destination: ObsDestination::Stderr,
    };
    let result = match wind_platform::observability::init(settings) {
        Ok(_) => Ok(()),
        Err(wind_platform::observability::LoggingError::AlreadyInitialized) => Ok(()),
        Err(error) => Err(AppError::Logging(error)),
    };
    if result.is_ok() {
        tracing::debug!(
            component = "wind-cli",
            event = "cli.debug.enabled",
            "verbose debug logging enabled (level=DEBUG)"
        );
    }
    result
}

/// Keep routine CLI diagnostics in the workspace runtime directory.
pub fn init_cli_logging(workspace: &std::path::Path) -> Result<(), AppError> {
    use wind_platform::observability::{LogDestination, LogFormat, LoggingInit};
    let root =
        std::fs::canonicalize(workspace).map_err(|error| AppError::Internal(error.to_string()))?;
    let mut dir = root.clone();
    for part in [".wind", "runtime", "logs"] {
        dir.push(part);
        if dir.exists() {
            let resolved = std::fs::canonicalize(&dir)
                .map_err(|error| AppError::Internal(error.to_string()))?;
            if !resolved.starts_with(&root) {
                return Err(AppError::Internal("log directory escapes workspace".into()));
            }
        } else {
            std::fs::create_dir(&dir).map_err(|error| AppError::Internal(error.to_string()))?;
        }
    }
    match wind_platform::observability::init_file(
        LoggingInit {
            level: tracing::Level::INFO,
            format: LogFormat::Json,
            destination: LogDestination::Stderr,
        },
        dir.join(format!("wind-{}.jsonl", std::process::id())),
    ) {
        Ok(_) | Err(wind_platform::observability::LoggingError::AlreadyInitialized) => Ok(()),
        Err(error) => Err(AppError::Logging(error)),
    }
}
