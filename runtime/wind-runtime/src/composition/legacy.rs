//! Transitional legacy handle (P12 → P13).
//!
//! Before P12 the composition root exposed a wide handle API. The facades are
//! now the public surface; these delegating methods exist only so the G02–G04
//! regression suites keep running unchanged through the compatibility bridge.
//! P13 removes this module together with `wind-app` and the bridge crates.
//!
//! New code must use [`crate::WindRuntime`]'s `agents`, `sessions`, `models`,
//! `tools` and `artifacts` facades.

use crate::bootstrap::error::AppError;
use crate::composition::tooling::Tooling;
use crate::facade::{CancelTurnOutcome, ChatOutcome, CodingTaskOutcome, ToolLedgerSummary};
use crate::WindRuntime;
use serde_json::Map;
use std::path::Path;
use std::sync::Arc;
use wind_agent_runtime::{CodingReport, GatewayConsumer, TurnRunReport};
use wind_artifacts::{ArtifactInspection, ArtifactView, OrphanScanReport};
use wind_domain::{ArtifactId, OperationId, SessionId, TurnId};
use wind_event_runtime::EventBus;
use wind_model::application::{GatewayMetrics, ModelGatewayService};
use wind_model::catalog::StaticModelCatalog;
use wind_model::domain::{CancelToken, ToolSchema};
use wind_protocol::{CommandEnvelope, CommandKind, CommandReceipt, EventEnvelope};
use wind_session::{ProjectionReport, SessionSummary, SessionView, SnapshotReport, TurnFixture};
use wind_storage::backup::{BackupInspection, BackupReport, RestoreReport};
use wind_storage::{ModelToolCallRow, Storage, TurnMessageRow, UsageTotals};
use wind_workspace::ResolvedWorkspace;

impl WindRuntime {
    /// Transitional: direct storage handle. Prefer the artifacts/sessions
    /// facades; repository access from clients is forbidden (P12).
    pub fn storage(&self) -> &Arc<Storage> {
        &self.core.storage
    }

    /// Transitional: in-process event bus handle.
    pub fn bus(&self) -> &Arc<EventBus> {
        &self.core.bus
    }

    pub fn ensure_workspace(&self, root: &Path) -> Result<ResolvedWorkspace, AppError> {
        self.core.ensure_workspace(root)
    }

    pub fn build_command(
        &self,
        kind: CommandKind,
        payload: Map<String, serde_json::Value>,
        idempotency_key: Option<&str>,
    ) -> Result<CommandEnvelope, AppError> {
        self.core
            .commands
            .build_command(kind, payload, idempotency_key)
    }

    pub fn execute(&self, envelope: &CommandEnvelope) -> Result<CommandReceipt, AppError> {
        self.core.commands.execute(envelope)
    }

    pub fn session_show(&self, session_id: &SessionId) -> Result<SessionView, AppError> {
        self.sessions.show(session_id)
    }

    pub fn session_list(&self, include_archived: bool) -> Result<Vec<SessionSummary>, AppError> {
        self.sessions.list(include_archived)
    }

