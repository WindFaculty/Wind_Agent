//! `skills/*` RPC handlers (DES-G5-008, DES-G5-103, DES-G5-105, SEC-G5-005).

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use windagent_agent::skills::discover_skills;
use windagent_protocol::v3::{
    ErrorCode, RpcError, SKILLS_CONFIRM_INSTALL, SKILLS_INSTALL, SKILLS_LIST, SKILLS_REMOVE,
    SKILLS_SET_ENABLED, SKILLS_UPSERT, SkillSource, SkillStateEntry, SkillsChangedNotification,
    SkillsConfirmInstallParams, SkillsConfirmInstallResult, SkillsInstallParams, SkillsListParams,
    SkillsListResult, SkillsRemoveParams, SkillsRemoveResult, SkillsSetEnabledParams,
    SkillsSetEnabledResult, SkillsUpsertParams, SkillsUpsertResult, WorkspaceId,
};
use windagent_store::{AuditKind, AuditRecord};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;
use crate::state::HostState;

pub(crate) fn register(router: &mut Router) {
    router.register(SKILLS_LIST, "skills", |ctx, params| {
        Box::pin(skills_list(ctx, params))
    });
    router.register(SKILLS_INSTALL, "skills", |ctx, params| {
        Box::pin(skills_install(ctx, params))
    });
    router.register_detailed(SKILLS_CONFIRM_INSTALL, "skills", |ctx, params| {
        Box::pin(skills_confirm_install(ctx, params))
    });
    router.register(SKILLS_UPSERT, "skills", |ctx, params| {
        Box::pin(skills_upsert(ctx, params))
    });
    router.register(SKILLS_REMOVE, "skills", |ctx, params| {
        Box::pin(skills_remove(ctx, params))
    });
    router.register(SKILLS_SET_ENABLED, "skills", |ctx, params| {
        Box::pin(skills_set_enabled(ctx, params))
    });
}

async fn skills_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsListParams = parse(params)?;
    let state = ctx.state();
    let workspace_root = workspace_root_for(state, &params.workspace_id);
    if let Some(root) = &workspace_root
        && state
            .skills
            .check_workspace_changed(&params.workspace_id, root)
    {
        notify_skills_changed_for(state, std::slice::from_ref(&params.workspace_id)).await;
    }

    let settings = state.settings_snapshot();
    let discovery = discover_skills(
        workspace_root.as_deref(),
        Some(&params.workspace_id),
        &state.profile_root,
        settings.skills.as_ref(),
    );

    for shadowed in discovery.shadowed_entries() {
        let _ = state.audit.append(AuditRecord::new(
            AuditKind::Skill,
            json!({
                "action": "shadowed",
                "name": shadowed.name,
                "source": format!("{:?}", shadowed.source),
                "path": shadowed.path,
            }),
        ));
    }
    for invalid in &discovery.invalid {
        let _ = state.audit.append(AuditRecord::new(
            AuditKind::Skill,
            json!({
                "action": "invalid",
                "name": invalid.name,
                "source": format!("{:?}", invalid.source),
                "path": invalid.path,
                "error": invalid.error,
            }),
        ));
    }

    to_value(SkillsListResult {
        skills: discovery.to_summaries(),
    })
}

async fn skills_install(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsInstallParams = parse(params)?;
    let state = ctx.state();
    let preview = state.skills.install_preview(&params.source_url).await?;
    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Skill,
        json!({
            "action": "install_preview",
            "name": preview.name,
            "source_url": params.source_url,
            "file_count": preview.files.len(),
            "script_count": preview.files.iter().filter(|f| f.script).count(),
            "existing": preview.existing,
        }),
    ));
    to_value(preview)
}

