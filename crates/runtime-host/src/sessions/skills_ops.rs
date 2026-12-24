//! Nghiệp vụ `skills/*`: khám phá, cài, sửa, xoá, bật/tắt, phiên bản và
//! ghép phiên bản skill cho nhân viên. Handler v3 và v4 cùng gọi các hàm này.

#![allow(clippy::result_large_err)]
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;
use windagent_agent::skills::{SKILL_FILE_NAME, discover_skills, validate_skill_name};
use windagent_extension_api::{
    SkillBinding, SkillInstallPreview, SkillSource, SkillStateEntry, SkillSummary, SkillVersion,
};
use windagent_protocol::v3::{RpcError, SkillsChangedNotification};
use windagent_store::{AuditKind, AuditRecord};
use windagent_types::{EmployeeId, ErrorCode, WorkspaceId};

use super::Sessions;
use crate::work::skills::SkillRestoreOutcome;

/// Lỗi nghiệp vụ skill: mã lỗi kèm thông điệp có chữ khi handler cần giữ câu
/// cụ thể (v3 trả `RpcError`, v4 đổi sang `ApiError` qua `from_v3`).
pub(crate) enum SkillError {
    Code(ErrorCode),
    Message(ErrorCode, String),
}

impl SkillError {
    fn message(code: ErrorCode, message: String) -> Self {
        Self::Message(code, message)
    }

    pub(crate) fn into_rpc(self) -> RpcError {
        match self {
            Self::Code(code) => RpcError::from_code(code),
            Self::Message(code, message) => {
                let mut rpc = RpcError::from_code(code);
                rpc.message = message;
                rpc
            }
        }
    }
}

impl From<ErrorCode> for SkillError {
    fn from(code: ErrorCode) -> Self {
        Self::Code(code)
    }
}

pub(crate) async fn list(state: &Arc<Sessions>, workspace_id: &WorkspaceId) -> Vec<SkillSummary> {
    let workspace_root = workspace_root_for(state, workspace_id);
    if let Some(root) = &workspace_root
        && state.skills.check_workspace_changed(workspace_id, root)
    {
        notify_skills_changed_for(state, std::slice::from_ref(workspace_id)).await;
    }

    let settings = state.settings_snapshot();
    let discovery = discover_skills(
        workspace_root.as_deref(),
        Some(workspace_id),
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

    discovery.to_summaries()
}

pub(crate) async fn install_preview(
    state: &Sessions,
    source_url: &str,
) -> Result<SkillInstallPreview, ErrorCode> {
    let preview = state.skills.install_preview(source_url).await?;
    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Skill,
        json!({
            "action": "install_preview",
            "name": preview.name,
            "source_url": source_url,
            "file_count": preview.files.len(),
            "script_count": preview.files.iter().filter(|f| f.script).count(),
            "existing": preview.existing,
        }),
    ));
    Ok(preview)
}

pub(crate) async fn confirm_install(
    state: &Arc<Sessions>,
    staging_id: &str,
    replace: bool,
) -> Result<(), SkillError> {
    let confirmed = match state.skills.confirm_install(staging_id, replace) {
        Ok(confirmed) => confirmed,
        Err(ErrorCode::InvalidParams) => {
            if let Some(name) = state
                .skills
                .staged_skill_name(staging_id)
                .filter(|name| state.skills.authored_skill_exists(name))
            {
                return Err(SkillError::message(
                    ErrorCode::InvalidParams,
                    format!(
                        "Đã có skill tự viết cùng tên '{name}'; xóa nó bằng skills/remove trước khi cài."
                    ),
                ));
            }
            return Err(SkillError::Code(ErrorCode::InvalidParams));
        }
        Err(error) => return Err(SkillError::Code(error)),
    };

    // Record the installed SKILL.md as an immutable skill version snapshot.
    {
        let skill_md = state
            .profile_root
            .skills_installed_dir()
            .join(&confirmed.name)
            .join(SKILL_FILE_NAME);
        let content = std::fs::read_to_string(&skill_md)
            .map_err(|_| SkillError::Code(ErrorCode::Internal))?;
        let version = crate::hooks::sha256_hex(content.as_bytes());
        state
            .work
            .record_skill_version(
                &confirmed.name,
                &version,
                &content,
                "install",
                windagent_store::now_ms(),
            )
            .map_err(|_| SkillError::Code(ErrorCode::Internal))?;
    }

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
        crate::base::settings::save_settings(&state.profile_root, &settings)
            .map_err(|_| SkillError::Code(ErrorCode::Internal))?;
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
    Ok(())
}

