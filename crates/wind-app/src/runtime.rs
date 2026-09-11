//! Durable runtime composition (G02-04..G02-12).
//!
//! Startup order: configuration → workspace resolved → storage ownership →
//! open/migrate/integrity → recovery → READY. Clients only ever see this
//! facade; they never receive storage/provider/worker handles.

use crate::app::{App, AppDependencies, AppOptions, LoggingMode};
use crate::command_handler::SessionCommandHandler;
use crate::error::AppError;
use crate::id_source::SystemIdSource;
use crate::recovery::{RecoveryCoordinator, RecoverySummary};
use serde_json::Map;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wind_artifacts::{ArtifactStore, ArtifactView, OrphanScanReport, WriteRequest};
use wind_command_runtime::{CommandHandler, CommandRuntime};
use wind_contracts::{
    Clock, CommandEnvelope, CommandKind, CommandReceipt, EventEnvelope, IdKind, IdSource,
    Principal, PrincipalKindValue, SystemClock,
};
use wind_domain::{CommandId, CorrelationId, IdempotencyKey, PrincipalId, SessionId, TurnId};
use wind_event_runtime::{EventBus, EventStore};
use wind_session_runtime::{
    ProjectionReport, SessionService, SessionSummary, SessionView, SnapshotReport, SnapshotService,
    TurnFixture,
};
use wind_storage::backup::{self, BackupInspection, BackupReport, RestoreReport};
use wind_storage::{Durability, OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_workspace::{local_principal_id, ResolvedWorkspace, WorkspaceService};

/// Options for opening the durable runtime.
pub struct RuntimeOptions {
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
    pub correlation_id: Option<CorrelationId>,
    pub env: Option<BTreeMap<String, String>>,
    /// Tests inject the deterministic principal; production resolves the host.
    pub principal_id: Option<PrincipalId>,
    pub id_source: Option<Arc<dyn IdSource>>,
    pub clock: Option<Arc<dyn Clock>>,
    /// Artifact orphan grace interval (tests use zero to exercise cleanup).
    pub artifact_grace: Option<Duration>,
    pub logging_mode: LoggingMode,
}

impl RuntimeOptions {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            profile: None,
            correlation_id: None,
            env: None,
            principal_id: None,
            id_source: None,
            clock: None,
            artifact_grace: None,
            logging_mode: LoggingMode::External,
        }
    }
}

/// The durable runtime: storage, session/event/artifact services and the
/// command runtime, all sharing one authoritative storage root.
pub struct Runtime {
    app: App,
    storage: Arc<Storage>,
    bus: Arc<EventBus>,
    principal_id: PrincipalId,
    correlation_id: CorrelationId,
    ids: Arc<dyn IdSource>,
    workspace: WorkspaceService,
    sessions: SessionService,
    snapshots: SnapshotService,
    artifacts: ArtifactStore,
    commands: CommandRuntime,
    handler: Arc<dyn CommandHandler>,
    recovery: RecoverySummary,
}

impl Runtime {
    /// Bootstrap configuration, open storage, run recovery and become READY.
    pub fn open(options: RuntimeOptions) -> Result<Self, AppError> {
        let clock: Arc<dyn Clock> = options
            .clock
            .clone()
            .unwrap_or_else(|| Arc::new(SystemClock));
        let ids: Arc<dyn IdSource> = options
            .id_source
            .clone()
            .unwrap_or_else(|| Arc::new(SystemIdSource::new()));
        let principal_id = options
            .principal_id
            .clone()
            .unwrap_or_else(local_principal_id);

        let mut app_options = AppOptions::new(options.workspace_root.clone());
        app_options.profile = options.profile.clone();
        app_options.correlation_id = options.correlation_id.clone();
        app_options.env = options.env.clone();
        let dependencies = AppDependencies {
            clock: Some(Arc::clone(&clock)),
            model_gateway: None,
            tool_executor: None,
            worker: None,
        };
        let app = App::bootstrap_with(app_options, dependencies, options.logging_mode)?;
        let correlation_id = app.correlation_id().clone();
        let config = app.config().clone();

        // Storage root is derived from the *resolved* workspace configuration.
        let paths = StoragePaths::resolve(config.runtime_root.clone())?;
        let storage_options = StorageOptions {
            durability: match config.storage.durability {
                wind_config::Durability::Normal => Durability::Normal,
                wind_config::Durability::Full => Durability::Full,
            },
            busy_timeout_ms: config.storage.busy_timeout_ms,
            writer_queue_size: config.writer_queue_size,
            enqueue_timeout_ms: config.enqueue_timeout_ms,
        };
        let owner = OwnerInfo::new(format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        ));
        let storage = Arc::new(Storage::open(paths, storage_options, owner)?);

