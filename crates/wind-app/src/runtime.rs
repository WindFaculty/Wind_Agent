//! Durable runtime composition (G02-04..G02-12).
//!
//! Startup order: configuration → workspace resolved → storage ownership →
//! open/migrate/integrity → recovery → READY. Clients only ever see this
//! facade; they never receive storage/provider/worker handles.

use crate::app::{App, AppDependencies, AppOptions, LoggingMode};
use crate::chat_handler::ChatCommandHandler;
use crate::command_handler::SessionCommandHandler;
use crate::error::AppError;
use crate::id_source::SystemIdSource;
use crate::model::ModelRuntime;
use crate::recovery::{RecoveryCoordinator, RecoverySummary};
use serde_json::{json, Map};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wind_agent_runtime::{GatewayConsumer, TurnRunReport};
use wind_artifacts::{ArtifactStore, ArtifactView, OrphanScanReport, WriteRequest};
use wind_command_runtime::{CommandHandler, CommandRuntime};
use wind_config::{load_providers, ProviderConfig, ProviderLoadOptions};
use wind_contracts::model::CancelToken;
use wind_contracts::{
    Clock, CommandEnvelope, CommandKind, CommandReceipt, EventEnvelope, IdKind, IdSource,
    Principal, PrincipalKindValue, SystemClock,
};
use wind_domain::{CommandId, CorrelationId, IdempotencyKey, PrincipalId, SessionId, TurnId};
use wind_event_runtime::{EventBus, EventStore};
use wind_model::application::{GatewayMetrics, ModelGatewayService};
use wind_model::catalog::StaticModelCatalog;
use wind_session_runtime::{
    ProjectionReport, SessionService, SessionSummary, SessionView, SnapshotReport, SnapshotService,
    TurnFixture,
};
use wind_storage::backup::{self, BackupInspection, BackupReport, RestoreReport};
use wind_storage::{
    Durability, ModelToolCallRow, ModelUsageRepository, OwnerInfo, Storage, StorageOptions,
    StoragePaths, TurnMessageRow, UsageTotals,
};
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
    /// Tests inject provider/gateway/agent configuration instead of files.
    pub provider_config: Option<ProviderConfig>,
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
            provider_config: None,
        }
    }
}