pub(crate) async fn upsert(
    state: &Arc<Sessions>,
    name: &str,
    description: &str,
    body: &str,
) -> Result<(), ErrorCode> {
    state
        .skills
        .upsert_authored_with(name, description, body, |content| {
            let version = crate::hooks::sha256_hex(content.as_bytes());
            state
                .work
                .record_skill_version(name, &version, content, "upsert", windagent_store::now_ms())
                .map_err(|_| ErrorCode::Internal)
        })?;
    invalidate_all_session_skills(state);
    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Skill,
        json!({
            "action": "upsert",
            "name": name,
        }),
    ));
    notify_all_workspaces_skills_changed(state).await;
    Ok(())
}

pub(crate) async fn remove(state: &Arc<Sessions>, name: &str) -> Result<(), ErrorCode> {
    let workspace_roots = all_known_workspace_roots(state);
    // A bundled-only skill cannot be removed via RPC (it is not on disk);
    // `NotFound` from the profile store becomes `InvalidParams` for it. A
    // profile skill shadowing a bundled one is removed normally.
    match state.skills.remove_profile_skill(name, &workspace_roots) {
        Ok(()) => {}
        Err(ErrorCode::NotFound)
            if windagent_agent::bundled_skills::bundled_skill_markdown(name).is_some() =>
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
            skills_settings
                .states
                .retain(|entry| !(entry.name == name && entry.source == SkillSource::Profile));
            if skills_settings.states.len() != before {
                crate::base::settings::save_settings(&state.profile_root, &settings)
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
            "name": name,
        }),
    ));
    notify_all_workspaces_skills_changed(state).await;
    Ok(())
}

pub(crate) async fn set_enabled(
    state: &Arc<Sessions>,
    name: &str,
    source: SkillSource,
    workspace_id: Option<WorkspaceId>,
    enabled: bool,
) -> Result<String, ErrorCode> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ErrorCode::InvalidParams);
    }

    let workspace_root = match source {
        SkillSource::WorkspaceAgents | SkillSource::WorkspaceClaude => {
            let ws_id = workspace_id.as_ref().ok_or(ErrorCode::InvalidParams)?;
            let root = workspace_root_for(state, ws_id).ok_or(ErrorCode::NotFound)?;
            Some(root)
        }
        SkillSource::Profile | SkillSource::Bundled => workspace_id
            .as_ref()
            .and_then(|ws_id| workspace_root_for(state, ws_id)),
    };

    let current_settings = state.settings_snapshot();
    let discovery = discover_skills(
        workspace_root.as_deref(),
        workspace_id.as_ref(),
        &state.profile_root,
        current_settings.skills.as_ref(),
    );
    let exists_valid = discovery
        .entries
        .iter()
        .any(|entry| entry.name == name && entry.source == source);
    if !exists_valid {
        let is_invalid = discovery
            .invalid
            .iter()
            .any(|bad| bad.name == name && bad.source == source);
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
            source,
            workspace_id.clone(),
            enabled,
        );
        crate::base::settings::save_settings(&state.profile_root, &settings)
            .map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = state.settings.write() {
            *slot = settings.clone();
        }
        sync_session_skills(state, settings.skills.clone());
    }

    if let Some(ws_id) = workspace_id {
        notify_skills_changed_for(state, &[ws_id]).await;
    } else {
        notify_all_workspaces_skills_changed(state).await;
    }

    Ok(name.to_string())
}

pub(crate) fn versions(state: &Sessions, name: &str) -> Result<Vec<SkillVersion>, ErrorCode> {
    if name.trim().is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    state
        .work
        .list_skill_versions(name)
        .map_err(|_| ErrorCode::Internal)
}

