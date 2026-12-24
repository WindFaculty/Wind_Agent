//! `checkpoint.*`: turn checkpoints and rewinding files or the conversation.

use windagent_api_v4::ns::change::{
    Checkpoint, CheckpointBaseline, CheckpointDiff, CheckpointDiffParams, CheckpointDiffResult,
    CheckpointList, CheckpointListParams, CheckpointListResult, CheckpointRestore,
    CheckpointRestoreParams, CheckpointRestoreResult,
};
use windagent_api_v4::ns::session::{FileChange, FileChangeKind, RewindScope};
use windagent_api_v4::value::CheckpointId;
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};
use windagent_host_base::checkpoints as ops;

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<CheckpointList, _, _>(
        |bridge, params| async move { list(&bridge, params).await },
    );
    router.handle::<CheckpointDiff, _, _>(
        |bridge, params| async move { diff(&bridge, params).await },
    );
    router.handle::<CheckpointRestore, _, _>(|bridge, params| async move {
        restore(&bridge, params).await
    });
}

async fn list(bridge: &Bridge, params: CheckpointListParams) -> Result<CheckpointListResult> {
    let workspace_id = windagent_types::WorkspaceId::from(params.workspace_id.0);
    bridge.state.wait_journals().await;
    let workspace = bridge
        .state
        .ensure_workspace(&workspace_id)
        .await
        .map_err(error::from_code)?;
    let checkpoints = ops::list(&bridge.state.checkpoints, &workspace.workspace, None)
        .await
        .map_err(error::from_code)?;
    Ok(CheckpointListResult {
        items: checkpoints
            .into_iter()
            .map(|checkpoint| Checkpoint {
                checkpoint_id: CheckpointId::from(checkpoint.checkpoint_id),
                session_id: checkpoint.session_id.as_str().into(),
                turn_id: checkpoint.turn_id.as_str().into(),
                kind: convert::checkpoint_kind(checkpoint.kind),
                created_ms: convert::num(checkpoint.created_ms),
                files_changed: u32::try_from(checkpoint.files_changed.get()).unwrap_or(u32::MAX),
                ignored_skipped: u32::try_from(checkpoint.ignored_skipped.get())
                    .unwrap_or(u32::MAX),
            })
            .collect(),
    })
}

async fn diff(bridge: &Bridge, params: CheckpointDiffParams) -> Result<CheckpointDiffResult> {
    let against = match params.against {
        None => None,
        Some(CheckpointBaseline::WorkingTree) => Some("working_tree".to_owned()),
        Some(CheckpointBaseline::Checkpoint { checkpoint_id }) => Some(checkpoint_id.0),
    };
    let workspace_id = windagent_types::WorkspaceId::from(params.workspace_id.0);
    bridge.state.wait_journals().await;
    let workspace = bridge
        .state
        .ensure_workspace(&workspace_id)
        .await
        .map_err(error::from_code)?;
    let files = ops::diff(
        &bridge.state.checkpoints,
        bridge.state.models().base().as_ref(),
        &workspace.workspace,
        &params.checkpoint_id.0,
        against.as_deref(),
    )
    .await
    .map_err(error::from_code)?;
    Ok(CheckpointDiffResult {
        files: files
            .into_iter()
            .map(|file| FileChange {
                path: file.path,
                kind: match file.status {
                    windagent_session_api::CheckpointFileStatus::Added => FileChangeKind::Created,
                    windagent_session_api::CheckpointFileStatus::Modified => {
                        FileChangeKind::Modified
                    }
                    windagent_session_api::CheckpointFileStatus::Deleted => FileChangeKind::Deleted,
                },
                old_path: None,
                added_lines: convert::num(file.added),
                removed_lines: convert::num(file.removed),
            })
            .collect(),
    })
}

async fn restore(
    bridge: &Bridge,
    params: CheckpointRestoreParams,
) -> Result<CheckpointRestoreResult> {
    if params.files.is_some() && params.scope != RewindScope::Files {
        return Err(error::invalid(
            "files",
            "Chỉ dùng files khi scope là files.",
        ));
    }
    if params.scope != RewindScope::Files && params.session_id.is_none() {
        return Err(error::invalid(
            "session_id",
            "Cần session_id khi khôi phục hội thoại.",
        ));
    }
    let workspace_id = windagent_types::WorkspaceId::from(params.workspace_id.0);
    bridge.state.wait_journals().await;
    let outcome = windagent_host_sessions::sessions::checkpoint_ops::restore(
        &bridge.state,
        ops::RestoreInput {
            workspace_id,
            checkpoint_id: params.checkpoint_id.0,
            scope: convert::domain_rewind_scope(params.scope),
            session_id: params
                .session_id
                .map(|id| windagent_types::SessionId::from(id.0)),
            files: params.files,
        },
    )
    .await
    .map_err(error::from_code)?;
    bridge.settled().await;
    Ok(CheckpointRestoreResult {
        rescue_checkpoint_id: CheckpointId::from(outcome.rescue_checkpoint_id),
        cutoff_seq: outcome.cutoff_seq.map(convert::num),
    })
}
