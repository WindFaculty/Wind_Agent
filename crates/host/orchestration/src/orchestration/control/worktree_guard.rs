//! Guard for resuming a paused worktree worker: the run's recorded workspace
//! comes from the coordinator session row in the DB, and the worker's own
//! checkout must still exist, belong to that workspace and be its git worktree.

use std::path::{Path, PathBuf};

use windagent_orchestration_api::OrchDispatch;
use windagent_scm_api::WorktreeState;
use windagent_types::{ErrorCode, SessionId, WorkspaceId};

use super::super::lifecycle::LifecycleError;
use windagent_host_base::base::Base;

/// Workspace the run's coordinator session is recorded in: the workspace id
/// worker sessions of the run log as their owner (durable index row).
pub(super) async fn coordinator_workspace_id(
    state: &Base,
    coordinator_session_id: &SessionId,
) -> Result<WorkspaceId, LifecycleError> {
    let id = coordinator_session_id.clone();
    let row = state
        .index
        .reader(move |reader| reader.session(&id))
        .await
        .map_err(|code| LifecycleError {
            code: Box::new(code),
            message: format!("coordinator session {coordinator_session_id} lookup failed"),
        })?
        .ok_or_else(|| {
            LifecycleError::lifecycle_conflict(format!(
                "coordinator session {coordinator_session_id} is not indexed"
            ))
        })?;
    Ok(row.workspace_id)
}

/// Checks that the worker's own worktree checkout still exists and belongs to
/// its run's workspace before a paused worktree worker continues.
pub(super) fn validate_worktree_resume(
    state: &windagent_host_machines::vm::Machines,
    dispatch: &OrchDispatch,
    workspace_id: &WorkspaceId,
) -> Result<(), LifecycleError> {
    let worker_id = &dispatch.id;
    let Some(worktree_id) = dispatch.worker.worktree_id.clone() else {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} runs in a worktree without a recorded worktree id; cannot continue"
        )));
    };
    let Some(row) = state
        .work
        .runs()
        .get_worktree(&worktree_id)
        .map_err(|error| LifecycleError {
            code: Box::new(ErrorCode::Internal),
            message: format!("worktree registry lookup failed: {error}"),
        })?
    else {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worktree {worktree_id} of worker {worker_id} is not registered; cannot continue"
        )));
    };
    if !matches!(row.state, WorktreeState::Ready | WorktreeState::Leftover) {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worktree {worktree_id} of worker {worker_id} is {:?}; cannot continue",
            row.state
        )));
    }
    if row.workspace_id.as_ref() != Some(workspace_id) {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worktree {worktree_id} does not belong to the workspace of worker {worker_id}; cannot continue"
        )));
    }
    let path = PathBuf::from(&row.path);
    if !path.is_dir() {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worktree directory {} of worker {worker_id} no longer exists; cannot continue",
            path.display()
        )));
    }
    let expected = state
        .profile_root
        .root()
        .join("worktrees")
        .join(&worktree_id);
    let canonical = |candidate: &Path| {
        std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf())
    };
    if canonical(&path) != canonical(&expected) {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worktree directory {} is not the recorded worktree {worktree_id} of worker {worker_id}; cannot continue",
            path.display()
        )));
    }
    if !path.join(".git").exists() {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worktree directory {} of worker {worker_id} is not a git worktree; cannot continue",
            path.display()
        )));
    }
    Ok(())
}