async fn skills_confirm_install(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SkillsConfirmInstallParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let confirmed = match state
        .skills
        .confirm_install(&params.staging_id, params.replace)
    {
        Ok(confirmed) => confirmed,
        Err(ErrorCode::InvalidParams) => {
            if let Some(name) = state
                .skills
                .staged_skill_name(&params.staging_id)
                .filter(|name| state.skills.authored_skill_exists(name))
            {
                let mut rpc = RpcError::from_code(ErrorCode::InvalidParams);
                rpc.message = format!(
                    "Đã có skill tự viết cùng tên '{name}'; xóa nó bằng skills/remove trước khi cài."
                );
                return Err(rpc);
            }
            return Err(RpcError::from_code(ErrorCode::InvalidParams));
        }
        Err(error) => return Err(RpcError::from_code(error)),
    };

    // Enable the newly installed profile skill in HostSettings.skills.
    {
        let _guard = state.settings_lock.lock().await;
        let mut settings = state.settings_snapshot();
        let skills_settings = settings.skills.get_or_insert_with(Default::default);
        upsert_skill_state(
            &mut skills_settings.states,
            &confirmed.name,
            SkillSource::Profile,
            None,
            true,
        );
        crate::state::save_settings(&state.profile_root, &settings)
            .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
        if let Ok(mut slot) = state.settings.write() {
            *slot = settings.clone();
        }
        sync_session_skills(state, settings.skills.clone());
    }

    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Skill,
        json!({
            "action": "confirm_install",
            "name": confirmed.name,
            "source_url": confirmed.source_url,
            "replaced": confirmed.replaced,
        }),
    ));
    notify_all_workspaces_skills_changed(state).await;
    to_value(SkillsConfirmInstallResult {}).map_err(RpcError::from_code)
}

async fn skills_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsUpsertParams = parse(params)?;
    let state = ctx.state();
    state
        .skills
        .upsert_authored(&params.name, &params.description, &params.body)?;
    invalidate_all_session_skills(state);
    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Skill,
        json!({
            "action": "upsert",
            "name": params.name,
        }),
    ));
    notify_all_workspaces_skills_changed(state).await;
    to_value(SkillsUpsertResult {})
}

async fn skills_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsRemoveParams = parse(params)?;
    let state = ctx.state();
    let workspace_roots = all_known_workspace_roots(state);
    // A bundled-only skill cannot be removed via RPC (it is not on disk);
    // `NotFound` from the profile store becomes `InvalidParams` for it. A
    // profile skill shadowing a bundled one is removed normally.
    match state
        .skills
        .remove_profile_skill(&params.name, &workspace_roots)
    {
        Ok(()) => {}
        Err(ErrorCode::NotFound)
            if windagent_agent::bundled_skills::bundled_skill_markdown(&params.name).is_some() =>
        {
            return Err(ErrorCode::InvalidParams);
        }
        Err(error) => return Err(error),
    }

    {
        let _guard = state.settings_lock.lock().await;
        let mut settings = state.settings_snapshot();
        if let Some(skills_settings) = settings.skills.as_mut() {
            let before = skills_settings.states.len();
            skills_settings.states.retain(|entry| {
                !(entry.name == params.name && entry.source == SkillSource::Profile)
            });
            if skills_settings.states.len() != before {
                crate::state::save_settings(&state.profile_root, &settings)
                    .map_err(|_| ErrorCode::Internal)?;
                if let Ok(mut slot) = state.settings.write() {
                    *slot = settings.clone();
                }
            }
        }
        sync_session_skills(state, settings.skills.clone());
    }

    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Skill,
        json!({
            "action": "remove",
            "name": params.name,
        }),
    ));
    notify_all_workspaces_skills_changed(state).await;
    to_value(SkillsRemoveResult {})
}