/// The durable runtime: storage, session/event/artifact services, the command
/// runtime and the G03 model/agent runtime, all sharing one authoritative
/// storage root.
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
    model: ModelRuntime,
    providers: ProviderConfig,
    interrupted_requests: u64,
    tooling: crate::tooling::Tooling,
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

        // G03 model runtime: provider configuration -> catalog/adapters/secrets
        // -> gateway -> direct-strategy agent runtime.
        let env_map = options
            .env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let providers = match options.provider_config.clone() {
            Some(providers) => providers,
            None => load_providers(&ProviderLoadOptions {
                workspace_root: options.workspace_root.clone(),
                profile: config.profile.clone(),
                env: env_map.clone(),
            })?,
        };
        let model = ModelRuntime::build(
            Arc::clone(&storage),
            events.clone(),
            Arc::clone(&bus),
            Arc::clone(&ids),
            Arc::clone(&clock),
            providers.clone(),
            env_map,
        )?;

        let recovery = RecoveryCoordinator::run(
            &storage,
            &sessions,
            &snapshots,
            &artifacts,
            &clock,
            &correlation_id,
        )?;

        // G03 recovery: never assume an in-flight provider request survived a
        // restart; reconcile them to INTERRUPTED with an honest event.
        let interrupt_report = model.agent().reconcile_interrupted(&correlation_id)?;

        // G04 composition: one tool pipeline + coding loop over the same
        // storage/event/authority substrate.
        let tooling = crate::tooling::Tooling::build(
            &options.workspace_root,
            Arc::clone(&storage),
            events.clone(),
            Arc::clone(&bus),
            Arc::clone(&ids),
            Arc::clone(&clock),
            options.artifact_grace.unwrap_or(Duration::from_secs(300)),
            Arc::clone(model.agent()),
        )?;
        let tool_reconcile = tooling.reconcile()?;
        if tool_reconcile.unknown_operations > 0 || tool_reconcile.orphaned_processes > 0 {
            tracing::warn!(
                component = "wind-app",
                event = "tools.reconciled",
                unknown_operations = tool_reconcile.unknown_operations,
                orphaned_processes = tool_reconcile.orphaned_processes,
                "tool ledger reconciled after restart"
            );
        }

        let commands = CommandRuntime::new(Arc::clone(&storage), Arc::clone(&clock));
        let session_handler =
            SessionCommandHandler::new(Arc::clone(&storage), sessions.clone(), workspace.clone());
        let handler: Arc<dyn CommandHandler> = Arc::new(ChatCommandHandler::new(
            session_handler,
            Arc::clone(model.agent()),
            Arc::clone(&storage),
        ));

        tracing::info!(
            component = "wind-app",
            event = "runtime.ready",
            correlation_id = %correlation_id,
            schema_version = storage.schema_version() as u64,
            provider_instances = providers.instances.len() as u64,
            interrupted_requests = interrupt_report.interrupted_requests,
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
            model,
            providers,
            interrupted_requests: interrupt_report.interrupted_requests,
            tooling,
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

    // ------------------------------------------------------------------
    // G03: model gateway / single-agent chat
    // ------------------------------------------------------------------

    pub fn providers_config(&self) -> &ProviderConfig {
        &self.providers
    }

    pub fn model_catalog(&self) -> &Arc<StaticModelCatalog> {
        self.model.catalog()
    }

    pub fn gateway(&self) -> &Arc<ModelGatewayService> {
        self.model.gateway()
    }

    pub fn gateway_metrics(&self) -> Arc<GatewayMetrics> {
        self.model.gateway().metrics()
    }

    pub fn selected_model(&self) -> Option<&str> {
        self.model.selected_model()
    }

    pub fn interrupted_requests(&self) -> u64 {
        self.interrupted_requests
    }

    /// Submit a chat turn: the command creates the durable turn/user message,
    /// then the direct strategy streams the model response to `consumer`.
    pub fn chat(
        &self,
        session_id: &SessionId,
        text: &str,
        idempotency_key: Option<&str>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<ChatOutcome, AppError> {
        let payload = map([
            ("session_id", json!(session_id.as_str())),
            ("input", json!({"kind": "text", "text": text})),
        ]);
        let envelope = self.build_command(CommandKind::TurnSubmit, payload, idempotency_key)?;
        let receipt = self.execute(&envelope)?;
        let turn_raw = receipt
            .result
            .as_ref()
            .and_then(|value| value.get("turn_id"))
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                AppError::Internal("turn.submit receipt is missing turn_id".to_string())
            })?;
        let turn_id =
            TurnId::new(turn_raw).map_err(|error| AppError::Internal(error.to_string()))?;
        let report =
            self.model
                .agent()
                .run_turn(&turn_id, &self.correlation_id, consumer, cancel)?;
        Ok(ChatOutcome { receipt, report })
    }

    /// Run an already-created turn (resume path after user confirmation).
    pub fn run_turn(
        &self,
        turn_id: &TurnId,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<TurnRunReport, AppError> {
        Ok(self
            .model
            .agent()
            .run_turn(turn_id, &self.correlation_id, consumer, cancel)?)
    }

    /// Cancel a turn. In-process runners are signalled (the runner persists the
    /// terminal state); otherwise a durable `turn.cancel` command is used.
    pub fn cancel_turn(
        &self,
        turn_id: &TurnId,
        reason: Option<&str>,
    ) -> Result<CancelTurnOutcome, AppError> {
        if self.model.agent().signal_cancel(turn_id) {
            return Ok(CancelTurnOutcome::Requested {
                turn_id: turn_id.clone(),
            });
        }
        let mut payload = Map::new();
        payload.insert("turn_id".to_string(), json!(turn_id.as_str()));
        if let Some(reason) = reason {
            payload.insert("reason".to_string(), json!(reason));
        }
        let envelope = self.build_command(CommandKind::TurnCancel, payload, None)?;
        let receipt = self.execute(&envelope)?;
        Ok(CancelTurnOutcome::Durable { receipt })
    }

    pub fn session_messages(
        &self,
        session_id: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessageRow>, AppError> {
        Ok(self.model.agent().session_messages(session_id, limit)?)
    }

    pub fn turn_tool_calls(&self, turn_id: &TurnId) -> Result<Vec<ModelToolCallRow>, AppError> {
        Ok(self.model.agent().tool_calls_for_turn(turn_id)?)
    }

    /// Durable tool-ledger and verification summary used by the recovery
    /// presentation (`wind session show`). Unknown operations are reported
    /// honestly; they are never presented as completed.
    pub fn session_tool_summary(
        &self,
        session_id: &SessionId,
    ) -> Result<ToolLedgerSummary, AppError> {
        let session = session_id.clone();
        let operations = self.storage.read(move |conn| {
            wind_storage::ToolOperationRepository.list_by_session(conn, &session)
        })?;
        let mut summary = ToolLedgerSummary::default();
        for operation in &operations {
            match operation.state {
                wind_domain::ToolOperationState::Succeeded => summary.completed_operations += 1,
                wind_domain::ToolOperationState::Failed => summary.failed_operations += 1,
                wind_domain::ToolOperationState::Denied => summary.denied_operations += 1,
                wind_domain::ToolOperationState::OutcomeUnknown => summary.unknown_operations += 1,
                wind_domain::ToolOperationState::WaitingApproval => summary.waiting_approval += 1,
                _ => {}
            }
        }
        let operation_ids: std::collections::BTreeSet<&str> = operations
            .iter()
            .map(|operation| operation.operation_id.as_str())
            .collect();
        summary.pending_approvals = self
            .tooling
            .pending_approvals()?
            .iter()
            .filter(|request| operation_ids.contains(request.operation_id.as_str()))
            .count() as u64;
        let session = session_id.clone();
        summary.latest_verification_state = self
            .storage
            .read(move |conn| {
                wind_storage::VerificationRunRepository.latest_for_session(conn, &session)
            })?
            .map(|row| row.state.as_str().to_string());
        Ok(summary)
    }

    // ------------------------------------------------------------------
    // G04: tooling, coding tasks and approvals
    // ------------------------------------------------------------------

    pub fn tooling(&self) -> &crate::tooling::Tooling {
        &self.tooling
    }

    /// Tool schemas advertised to the model in this runtime profile.
    pub fn tool_schemas(&self) -> Vec<wind_contracts::dto::ToolSchema> {
        self.tooling.tool_schemas()
    }

    /// Resolve the immutable execution scope for a workspace root.
    pub fn resolve_workspace_context(
        &self,
        root: &Path,
    ) -> Result<wind_workspace::ResolvedWorkspaceContext, AppError> {
        let resolved = self.ensure_workspace(root)?;
        let capabilities = self.tooling.config.capabilities.iter().cloned();
        wind_workspace::authority::resolve_context(
            &resolved,
            wind_workspace::WorkspaceContextOptions::default().with_capabilities(capabilities),
            1,
        )
        .map_err(|error| AppError::Internal(error.to_string()))
    }

    /// Run a coding task: durable turn + coding loop (model → tool → model)
    /// with deterministic verification.
    #[allow(clippy::too_many_arguments)]
    pub fn coding_task(
        &self,
        session_id: &SessionId,
        text: &str,
        workspace_root: &Path,
        verify_command: Option<(String, Vec<String>)>,
        idempotency_key: Option<&str>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<CodingTaskOutcome, AppError> {
        let workspace = self.resolve_workspace_context(workspace_root)?;
        let payload = map([
            ("session_id", json!(session_id.as_str())),
            ("input", json!({"kind": "text", "text": text})),
        ]);
        let envelope = self.build_command(CommandKind::TurnSubmit, payload, idempotency_key)?;
        let receipt = self.execute(&envelope)?;
        let turn_raw = receipt
            .result
            .as_ref()
            .and_then(|value| value.get("turn_id"))
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                AppError::Internal("turn.submit receipt is missing turn_id".to_string())
            })?;
        let turn_id =
            TurnId::new(turn_raw).map_err(|error| AppError::Internal(error.to_string()))?;
        let plan = verify_command.map(|(executable, args)| {
            wind_agent_runtime::command_plan(
                format!("ver_{turn_raw}"),
                session_id.clone(),
                turn_id.clone(),
                (&executable, args.iter().map(String::as_str).collect()),
            )
        });
        let report = self.tooling.coding.run(
            &turn_id,
            session_id,
            &crate::agent_workspace::AgentWorkspace::new(workspace.clone()),
            &self.correlation_id,
            consumer,
            cancel,
            plan.as_ref(),
        )?;
        Ok(CodingTaskOutcome {
            receipt,
            turn_id,
            report,
            workspace,
        })
    }

    /// Resume a coding turn that paused for approval: execute the approved
    /// operation, persist its result and continue the loop.
    #[allow(clippy::too_many_arguments)]
    pub fn resume_coding(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        operation_id: &wind_domain::OperationId,
        workspace_root: &Path,
        verify_command: Option<(String, Vec<String>)>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<wind_agent_runtime::CodingReport, AppError> {
        let workspace = self.resolve_workspace_context(workspace_root)?;
        let result = self
            .tooling
            .resume_operation(operation_id, &workspace, cancel)?;
        let provider_call_id = self
            .model
            .agent()
            .provider_call_id_for(turn_id, result.tool_call_id.as_str())?
            .unwrap_or_else(|| result.tool_call_id.as_str().to_string());
        self.model.agent().append_tool_result_message(
            turn_id,
            &provider_call_id,
            json!({
                "tool_call_id": result.tool_call_id.as_str(),
                "result": serde_json::to_value(&result).unwrap_or(serde_json::Value::Null),
            }),
        )?;
        let plan = verify_command.map(|(executable, args)| {
            wind_agent_runtime::command_plan(
                format!("ver_{}", turn_id.as_str()),
                session_id.clone(),
                turn_id.clone(),
                (&executable, args.iter().map(String::as_str).collect()),
            )
        });
        Ok(self.tooling.coding.run(
            turn_id,
            session_id,
            &crate::agent_workspace::AgentWorkspace::new(workspace.clone()),
            &self.correlation_id,
            consumer,
            cancel,
            plan.as_ref(),
        )?)
    }

    pub fn pending_approvals(&self) -> Result<Vec<wind_approval::ApprovalRequestRow>, AppError> {
        self.tooling.pending_approvals()
    }

    pub fn decide_approval(
        &self,
        approval_id: &str,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<wind_approval::ApprovalDecisionRow, AppError> {
        self.tooling
            .decide_approval(approval_id, &self.principal_id, approved, reason)
    }

    pub fn usage_totals(&self, session_id: Option<&SessionId>) -> Result<UsageTotals, AppError> {
        let session = session_id.cloned();
        Ok(self.storage.read(move |conn| match &session {
            Some(session) => ModelUsageRepository.totals_for_session(conn, session),
            None => ModelUsageRepository.totals(conn),
        })?)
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
            .field("provider_instances", &self.providers.instances.len())
            .field("interrupted_requests", &self.interrupted_requests)
            .field("recovery", &self.recovery)
            .finish_non_exhaustive()
    }
}

/// Durable tool-ledger summary for recovery presentation.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ToolLedgerSummary {
    pub completed_operations: u64,
    pub failed_operations: u64,
    pub denied_operations: u64,
    pub unknown_operations: u64,
    pub waiting_approval: u64,
    pub pending_approvals: u64,
    pub latest_verification_state: Option<String>,
}

/// Result of one chat turn.
#[derive(Debug, Clone)]
pub struct ChatOutcome {
    pub receipt: CommandReceipt,
    pub report: TurnRunReport,
}

/// Result of one coding task run.
#[derive(Debug, Clone)]
pub struct CodingTaskOutcome {
    pub receipt: CommandReceipt,
    pub turn_id: TurnId,
    pub report: wind_agent_runtime::CodingReport,
    pub workspace: wind_workspace::ResolvedWorkspaceContext,
}

/// Cancellation outcome: either signalled to an in-process runner (which owns
/// the terminal persistence) or durably executed as a command.
#[derive(Debug, Clone)]
pub enum CancelTurnOutcome {
    Requested { turn_id: TurnId },
    Durable { receipt: CommandReceipt },
}

fn map<const N: usize>(entries: [(&str, serde_json::Value); N]) -> Map<String, serde_json::Value> {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    map
}
