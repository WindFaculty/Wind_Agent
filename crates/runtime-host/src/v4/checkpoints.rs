//! `checkpoint.*`: turn checkpoints and rewinding files or the conversation.

use windagent_api_v4::ns::change::{
    Checkpoint, CheckpointBaseline, CheckpointDiff, CheckpointDiffParams, CheckpointDiffResult,
    CheckpointList, CheckpointListParams, CheckpointListResult, CheckpointRestore,
    CheckpointRestoreParams, CheckpointRestoreResult,
};
use windagent_api_v4::ns::session::{FileChange, FileChangeKind, RewindScope};
use windagent_api_v4::value::CheckpointId;
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};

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
    let result: v3::CheckpointListResult = bridge
        .v3(
            "checkpoint/list",
            &v3::CheckpointListParams {
                workspace_id: v3::WorkspaceId::from(params.workspace_id.0),
                limit: None,
            },
        )
        .await?;
    Ok(CheckpointListResult {
        items: result
            .checkpoints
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
    let result: v3::CheckpointDiffResult = bridge
        .v3(
            "checkpoint/diff",
            &v3::CheckpointDiffParams {
                workspace_id: v3::WorkspaceId::from(params.workspace_id.0),
                checkpoint_id: params.checkpoint_id.0,
                against,
            },
        )
        .await?;
    Ok(CheckpointDiffResult {
        files: result
            .files
            .into_iter()
            .map(|file| FileChange {
                path: file.path,
                kind: match file.status {
                    v3::CheckpointFileStatus::Added => FileChangeKind::Created,
                    v3::CheckpointFileStatus::Modified => FileChangeKind::Modified,
                    v3::CheckpointFileStatus::Deleted => FileChangeKind::Deleted,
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
    let result: v3::CheckpointRestoreResult = bridge
        .v3(
            "checkpoint/restore",
            &v3::CheckpointRestoreParams {
                workspace_id: v3::WorkspaceId::from(params.workspace_id.0),
                checkpoint_id: params.checkpoint_id.0,
                scope: convert::v3_rewind_scope(params.scope),
                session_id: params.session_id.map(|id| v3::SessionId::from(id.0)),
                files: params.files,
            },
        )
        .await?;
    bridge.settled().await;
    Ok(CheckpointRestoreResult {
        rescue_checkpoint_id: CheckpointId::from(result.rescue_checkpoint_id),
        cutoff_seq: result.cutoff_seq.map(convert::num),
    })
}
