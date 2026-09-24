//! Session facade: workspace resolution, lifecycle commands, history,
//! snapshots and projections.
//!
//! The facade builds canonical commands for the local principal; validity of
//! every transition stays with `capabilities/agent/session` (and `capabilities/agent` for turns).

use crate::bootstrap::error::AppError;
use crate::composition::core_modules::{map, session_payload, RuntimeCore};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wind_kernel::{SessionId, WorkspaceId};
use wind_protocol::{CommandKind, CommandReceipt, EventEnvelope};
use wind_session::{ProjectionReport, SessionSummary, SessionView, SnapshotReport, TurnFixture};
use wind_workspace::ResolvedWorkspace;

/// Runtime facade for durable session work.
pub struct SessionFacade {
    core: Arc<RuntimeCore>,
}

impl SessionFacade {
    pub(crate) fn new(core: Arc<RuntimeCore>) -> Self {
        Self { core }
    }

    /// Register or resolve the workspace for a canonical root path.
    pub fn ensure_workspace(&self, root: &Path) -> Result<ResolvedWorkspace, AppError> {
        self.core.ensure_workspace(root)
    }

    /// `session.create` for an already-resolved workspace.
    pub fn create(
        &self,
        workspace_id: &WorkspaceId,
        mode: &str,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        let payload = map([
            ("workspace_id", json!(workspace_id.as_str())),
            ("mode", json!(mode)),
        ]);
        self.execute(CommandKind::SessionCreate, payload, idempotency_key)
    }

    /// `session.create` resolving the workspace from a canonical root path.
    pub fn create_for_workspace(
        &self,
        workspace_root: &Path,
        mode: &str,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        let resolved = self.ensure_workspace(workspace_root)?;
        self.create(&resolved.workspace_id, mode, idempotency_key)
    }

    /// CREATED -> ACTIVE.
    pub fn start(
        &self,
        session_id: &SessionId,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        self.lifecycle(CommandKind::SessionStart, session_id, idempotency_key)
    }

    /// ACTIVE -> PAUSED (durable; restart keeps PAUSED).
    pub fn pause(
        &self,
        session_id: &SessionId,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        self.lifecycle(CommandKind::SessionPause, session_id, idempotency_key)
    }

    /// PAUSED -> ACTIVE.
    pub fn resume(
        &self,
        session_id: &SessionId,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        self.lifecycle(CommandKind::SessionResume, session_id, idempotency_key)
    }

    /// ACTIVE -> COMPLETED (requires no non-terminal turn).
    pub fn complete(
        &self,
        session_id: &SessionId,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        self.lifecycle(CommandKind::SessionComplete, session_id, idempotency_key)
    }

    /// ACTIVE/PAUSED -> CANCELLED (terminal).
    pub fn cancel(
        &self,
        session_id: &SessionId,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        self.lifecycle(CommandKind::SessionCancel, session_id, idempotency_key)
    }

    /// Fork into a new CREATED session with lineage; source is unchanged.
    pub fn fork(
        &self,
        session_id: &SessionId,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        self.lifecycle(CommandKind::SessionFork, session_id, idempotency_key)
    }

    /// Stamp archived_at (terminal or paused sessions); history is preserved.
    pub fn archive(
        &self,
        session_id: &SessionId,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        self.lifecycle(CommandKind::SessionArchive, session_id, idempotency_key)
    }

    pub fn show(&self, session_id: &SessionId) -> Result<SessionView, AppError> {
        Ok(self.core.sessions.show_session(session_id)?)
    }

    /// P02: resolve a session's workspace root from durable state only —
    /// session row -> workspace registry -> canonical root. A workspace that
    /// cannot be resolved is `WORKSPACE_UNRESOLVED`; there is no in-memory map
    /// and no host-root fallback, so a task executed after a restart can never
    /// silently run in another project.
    pub fn workspace_root(&self, session_id: &SessionId) -> Result<PathBuf, AppError> {
        let view = self.show(session_id)?;
        let resolved = self.core.resolve_workspace(&view.workspace_id)?;
        Ok(PathBuf::from(resolved.canonical_root))
    }

    pub fn list(&self, include_archived: bool) -> Result<Vec<SessionSummary>, AppError> {
        Ok(self
            .core
            .sessions
            .list_sessions(&self.core.principal_id, include_archived)?)
    }

    pub fn history(
        &self,
        session_id: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventEnvelope>, AppError> {
        Ok(self
            .core
            .sessions
            .history(session_id, after_sequence, limit)?)
    }

    pub fn snapshot_create(&self, session_id: &SessionId) -> Result<SnapshotReport, AppError> {
        Ok(self.core.snapshots.create_snapshot(session_id)?)
    }

    pub fn projection(&self, session_id: &SessionId) -> Result<ProjectionReport, AppError> {
        Ok(self.core.snapshots.projection(session_id)?)
    }

    /// Create a turn/task/agent durable fixture (maintainer/demo tooling).
    pub fn seed_turn_fixture(&self, session_id: &SessionId) -> Result<TurnFixture, AppError> {
        let session = session_id.clone();
        if self.core.sessions.show_session(&session).is_err() {
            return Err(AppError::Storage(
                wind_platform::database::StorageError::NotFound {
                    kind: "session",
                    id: session.to_string(),
                },
            ));
        }
        let correlation = self.core.correlation_id.clone();
        let sessions = self.core.sessions.clone();
        let fixture = self.core.storage.commit(move |tx| {
            sessions
                .seed_turn_fixture(tx, &session, &correlation)
                .map_err(|error| error.into_storage_error())
        })?;
        self.core.bus.publish(&fixture.events);
        Ok(fixture)
    }

    fn lifecycle(
        &self,
        kind: CommandKind,
        session_id: &SessionId,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        self.execute(kind, session_payload(session_id), idempotency_key)
    }

    fn execute(
        &self,
        kind: CommandKind,
        payload: serde_json::Map<String, serde_json::Value>,
        idempotency_key: Option<&str>,
    ) -> Result<CommandReceipt, AppError> {
        let envelope = self
            .core
            .commands
            .build_command(kind, payload, idempotency_key)?;
        self.core.commands.execute(&envelope)
    }
}