pub(crate) async fn restore(
    state: &Arc<Sessions>,
    name: &str,
    version: &str,
    expected_head_version: &str,
) -> Result<SkillVersion, SkillError> {
    if validate_skill_name(name).is_err() {
        return Err(SkillError::Code(ErrorCode::InvalidParams));
    }
    let store = &state.work;
    let Some((_, body)) = store
        .get_skill_version(name, version)
        .map_err(|_| SkillError::Code(ErrorCode::Internal))?
    else {
        return Err(SkillError::Code(ErrorCode::NotFound));
    };
    let outcome = state
        .skills
        .restore_content_with(
            name,
            &body,
            || {
                store
                    .restore_skill_head(
                        name,
                        version,
                        expected_head_version,
                        windagent_store::now_ms(),
                    )
                    .map_err(|_| ErrorCode::Internal)
            },
            |outcome| matches!(outcome, SkillRestoreOutcome::Restored { .. }),
        )
        .map_err(SkillError::Code)?;
    match outcome {
        SkillRestoreOutcome::NotFound => Err(SkillError::Code(ErrorCode::NotFound)),
        SkillRestoreOutcome::StaleHead { head } => {
            let message = match head {
                Some(head) => format!(
                    "Phiên bản đầu hiện tại của skill '{name}' là {head}, không khớp expected_head_version {expected_head_version} (CAS thất bại)."
                ),
                None => format!("Skill '{name}' chưa có phiên bản đầu; không thể khôi phục."),
            };
            Err(SkillError::message(ErrorCode::InvalidParams, message))
        }
        SkillRestoreOutcome::Restored { version, .. } => {
            let _ = state.audit.append(AuditRecord::new(
                AuditKind::Skill,
                json!({
                    "action": "restore",
                    "name": name,
                    "version": version.version,
                    "expected_head_version": expected_head_version,
                }),
            ));
            notify_all_workspaces_skills_changed(state).await;
            Ok(version)
        }
    }
}

pub(crate) fn set_binding(
    state: &Sessions,
    employee_id: &EmployeeId,
    skill: &str,
    version: &str,
    override_reason: &str,
) -> Result<SkillBinding, SkillError> {
    if validate_skill_name(skill).is_err() {
        return Err(SkillError::Code(ErrorCode::InvalidParams));
    }
    if state
        .work
        .get_employee(employee_id)
        .map_err(|_| SkillError::Code(ErrorCode::Internal))?
        .is_none()
    {
        return Err(SkillError::Code(ErrorCode::NotFound));
    }
    let store = &state.work;
    let version_exists = store
        .get_skill_version(skill, version)
        .map_err(|_| SkillError::Code(ErrorCode::Internal))?
        .is_some();
    if !version_exists {
        return Err(SkillError::Code(ErrorCode::NotFound));
    }
    let gate_passed = store
        .has_passing_eval_run(employee_id, version)
        .map_err(|_| SkillError::Code(ErrorCode::Internal))?;
    let override_reason = if gate_passed {
        String::new()
    } else if !override_reason.trim().is_empty() {
        override_reason.to_string()
    } else {
        return Err(SkillError::message(
            ErrorCode::InvalidParams,
            format!(
                "Skill '{skill}' phiên bản {version} chưa có eval run đạt cho nhân viên {employee_id}; hãy chạy company/eval/run tới khi mọi case pass hoặc ghi override_reason."
            ),
        ));
    };
    let binding = SkillBinding {
        employee_id: employee_id.clone(),
        skill: skill.to_string(),
        version: version.to_string(),
        override_reason,
    };
    store
        .upsert_skill_binding(&binding)
        .map_err(|_| SkillError::Code(ErrorCode::Internal))?;
    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Skill,
        json!({
            "action": "set_binding",
            "employee_id": binding.employee_id.as_str(),
            "skill": binding.skill,
            "version": binding.version,
            "override_reason": binding.override_reason,
        }),
    ));
    Ok(binding)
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

pub(crate) fn workspace_root_for(state: &Sessions, workspace_id: &WorkspaceId) -> Option<PathBuf> {
    if let Some(actor) = state.workspace(workspace_id) {
        return Some(actor.workspace.display_root().to_path_buf());
    }
    state
        .record(workspace_id)
        .map(|record| PathBuf::from(record.root))
}

fn all_known_workspace_roots(state: &Sessions) -> Vec<PathBuf> {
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

fn sync_session_skills(state: &Sessions, skills: Option<windagent_extension_api::SkillsSettings>) {
    let sessions: Vec<Arc<super::SessionActor>> = state
        .sessions
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for actor in sessions {
        actor.session.set_skills_settings(skills.clone());
    }
}

fn invalidate_all_session_skills(state: &Sessions) {
    let sessions: Vec<Arc<super::SessionActor>> = state
        .sessions
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for actor in sessions {
        actor.session.invalidate_skills();
    }
}

pub(crate) async fn notify_skills_changed_for(state: &Sessions, workspace_ids: &[WorkspaceId]) {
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

pub(crate) async fn notify_all_workspaces_skills_changed(state: &Sessions) {
    let workspace_ids: Vec<WorkspaceId> = state
        .workspaces
        .read()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    notify_skills_changed_for(state, &workspace_ids).await;
}
