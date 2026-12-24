//! Workspace operations shared by protocol v3 handlers and API v4.

use std::sync::Arc;

use windagent_agent_api::wire::WireCode as _;
use windagent_disk::ensure_workspace_gitignore;
use windagent_policy_api::SandboxMode;
use windagent_session_store::index::WorkspaceInfo;
use windagent_types::{ErrorCode, SafeU64, WorkspaceId};
use windagent_workspace_api::{StorageMode, WorkspaceSummary, WriteGrant};

use crate::base::Base;
use crate::base::settings::WorkspaceRecord;
use crate::sessions::{Sessions, WorkspaceActor};

/// Result of opening a workspace.
pub(crate) struct OpenedWorkspace {
    pub workspace_id: WorkspaceId,
    pub root: String,
    pub name: String,
    pub storage_mode: StorageMode,
    /// True when the workspace was not in the registry before this open.
    pub created: bool,
}

/// Result of revoking write access.
pub(crate) struct RevokedWrite {
    pub workspace_id: WorkspaceId,
    pub active_runs: SafeU64,
}

pub(crate) fn write_grant(base: &Base, root: &str) -> WriteGrant {
    let mode = base
        .settings_snapshot()
        .sandbox
        .map_or(SandboxMode::Restricted, |sandbox| sandbox.mode);
    match mode {
        SandboxMode::Restricted => {
            if windagent_platform::sandbox::is_workspace_write_revoked(
                base.profile_root.root(),
                std::path::Path::new(root),
            )
            // Unknown state is shown as revoked: run_command refuses then.
            .unwrap_or(true)
            {
                WriteGrant::Revoked
            } else {
                WriteGrant::Granted
            }
        }
        SandboxMode::JobOnly => WriteGrant::NotApplicable,
    }
}

pub(crate) fn list(state: &Arc<Sessions>) -> Vec<WorkspaceSummary> {
    let open: std::collections::HashSet<_> = state
        .workspaces
        .read()
        .map(|workspaces| workspaces.keys().cloned().collect())
        .unwrap_or_default();
    let mut records = state.records();
    records.sort_by_key(|record| std::cmp::Reverse(record.last_opened));
    records
        .into_iter()
        .map(|record| WorkspaceSummary {
            is_open: open.contains(&record.workspace_id),
            write_grant: write_grant(state.models().base().as_ref(), &record.root),
            workspace_id: record.workspace_id,
            root: record.root,
            name: record.name,
            storage_mode: record.storage_mode,
        })
        .collect()
}

pub(crate) async fn open(state: &Arc<Sessions>, path: &str) -> Result<OpenedWorkspace, ErrorCode> {
    let workspace = state
        .registry
        .open(path)
        .map_err(|error| error.error_code())?;
    let created = state.record(workspace.id()).is_none();
    if let Some(existing) = state.workspace(workspace.id()) {
        let storage_mode = existing.storage_mode();
        let root = existing
            .workspace
            .display_root()
            .to_string_lossy()
            .into_owned();
        let name = existing.workspace.name().to_string();
        let record = WorkspaceRecord {
            workspace_id: existing.workspace.id().clone(),
            root: root.clone(),
            name: name.clone(),
            storage_mode,
            last_opened: windagent_clock::now_ms(),
        };
        state
            .upsert_workspace_record(record)
            .await
            .map_err(|_| ErrorCode::Internal)?;
        return Ok(OpenedWorkspace {
            workspace_id: existing.workspace.id().clone(),
            root,
            name,
            storage_mode,
            created,
        });
    }
    let storage_mode = state
        .record(workspace.id())
        .map(|record| record.storage_mode)
        .unwrap_or(StorageMode::AppData);
    let actor = WorkspaceActor::open(Arc::clone(state), workspace, storage_mode).await?;
    let workspace_id = actor.workspace.id().clone();
    {
        let mut workspaces = state.workspaces.write().map_err(|_| ErrorCode::Internal)?;
        workspaces.insert(workspace_id.clone(), Arc::clone(&actor));
    }
    let root = actor
        .workspace
        .display_root()
        .to_string_lossy()
        .into_owned();
    let name = actor.workspace.name().to_string();
    let record = WorkspaceRecord {
        workspace_id: workspace_id.clone(),
        root: root.clone(),
        name: name.clone(),
        storage_mode,
        last_opened: windagent_clock::now_ms(),
    };
    state
        .upsert_workspace_record(record)
        .await
        .map_err(|_| ErrorCode::Internal)?;
    Ok(OpenedWorkspace {
        workspace_id,
        root,
        name,
        storage_mode,
        created,
    })
}