    pub fn session_history(
        &self,
        session_id: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventEnvelope>, AppError> {
        self.sessions.history(session_id, after_sequence, limit)
    }

    pub fn providers_config(&self) -> &wind_config::ProviderConfig {
        self.models.providers_config()
    }

    pub fn model_catalog(&self) -> &Arc<StaticModelCatalog> {
        self.models.catalog()
    }

    pub fn gateway(&self) -> &Arc<ModelGatewayService> {
        self.core.model.gateway()
    }

    pub fn gateway_metrics(&self) -> Arc<GatewayMetrics> {
        self.core.model.gateway().metrics()
    }

    pub fn selected_model(&self) -> Option<&str> {
        self.models.selected_model()
    }

    pub fn chat(
        &self,
        session_id: &SessionId,
        text: &str,
        idempotency_key: Option<&str>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<ChatOutcome, AppError> {
        self.agents
            .chat(session_id, text, idempotency_key, consumer, cancel)
    }

    pub fn run_turn(
        &self,
        turn_id: &TurnId,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<TurnRunReport, AppError> {
        self.agents.run_turn(turn_id, consumer, cancel)
    }

    pub fn cancel_turn(
        &self,
        turn_id: &TurnId,
        reason: Option<&str>,
    ) -> Result<CancelTurnOutcome, AppError> {
        self.agents.cancel_turn(turn_id, reason)
    }

    pub fn session_messages(
        &self,
        session_id: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessageRow>, AppError> {
        self.agents.session_messages(session_id, limit)
    }

    pub fn turn_tool_calls(&self, turn_id: &TurnId) -> Result<Vec<ModelToolCallRow>, AppError> {
        self.agents.turn_tool_calls(turn_id)
    }

    pub fn session_tool_summary(
        &self,
        session_id: &SessionId,
    ) -> Result<ToolLedgerSummary, AppError> {
        self.tools.session_tool_summary(session_id)
    }

    pub fn tooling(&self) -> &Tooling {
        &self.core.tooling
    }

    pub fn tool_schemas(&self) -> Vec<ToolSchema> {
        self.tools.schemas()
    }

    pub fn resolve_workspace_context(
        &self,
        root: &Path,
    ) -> Result<wind_workspace::ResolvedWorkspaceContext, AppError> {
        self.core.resolve_workspace_context(root)
    }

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
        self.agents.coding_task(
            session_id,
            text,
            workspace_root,
            verify_command,
            idempotency_key,
            consumer,
            cancel,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resume_coding(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        operation_id: &OperationId,
        workspace_root: &Path,
        verify_command: Option<(String, Vec<String>)>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<CodingReport, AppError> {
        self.agents.resume_coding(
            session_id,
            turn_id,
            operation_id,
            workspace_root,
            verify_command,
            consumer,
            cancel,
        )
    }

    pub fn pending_approvals(&self) -> Result<Vec<wind_security::ApprovalRequestRow>, AppError> {
        self.tools.pending_approvals()
    }

    pub fn decide_approval(
        &self,
        approval_id: &str,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<wind_security::ApprovalDecisionRow, AppError> {
        self.tools.decide_approval(approval_id, approved, reason)
    }

    pub fn usage_totals(&self, session_id: Option<&SessionId>) -> Result<UsageTotals, AppError> {
        self.models.usage_totals(session_id)
    }

    pub fn seed_turn_fixture(&self, session_id: &SessionId) -> Result<TurnFixture, AppError> {
        self.sessions.seed_turn_fixture(session_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn artifact_put(
        &self,
        session_id: &SessionId,
        turn_id: Option<TurnId>,
        kind: &str,
        mime_type: Option<&str>,
        provenance: Option<&str>,
        bytes: Vec<u8>,
    ) -> Result<ArtifactView, AppError> {
        self.artifacts
            .put(session_id, turn_id, kind, mime_type, provenance, bytes)
    }

    pub fn artifact_inspect(
        &self,
        artifact_id: &ArtifactId,
    ) -> Result<ArtifactInspection, AppError> {
        self.artifacts.inspect(artifact_id)
    }

    pub fn scan_orphans(&self) -> Result<OrphanScanReport, AppError> {
        self.artifacts.scan_orphans()
    }

    pub fn snapshot_create(&self, session_id: &SessionId) -> Result<SnapshotReport, AppError> {
        self.sessions.snapshot_create(session_id)
    }

    pub fn projection(&self, session_id: &SessionId) -> Result<ProjectionReport, AppError> {
        self.sessions.projection(session_id)
    }

    pub fn backup_create(&self) -> Result<BackupReport, AppError> {
        self.artifacts.backup_create()
    }

    pub fn backup_inspect(&self, backup_dir: &Path) -> Result<BackupInspection, AppError> {
        self.artifacts.backup_inspect(backup_dir)
    }

    pub fn backup_restore(
        &self,
        backup_dir: &Path,
        target_runtime_root: &Path,
        overwrite: bool,
    ) -> Result<RestoreReport, AppError> {
        self.artifacts
            .backup_restore(backup_dir, target_runtime_root, overwrite)
    }

    pub fn latest_backups(&self) -> Result<Vec<std::path::PathBuf>, AppError> {
        self.artifacts.latest_backups()
    }
}
