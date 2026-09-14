//! Compatibility bridge for the pre-P12 `wind-app` composition root.
//!
//! The runtime now lives in `runtime/wind-runtime`; this crate exists only so
//! pre-P12 callers keep compiling. Every item is an explicit re-export (no glob
//! re-exports, no logic). P13 removes this crate together with the other
//! compatibility bridges.

#![allow(clippy::result_large_err)]

// Composition root (new name: `WindRuntime`; `Runtime` is the transitional
// alias re-exported for pre-P12 callers).
pub use wind_runtime::{AgentDefinition, AgentDefinitions};
pub use wind_runtime::{
    AgentWorkspace, App, AppDependencies, AppError, AppOptions, AppState, ArtifactStore,
    CancelTurnOutcome, ChatCommandHandler, ChatOutcome, CodingTaskOutcome, DispatchAdapter,
    LoggingMode, ModelRuntime, RecoveryCoordinator, RecoverySummary, Runtime, RuntimeOptions,
    SessionCommandHandler, SystemIdSource, Tooling, ToolingConfig, ToolsConfig, WindRuntime,
};

// Diagnostics and schema helpers.
pub use wind_runtime::{init_diagnostics_logging, latest_backup_dir, run_doctor};
pub use wind_runtime::{schema, Check, CheckStatus, DoctorOptions, DoctorReport};

// Durable runtime facade types.
pub use wind_runtime::{
    create_backup, inspect_backup, restore_backup, BackupArtifactEntry, BackupInspection,
    BackupManifest, BackupReport, RestoreReport,
};
pub use wind_runtime::{local_principal_id, ResolvedWorkspace, WorkspaceError, WorkspaceService};
pub use wind_runtime::{ArtifactInspection, ArtifactView, OrphanScanReport, WriteRequest};
pub use wind_runtime::{
    ArtifactOrphanRepository, BootstrapReport, Durability, FaultPoint, Storage, StorageError,
    StorageOptions, StoragePaths, FAULT_ENV,
};
pub use wind_runtime::{Clock, IdKind, IdSource};
pub use wind_runtime::{
    CommandEnvelope, CommandKind, CommandReceipt, EventCursor, EventEnvelope, ReceiptDisposition,
};
pub use wind_runtime::{CommandHandler, CommandRuntime, CommandScope};
pub use wind_runtime::{EventBus, EventPointer, EventStore};
pub use wind_runtime::{
    ProjectionReport, SessionMutation, SessionProjection, SessionService, SessionSummary,
    SessionView, SnapshotLoad, SnapshotReport, SnapshotService, TurnFixture,
};

// Configuration and primitives.
pub use wind_runtime::LoggingGuard;
pub use wind_runtime::{
    load_config, load_providers, validate_logging_file, validate_logging_file_semantically,
    validate_wind_file, validate_wind_file_semantically, AgentSettings, ConfigError,
    EffectiveConfig, GatewaySettings, LoadOptions, LogDestination, LogFormat, LogLevel,
    LoggingLayer, LoggingSettings, ProviderConfig, ProviderInstanceSettings, ProviderLoadOptions,
    WindLayer,
};
pub use wind_runtime::{
    ArtifactId, CorrelationId, ErrorCode, OperationId, PrincipalId, SessionId, SessionState,
    SnapshotId, TurnId, TurnState, WorkspaceId,
};
pub use wind_runtime::{CancelToken, ModelCapability, ModelStreamEvent, ProviderError};
pub use wind_runtime::{SecretRef, SecretStore, SecretValue};

// G03 model/agent facade types.
pub use wind_runtime::CostEstimate;
pub use wind_runtime::{
    command_plan, AgentConfig, AgentError, CodingBudget, CodingLoop, CodingOutcome, CodingReport,
    ConsumeOutcome, ContextStrategy, GatewayConsumer, InterruptReport, ToolDispatch,
    ToolDispatchOutcome, TurnInput, TurnOutcome, TurnRunReport, VerificationResult,
    VerificationRunner, WorkspaceContext,
};
pub use wind_runtime::{
    AttemptRecord, GatewayConfig, GatewayError, GatewayLimits, GatewayMetrics, GatewayOutcome,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
pub use wind_runtime::{BuiltContext, ContextError, TruncationStrategy};
pub use wind_runtime::{ModelRecord, ProviderProtocol, StaticModelCatalog};
pub use wind_runtime::{ModelToolCallRow, ModelUsageRow, TurnMessageRow, UsageTotals};

// P12 facades (new surface; pre-P12 callers used the handle methods).
pub use wind_runtime::ToolLedgerSummary;
pub use wind_runtime::{AgentFacade, ArtifactFacade, ModelFacade, SessionFacade, ToolFacade};