async fn skills_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsSetEnabledParams = parse(params)?;
    let state = ctx.state();
    let name = params.name.trim();
    if name.is_empty() {
        return Err(ErrorCode::InvalidParams);
    }

    let workspace_root = match params.source {
        SkillSource::WorkspaceAgents | SkillSource::WorkspaceClaude => {
            let ws_id = params
                .workspace_id
                .as_ref()
                .ok_or(ErrorCode::InvalidParams)?;
            let root = workspace_root_for(state, ws_id).ok_or(ErrorCode::NotFound)?;
            Some(root)
        }
        SkillSource::Profile | SkillSource::Bundled => params
            .workspace_id
            .as_ref()
            .and_then(|ws_id| workspace_root_for(state, ws_id)),
    };

    let current_settings = state.settings_snapshot();
    let discovery = discover_skills(
        workspace_root.as_deref(),
        params.workspace_id.as_ref(),
        &state.profile_root,
        current_settings.skills.as_ref(),
    );
    let exists_valid = discovery
        .entries
        .iter()
        .any(|entry| entry.name == name && entry.source == params.source);
    if !exists_valid {
        let is_invalid = discovery
            .invalid
            .iter()
            .any(|bad| bad.name == name && bad.source == params.source);
        return Err(if is_invalid {
            ErrorCode::InvalidParams
        } else {
            ErrorCode::NotFound
        });
    }

    {
        let _guard = state.settings_lock.lock().await;
        let mut settings = state.settings_snapshot();
        let skills_settings = settings.skills.get_or_insert_with(Default::default);
        upsert_skill_state(
            &mut skills_settings.states,
            name,
            params.source,
            params.workspace_id.clone(),
            params.enabled,
        );
        crate::state::save_settings(&state.profile_root, &settings)
            .map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = state.settings.write() {
            *slot = settings.clone();
        }
        sync_session_skills(state, settings.skills.clone());
    }

    if let Some(ws_id) = params.workspace_id {
        notify_skills_changed_for(state, &[ws_id]).await;
    } else {
        notify_all_workspaces_skills_changed(state).await;
    }

    to_value(SkillsSetEnabledResult {
        name: name.to_string(),
        enabled: params.enabled,
    })
}

fn upsert_skill_state(
    states: &mut Vec<SkillStateEntry>,
    name: &str,
    source: SkillSource,
    workspace_id: Option<WorkspaceId>,
    enabled: bool,
) {
    if let Some(existing) = states.iter_mut().find(|entry| {
        entry.name == name && entry.source == source && entry.workspace_id == workspace_id
    }) {
        existing.enabled = enabled;
    } else {
        states.push(SkillStateEntry {
            name: name.to_string(),
            source,
            workspace_id,
            enabled,
        });
    }
}

fn workspace_root_for(state: &HostState, workspace_id: &WorkspaceId) -> Option<PathBuf> {
    if let Some(actor) = state.workspace(workspace_id) {
        return Some(actor.workspace.display_root().to_path_buf());
    }
    state
        .record(workspace_id)
        .map(|record| PathBuf::from(record.root))
}

fn all_known_workspace_roots(state: &HostState) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = state
        .workspaces
        .read()
        .map(|map| {
            map.values()
                .map(|actor| actor.workspace.display_root().to_path_buf())
                .collect()
        })
        .unwrap_or_default();
    for record in state.records() {
        let path = PathBuf::from(record.root);
        if !roots.contains(&path) {
            roots.push(path);
        }
    }
    roots
}

fn sync_session_skills(state: &HostState, skills: Option<windagent_protocol::v3::SkillsSettings>) {
    let sessions: Vec<Arc<crate::actors::SessionActor>> = state
        .sessions
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for actor in sessions {
        actor.session.set_skills_settings(skills.clone());
    }
}

fn invalidate_all_session_skills(state: &HostState) {
    let sessions: Vec<Arc<crate::actors::SessionActor>> = state
        .sessions
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for actor in sessions {
        actor.session.invalidate_skills();
    }
}

pub(crate) async fn notify_skills_changed_for(state: &HostState, workspace_ids: &[WorkspaceId]) {
    invalidate_all_session_skills(state);
    let Some(notifier) = state.notifier() else {
        return;
    };
    for workspace_id in workspace_ids {
        notifier
            .notify_skills_changed(SkillsChangedNotification {
                workspace_id: workspace_id.clone(),
            })
            .await;
    }
}

pub(crate) async fn notify_all_workspaces_skills_changed(state: &HostState) {
    let workspace_ids: Vec<WorkspaceId> = state
        .workspaces
        .read()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    notify_skills_changed_for(state, &workspace_ids).await;
}
