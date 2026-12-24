//! Checkpoint list and diff operations called by both protocol v3 and API v4.

use std::sync::Arc;

use windagent_session_api::{CheckpointDiffFile, CheckpointSummary, RewindScope};
use windagent_types::{ErrorCode, SafeU64, SessionId, WorkspaceId};
use windagent_workspace::Workspace;

use super::CheckpointError;
use crate::base::Base;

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
    checkpoints: &Arc<super::CheckpointManager>,
    workspace: &Arc<Workspace>,
    limit: Option<usize>,
) -> Result<Vec<CheckpointSummary>, ErrorCode> {
    checkpoints
        .list(workspace.id(), limit)
        .await
        .map_err(CheckpointError::into_error_code)
}

pub(crate) async fn diff(
    checkpoints: &Arc<super::CheckpointManager>,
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