        let bus = Arc::new(EventBus::new());
        let events = EventStore::new(Arc::clone(&storage), Arc::clone(&ids), Arc::clone(&clock));
        let workspace =
            WorkspaceService::new(Arc::clone(&storage), Arc::clone(&ids), Arc::clone(&clock));
        let sessions = SessionService::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            events.clone(),
        );
        let snapshots = SnapshotService::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            events.clone(),
        );
        let artifacts = ArtifactStore::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            events.clone(),
            Arc::clone(&bus),
            options.artifact_grace.unwrap_or(Duration::from_secs(300)),
        );

        let recovery = RecoveryCoordinator::run(
            &storage,
            &sessions,
            &snapshots,
            &artifacts,
            &clock,
            &correlation_id,
        )?;

        let commands = CommandRuntime::new(Arc::clone(&storage), Arc::clone(&clock));
        let handler: Arc<dyn CommandHandler> = Arc::new(SessionCommandHandler::new(
            Arc::clone(&storage),
            sessions.clone(),
            workspace.clone(),
        ));

        tracing::info!(
            component = "wind-app",
            event = "runtime.ready",
            correlation_id = %correlation_id,
            schema_version = storage.schema_version() as u64,
            "durable runtime ready"
        );

        Ok(Self {
            app,
            storage,
            bus,
            principal_id,
            correlation_id,
            ids,
            workspace,
            sessions,
            snapshots,
            artifacts,
            commands,
            handler,
            recovery,
        })
    }

    /// Convenience constructor for CLI/tests that want defaults plus config.
    pub fn open_workspace(workspace_root: impl Into<PathBuf>) -> Result<Self, AppError> {
        let mut options = RuntimeOptions::new(workspace_root);
        options.logging_mode = LoggingMode::External;
        Self::open(options)
    }

    pub fn principal_id(&self) -> &PrincipalId {
        &self.principal_id
    }

    pub fn correlation_id(&self) -> &CorrelationId {
        &self.correlation_id
    }

    pub fn storage(&self) -> &Arc<Storage> {
        &self.storage
    }

    pub fn bus(&self) -> &Arc<EventBus> {
        &self.bus
    }

    pub fn recovery(&self) -> &RecoverySummary {
        &self.recovery
    }

    pub fn config(&self) -> &wind_config::EffectiveConfig {
        self.app.config()
    }

    /// Register or resolve the workspace for a canonical root path.
    pub fn ensure_workspace(&self, root: &Path) -> Result<ResolvedWorkspace, AppError> {
        let resolved = self.workspace.ensure_workspace(&self.principal_id, root)?;
        // The storage root itself must live under the configured runtime root;
        // a workspace never overrides storage authority.
        if resolved.canonical_root.is_empty() {
            return Err(AppError::Internal(
                "resolved workspace root must not be empty".to_string(),
            ));
        }
        Ok(resolved)
    }

    /// Build a canonical command envelope for the local principal.
    pub fn build_command(
        &self,
        kind: CommandKind,
        payload: Map<String, serde_json::Value>,
        idempotency_key: Option<&str>,
    ) -> Result<CommandEnvelope, AppError> {
        let command_id = CommandId::new(self.ids.next_id(IdKind::Command))
            .map_err(|error| AppError::Internal(error.to_string()))?;
        let key = match idempotency_key {
            Some(value) => {
                IdempotencyKey::new(value).map_err(|error| AppError::Internal(error.to_string()))?
            }
            None => IdempotencyKey::new(format!("ik_{}", command_id.as_str()))
                .map_err(|error| AppError::Internal(error.to_string()))?,
        };
        Ok(CommandEnvelope {
            command_id,
            kind,
            schema_version: wind_domain::SchemaVersion::CURRENT,
            correlation_id: self.correlation_id.clone(),
            causation_id: None,
            idempotency_key: key,
            expected_version: None,
            principal: Principal {
                principal_id: self.principal_id.clone(),
                kind: PrincipalKindValue::LocalUser,
            },
            payload,
        })
    }

    /// Execute a command and publish committed events after the transaction.
    pub fn execute(&self, envelope: &CommandEnvelope) -> Result<CommandReceipt, AppError> {
        let execution = self
            .commands
            .execute(envelope, Arc::clone(&self.handler))
            .map_err(AppError::Rejected)?;
        if !execution.events.is_empty() {
            self.bus.publish(&execution.events);
        }
        Ok(execution.receipt)
    }

    pub fn session_show(&self, session_id: &SessionId) -> Result<SessionView, AppError> {
        Ok(self.sessions.show_session(session_id)?)
    }

    pub fn session_list(&self, include_archived: bool) -> Result<Vec<SessionSummary>, AppError> {
        Ok(self
            .sessions
            .list_sessions(&self.principal_id, include_archived)?)
    }

    pub fn session_history(
        &self,
        session_id: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventEnvelope>, AppError> {
        Ok(self.sessions.history(session_id, after_sequence, limit)?)
    }

    /// Create a turn/task/agent durable fixture (maintainer/demo tooling).
    pub fn seed_turn_fixture(&self, session_id: &SessionId) -> Result<TurnFixture, AppError> {
        let session = session_id.clone();
        if self.sessions.show_session(&session).is_err() {
            return Err(AppError::Storage(wind_storage::StorageError::NotFound {
                kind: "session",
                id: session.to_string(),
            }));
        }
        let correlation = self.correlation_id.clone();
        let sessions = self.sessions.clone();
        let fixture = self.storage.commit(move |tx| {
            sessions
                .seed_turn_fixture(tx, &session, &correlation)
                .map_err(crate::recovery::session_to_storage)
        })?;
        self.bus.publish(&fixture.events);
        Ok(fixture)
    }

    /// Finalize an artifact (atomic write + metadata + durable event).
    pub fn artifact_put(
        &self,
        session_id: &SessionId,
        turn_id: Option<TurnId>,
        kind: &str,
        mime_type: Option<&str>,
        provenance: Option<&str>,
        bytes: Vec<u8>,
    ) -> Result<ArtifactView, AppError> {
        Ok(self.artifacts.write(WriteRequest {
            session_id: session_id.clone(),
            turn_id,
            kind: kind.to_string(),
            mime_type: mime_type.map(str::to_string),
            provenance: provenance.map(str::to_string),
            correlation_id: self.correlation_id.clone(),
            bytes,
        })?)
    }

    pub fn artifact_inspect(
        &self,
        artifact_id: &wind_domain::ArtifactId,
    ) -> Result<wind_artifacts::ArtifactInspection, AppError> {
        Ok(self.artifacts.inspect(artifact_id)?)
    }

    pub fn scan_orphans(&self) -> Result<OrphanScanReport, AppError> {
        Ok(self.artifacts.scan_orphans()?)
    }

    pub fn snapshot_create(&self, session_id: &SessionId) -> Result<SnapshotReport, AppError> {
        Ok(self.snapshots.create_snapshot(session_id)?)
    }

    pub fn projection(&self, session_id: &SessionId) -> Result<ProjectionReport, AppError> {
        Ok(self.snapshots.projection(session_id)?)
    }

    pub fn backup_create(&self) -> Result<BackupReport, AppError> {
        Ok(backup::create_backup(&self.storage)?)
    }

    pub fn backup_inspect(&self, backup_dir: &Path) -> Result<BackupInspection, AppError> {
        Ok(backup::inspect_backup(backup_dir)?)
    }

    pub fn backup_restore(
        &self,
        backup_dir: &Path,
        target_runtime_root: &Path,
        overwrite: bool,
    ) -> Result<RestoreReport, AppError> {
        Ok(backup::restore_backup(
            backup_dir,
            target_runtime_root,
            overwrite,
        )?)
    }

    pub fn latest_backups(&self) -> Result<Vec<PathBuf>, AppError> {
        let dir = self.storage.paths().backups_dir();
        let mut entries = Vec::new();
        if let Ok(read) = std::fs::read_dir(&dir) {
            for entry in read.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join(backup::MANIFEST_FILE).is_file() {
                    entries.push(path);
                }
            }
        }
        entries.sort();
        Ok(entries)
    }

    /// Graceful shutdown: drain the writer and release ownership.
    pub fn shutdown(mut self) -> Result<(), AppError> {
        self.storage.shutdown();
        self.app.shutdown()
    }
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runtime")
            .field("principal_id", &self.principal_id)
            .field("correlation_id", &self.correlation_id)
            .field("runtime_root", &self.storage.paths().runtime_root())
            .field("schema_version", &self.storage.schema_version())
            .field("recovery", &self.recovery)
            .finish_non_exhaustive()
    }
}
