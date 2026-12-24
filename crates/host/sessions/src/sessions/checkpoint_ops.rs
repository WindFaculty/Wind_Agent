//! Restoring a checkpoint across files and a conversation. It belongs to the
//! sessions layer: it coordinates open workspaces, sessions and the checkpoint
//! manager.

use std::sync::Arc;

use windagent_session_api::{CheckpointKind, RewindScope};
use windagent_types::{ErrorCode, SafeU64};
use windagent_workspace_api::{ChangeSource, WorkspaceUpdate};

use super::{SessionActor, Sessions};
use windagent_checkpoint::CheckpointError;
use windagent_host_base::checkpoints::{RestoreInput, RestoreOutcome};

pub async fn restore(
    state: &Arc<Sessions>,
    input: RestoreInput,
) -> Result<RestoreOutcome, ErrorCode> {
    if input.files.is_some() && input.scope != RewindScope::Files {
        return Err(ErrorCode::InvalidParams);
    }
    if input.scope != RewindScope::Files && input.session_id.is_none() {
        return Err(ErrorCode::InvalidParams);
    }
    let workspace = state.ensure_workspace(&input.workspace_id).await?;
    let target_meta = state
        .checkpoints
        .get_meta(&input.workspace_id, &input.checkpoint_id)
        .await
        .map_err(CheckpointError::into_error_code)?;

    let session_actor = if let Some(session_id) = &input.session_id {
        let actor = state.ensure_session(session_id).await?;
        if actor.workspace_id != input.workspace_id {
            return Err(ErrorCode::InvalidParams);
        }
        if let Ok(Some(turn_id)) = actor.session.active_turn() {
            return Err(ErrorCode::WorkspaceBusy { turn_id });
        }
        Some(actor)
    } else {
        None
    };

    if let Some(turn_id) = workspace.busy_turn() {
        return Err(ErrorCode::WorkspaceBusy { turn_id });
    }

    let rescue_actor = session_actor
        .clone()
        .or_else(|| state.session(&target_meta.session_id));
    let rescue_session_id = rescue_actor
        .as_ref()
        .map(|actor| actor.session.id().clone())
        .unwrap_or_else(|| target_meta.session_id.clone());
    let rescue_seq = rescue_actor
        .as_ref()
        .map(|actor| actor.session.current_seq())
        .unwrap_or(target_meta.seq);

    let max_untracked_bytes = state
        .settings_snapshot()
        .checkpoints
        .unwrap_or_default()
        .max_untracked_bytes
        .get();
    let restore_files_to_disk = matches!(input.scope, RewindScope::Files | RewindScope::Both);

    let outcome = state
        .checkpoints
        .restore_files(
            &workspace.workspace,
            &input.checkpoint_id,
            &rescue_session_id,
            rescue_seq,
            input.files.as_deref(),
            restore_files_to_disk,
            max_untracked_bytes,
        )
        .await
        .map_err(CheckpointError::into_error_code)?;

    if !outcome.restored_paths.is_empty() {
        workspace
            .emit(WorkspaceUpdate::FilesChanged {
                paths: outcome.restored_paths.clone(),
                source: ChangeSource::Revert,
            })
            .await;
        let loaded_sessions: Vec<Arc<SessionActor>> = state
            .sessions
            .read()
            .map(|sessions| {
                sessions
                    .values()
                    .filter(|actor| actor.workspace_id == input.workspace_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for actor in loaded_sessions {
            actor
                .session
                .forget_versions(outcome.restored_paths.iter().map(String::as_str));
        }
    }

    if let Some(actor) = &rescue_actor {
        let _ = actor
            .session
            .emit_checkpoint_created(
                outcome.rescue.checkpoint_id.clone(),
                outcome.rescue.turn_id.clone(),
                CheckpointKind::Rescue,
                outcome.rescue.files_changed,
            )
            .await;
    }

    let cutoff_seq = if matches!(input.scope, RewindScope::Conversation | RewindScope::Both) {
        let actor = session_actor.ok_or(ErrorCode::InvalidParams)?;
        let cutoff = target_meta.seq;
        actor
            .session
            .record_rewound(
                &input.checkpoint_id,
                input.scope,
                Some(cutoff),
                Some(&outcome.rescue.checkpoint_id),
            )
            .await
            .map_err(|error| error.code())?;
        actor.index_now().await;
        Some(SafeU64::saturating(cutoff))
    } else {
        None
    };

    Ok(RestoreOutcome {
        rescue_checkpoint_id: outcome.rescue.checkpoint_id,
        cutoff_seq,
    })
}