pub(crate) async fn close(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
) -> Result<(), ErrorCode> {
    let removed = state
        .workspaces
        .write()
        .map_err(|_| ErrorCode::Internal)?
        .remove(workspace_id);
    if removed.is_none() {
        return Err(ErrorCode::NotFound);
    }
    // Close open sessions belonging to this workspace so SessionEnd hooks run
    // before workspace processes are terminated (DES-G5-109, TASK-G5-007).
    let closing_sessions: Vec<Arc<crate::sessions::SessionActor>> = state
        .sessions
        .write()
        .map(|mut sessions| {
            let ids: Vec<_> = sessions
                .iter()
                .filter(|(_, actor)| &actor.workspace_id == workspace_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| sessions.remove(&id))
                .collect()
        })
        .unwrap_or_default();
    for actor in closing_sessions {
        actor.cancel_running().await;
        actor.close().await;
    }
    state.codegraph.close(workspace_id);
    state.lsp.close_workspace(workspace_id).await;
    state.supervisor.stop_workspace(workspace_id.as_str());
    let _ = state.registry.close(workspace_id);
    Ok(())
}

pub(crate) async fn set_storage(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
    mode: StorageMode,
) -> Result<(), ErrorCode> {
    let record = state.record(workspace_id).ok_or(ErrorCode::NotFound)?;
    state
        .set_storage_mode(workspace_id, mode)
        .map_err(|_| ErrorCode::Internal)?;
    if mode == StorageMode::Workspace
        && let Err(error) = ensure_workspace_gitignore(std::path::Path::new(&record.root))
    {
        state.log.log(
            "workspace_gitignore_failed",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
    if let Some(actor) = state.workspace(workspace_id) {
        actor.set_storage_mode(mode);
    }
    if let Some(access) = state.index.try_access().await {
        let _ = access.writer.upsert_workspace(WorkspaceInfo {
            id: record.workspace_id,
            root: record.root,
            name: record.name,
            storage_mode: mode,
            last_opened: record.last_opened,
        });
    }
    Ok(())
}

pub(crate) fn revoke_write(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
) -> Result<RevokedWrite, ErrorCode> {
    let (root, active_runs) = if let Some(actor) = state.workspace(workspace_id) {
        (
            actor.workspace.display_root().to_path_buf(),
            actor.workspace.active_command_runs(),
        )
    } else if let Some(record) = state.record(workspace_id) {
        (std::path::PathBuf::from(record.root), 0)
    } else {
        return Err(ErrorCode::NotFound);
    };
    windagent_platform::sandbox::revoke_workspace_write(state.profile_root.root(), &root)
        .map_err(|_| ErrorCode::Internal)?;
    state.log.log(
        "workspace_revoke_write",
        serde_json::json!({
            "workspace_id": workspace_id.as_str(),
            "active_runs": active_runs,
        }),
    );
    Ok(RevokedWrite {
        workspace_id: workspace_id.clone(),
        active_runs: SafeU64::saturating(active_runs),
    })
}

pub(crate) fn grant_write(
    state: &Arc<Sessions>,
    workspace_id: &WorkspaceId,
) -> Result<(), ErrorCode> {
    let root = if let Some(actor) = state.workspace(workspace_id) {
        actor.workspace.display_root().to_path_buf()
    } else if let Some(record) = state.record(workspace_id) {
        std::path::PathBuf::from(record.root)
    } else {
        return Err(ErrorCode::NotFound);
    };
    windagent_platform::sandbox::grant_workspace_write(state.profile_root.root(), &root)
        .map_err(|_| ErrorCode::Internal)?;
    state.log.log(
        "workspace_grant_write",
        serde_json::json!({ "workspace_id": workspace_id.as_str() }),
    );
    Ok(())
}
