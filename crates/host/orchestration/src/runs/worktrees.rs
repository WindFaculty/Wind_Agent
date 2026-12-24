//! Throwing away the worktree of a run or a worker.

use std::path::{Path, PathBuf};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_clock::now_ms;
use windagent_scm_api::WorktreeState;
use windagent_types::WorkspaceId;

use windagent_run::RunRow;

pub fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Discards one registry worktree: git removal, directory deletion, and the
/// registry row moves to `discarded` (DES-G5-307 deliberate path).
pub async fn discard_worktree_by_id(
    state: &windagent_host_machines::vm::Machines,
    worktree_id: &str,
) -> Result<(), String> {
    let Some(row) = state
        .work
        .runs()
        .get_worktree(worktree_id)
        .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    let path = PathBuf::from(&row.path);
    let root = state.profile_root.root().join("worktrees");
    if path.parent() != Some(root.as_path())
        || path.file_name().and_then(|name| name.to_str()) != Some(worktree_id)
    {
        return Err("Đường dẫn worktree không khớp registry.".to_string());
    }

    if std::fs::symlink_metadata(&path).is_ok_and(|metadata| is_reparse_point(&metadata)) {
        let error = "Từ chối xóa worktree qua reparse point.".to_string();
        state
            .work
            .runs()
            .update_worktree_state(worktree_id, WorktreeState::Leftover, None, Some(now_ms()))
            .map_err(|error| error.to_string())?;
        state.log.log(
            "background_worktree_discard_failed",
            json!({"worktree_id": worktree_id, "error": error}),
        );
        return Err(error);
    }
    let worktree_ws_id = state
        .registry
        .open(&path)
        .map(|workspace| workspace.id().clone())
        .unwrap_or_else(|_| WorkspaceId::new(worktree_id.to_string()));
    let removed =
        windagent_host_sessions::subagents::remove_worktree(state, &path, &worktree_ws_id).await;
    let remaining = match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Ok(_) => Some(
            removed
                .err()
                .unwrap_or_else(|| "Thư mục worktree vẫn tồn tại.".to_string()),
        ),
        Err(error) => Some(error.to_string()),
    };
    if let Some(error) = remaining {
        state
            .work
            .runs()
            .update_worktree_state(worktree_id, WorktreeState::Leftover, None, Some(now_ms()))
            .map_err(|error| error.to_string())?;
        state.log.log(
            "background_worktree_discard_failed",
            json!({
                "worktree_id": worktree_id,
                "run_id": row.run_id,
                "error": error,
            }),
        );
        return Err(error);
    }
    if let Some(ws_id) = &row.workspace_id
        && let Some(record) = state.record(ws_id)
    {
        let _worktree_lock =
            windagent_scm::repo::lock_worktree_repo(&state.git, Path::new(&record.root)).await;
        let _ = windagent_scm::repo::run_git(
            Path::new(&record.root),
            &["worktree", "prune"],
            CancellationToken::new(),
        )
        .await;
    }
    state
        .work
        .runs()
        .update_worktree_state(worktree_id, WorktreeState::Discarded, None, Some(now_ms()))
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Discards the worktree owned by a run row, if any (retry/decide paths).
pub async fn discard_run_worktree(
    state: &windagent_host_machines::vm::Machines,
    run: &RunRow,
) -> Result<(), String> {
    match &run.worktree_id {
        Some(worktree_id) => discard_worktree_by_id(state, worktree_id).await,
        None => Ok(()),
    }
}
