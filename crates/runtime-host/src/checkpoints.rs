//! Checkpoints of the workspaces: the hook a turn calls, and list, diff and
//! restore for both protocols.

use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::checkpoint::{CapturedCheckpoint, CheckpointService};
use windagent_checkpoint::{CheckpointError, CheckpointManager};
use windagent_session_api::{CheckpointDiffFile, CheckpointKind, CheckpointSummary, RewindScope};
use windagent_types::{ErrorCode, SafeU64, SessionId, TurnId, WorkspaceId};
use windagent_workspace::Workspace;

use crate::base::Base;

/// Bridges `Session` turn lifecycle hooks to [`CheckpointManager`].
pub struct HostCheckpointService {
    pub state: std::sync::Weak<Base>,
    pub manager: Arc<CheckpointManager>,
    pub workspace: Arc<Workspace>,
}

impl CheckpointService for HostCheckpointService {
    fn capture_turn_start<'a>(
        &'a self,
        session_id: &'a SessionId,
        turn_id: &'a TurnId,
        seq: u64,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<CapturedCheckpoint>, String>> {
        Box::pin(async move {
            let Some(state) = self.state.upgrade() else {
                return Ok(None);
            };
            let settings = state.settings_snapshot().checkpoints.unwrap_or_default();
            match self
                .manager
                .capture_cancellable(
                    &self.workspace,
                    session_id,
                    turn_id,
                    CheckpointKind::TurnStart,
                    seq,
                    &settings,
                    cancel,
                )
                .await
            {
                Ok(Some(meta)) => Ok(Some(CapturedCheckpoint {
                    checkpoint_id: meta.checkpoint_id,
                    files_changed: meta.files_changed,
                })),
                Ok(None) => Ok(None),
                Err(CheckpointError::GitUnavailable) => Ok(None),
                Err(error) => {
                    state.log.log(
                        "checkpoint_turn_start_failed",
                        json!({
                            "workspace_id": self.workspace.id().as_str(),
                            "turn_id": turn_id.as_str(),
                            "error": error.to_string(),
                        }),
                    );
                    Ok(None)
                }
            }
        })
    }

    fn capture_turn_end<'a>(
        &'a self,
        session_id: &'a SessionId,
        turn_id: &'a TurnId,
        seq: u64,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<CapturedCheckpoint>, String>> {
        Box::pin(async move {
            let Some(state) = self.state.upgrade() else {
                return Ok(None);
            };
            let settings = state.settings_snapshot().checkpoints.unwrap_or_default();
            match self
                .manager
                .capture_cancellable(
                    &self.workspace,
                    session_id,
                    turn_id,
                    CheckpointKind::TurnEnd,
                    seq,
                    &settings,
                    cancel,
                )
                .await
            {
                Ok(Some(meta)) => Ok(Some(CapturedCheckpoint {
                    checkpoint_id: meta.checkpoint_id,
                    files_changed: meta.files_changed,
                })),
                Ok(None) => Ok(None),
                Err(CheckpointError::GitUnavailable) => Ok(None),
                Err(error) => {
                    state.log.log(
                        "checkpoint_turn_end_failed",
                        json!({
                            "workspace_id": self.workspace.id().as_str(),
                            "turn_id": turn_id.as_str(),
                            "error": error.to_string(),
                        }),
                    );
                    Ok(None)
                }
            }
        })
    }
}

/// Input of `checkpoint/restore`.
pub(crate) struct RestoreInput {
    pub workspace_id: WorkspaceId,
    pub checkpoint_id: String,
    pub scope: RewindScope,
    pub session_id: Option<SessionId>,
    pub files: Option<Vec<String>>,
}

/// Outcome of a checkpoint restore.
pub(crate) struct RestoreOutcome {
    pub rescue_checkpoint_id: String,
    pub cutoff_seq: Option<SafeU64>,
}

pub(crate) async fn list(
    checkpoints: &Arc<CheckpointManager>,
    workspace: &Arc<Workspace>,
    limit: Option<usize>,
) -> Result<Vec<CheckpointSummary>, ErrorCode> {
    checkpoints
        .list(workspace.id(), limit)
        .await
        .map_err(CheckpointError::into_error_code)
}

pub(crate) async fn diff(
    checkpoints: &Arc<CheckpointManager>,
    base: &Base,
    workspace: &Arc<Workspace>,
    checkpoint_id: &str,
    against: Option<&str>,
) -> Result<Vec<CheckpointDiffFile>, ErrorCode> {
    let max_untracked_bytes = base
        .settings_snapshot()
        .checkpoints
        .unwrap_or_default()
        .max_untracked_bytes
        .get();
    checkpoints
        .diff(workspace, checkpoint_id, against, max_untracked_bytes)
        .await
        .map_err(CheckpointError::into_error_code)
}
