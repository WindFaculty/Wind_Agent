//! Nghiệp vụ `hooks/*`: liệt kê hook hợp nhất, duyệt hook workspace và bật/tắt
//! hook theo phạm vi. Handler v3 và v4 cùng gọi các hàm này.

use std::path::PathBuf;

use serde_json::json;
use windagent_extension_api::{HookSource, HookView};
use windagent_protocol::v3::RpcError;
use windagent_store::{AuditKind, AuditRecord};
use windagent_types::{ErrorCode, WorkspaceId};

use super::Sessions;
use crate::hooks;

fn workspace_root_for(state: &Sessions, workspace_id: &WorkspaceId) -> Option<PathBuf> {
    if let Some(actor) = state.workspace(workspace_id) {
        return Some(actor.workspace.display_root().to_path_buf());
    }
    state
        .record(workspace_id)
        .map(|record| PathBuf::from(record.root))
}

/// Kết quả `hooks/list` ở dạng miền.
pub(crate) struct HookList {
    pub hooks: Vec<HookView>,
    pub warnings: Vec<String>,
}

/// Kết quả `hooks/approve`: hook đã duyệt và hash hiện tại.
pub(crate) struct ApprovedHook {
    pub hook_id: String,
    pub hash: String,
}

/// Lỗi duyệt hook: script quá lớn có câu riêng, còn lại theo `ErrorCode`.
pub(crate) enum HookError {
    Code(ErrorCode),
    OversizedScript,
}

impl HookError {
    pub(crate) fn into_rpc(self) -> RpcError {
        match self {
            Self::Code(code) => RpcError::from_code(code),
            Self::OversizedScript => {
                let mut rpc = RpcError::from_code(ErrorCode::InvalidParams);
                rpc.message = "Script của hook lớn hơn 1 MiB nên không thể duyệt: giảm kích thước script rồi thử lại.".to_string();
                rpc
            }
        }
    }
}

impl From<ErrorCode> for HookError {
    fn from(code: ErrorCode) -> Self {
        Self::Code(code)
    }
}

pub(crate) fn list(state: &Sessions, workspace_id: &WorkspaceId) -> HookList {
    let settings = state.settings_snapshot();
    let ws_root = workspace_root_for(state, workspace_id);
    let loaded = hooks::load_merged_hooks(&settings, ws_root.as_deref());
    let hooks = loaded
        .hooks
        .iter()
        .map(|hook| {
            hooks::build_hook_view(
                hook,
                Some(workspace_id),
                ws_root.as_deref(),
                &state.hook_approvals,
                settings.hooks.as_ref(),
            )
        })
        .collect();
    HookList {
        hooks,
        warnings: loaded.warnings,
    }
}

fn is_workspace_hook_in_any_open_workspace(state: &Sessions, hook_id: &str) -> bool {
    let roots: Vec<PathBuf> = state
        .workspaces
        .read()
        .map(|map| {
            map.values()
                .map(|actor| actor.workspace.display_root().to_path_buf())
                .collect()
        })
        .unwrap_or_default();
    roots.iter().any(|root| {
        hooks::load_workspace_hooks(root)
            .hooks
            .iter()
            .any(|hook| hook.hook_id() == hook_id)
    })
}

pub(crate) fn approve(
    state: &Sessions,
    workspace_id: Option<&WorkspaceId>,
    hook_id: &str,
    approved_hash: &str,
) -> Result<ApprovedHook, HookError> {
    let settings = state.settings_snapshot();

    let (hook, ws_context) = match workspace_id {
        Some(ws_id) => {
            let ws_root = workspace_root_for(state, ws_id).ok_or(ErrorCode::NotFound)?;
            let ws_hooks = hooks::load_workspace_hooks(&ws_root);
            if let Some(found) = ws_hooks
                .hooks
                .into_iter()
                .find(|entry| entry.hook_id() == hook_id)
            {
                (found, Some((ws_id.clone(), ws_root)))
            } else if let Some(found) = hooks::load_profile_hooks(&settings)
                .hooks
                .into_iter()
                .find(|entry| entry.hook_id() == hook_id)
            {
                (found, Some((ws_id.clone(), ws_root)))
            } else {
                return Err(ErrorCode::NotFound.into());
            }
        }
        None => {
            if let Some(found) = hooks::load_profile_hooks(&settings)
                .hooks
                .into_iter()
                .find(|entry| entry.hook_id() == hook_id)
            {
                (found, None)
            } else if is_workspace_hook_in_any_open_workspace(state, hook_id) {
                return Err(ErrorCode::InvalidParams.into());
            } else {
                return Err(ErrorCode::NotFound.into());
            }
        }
    };

    let hook_id = hook.hook_id();
    let analysis = match ws_context.as_ref() {
        Some((_, root)) => hooks::analyze_command_scripts(hook.effective_command(), root),
        None => hooks::ScriptAnalysis::default(),
    };
    // Oversized scripts are never shown in full, so they cannot be approved:
    // fail before any hash comparison and store nothing.
    if analysis.oversized {
        return Err(HookError::OversizedScript);
    }
    let current_hash = hooks::compute_approval_hash(&hook_id, &analysis.scripts);
    if current_hash != approved_hash {
        return Err(ErrorCode::HookChanged {
            hook_id,
            current_hash,
        }
        .into());
    }

    if hook.source == HookSource::Workspace {
        let Some((ws_id, _)) = ws_context else {
            return Err(ErrorCode::InvalidParams.into());
        };
        state
            .hook_approvals
            .set(&ws_id, &hook_id, &current_hash)
            .map_err(|_| ErrorCode::Internal)?;
        let _ = state.audit.append(AuditRecord::new(
            AuditKind::Hook,
            json!({
                "action": "approve",
                "workspace_id": ws_id.as_str(),
                "hook_id": hook_id,
                "hash": current_hash,
            }),
        ));
    }

    Ok(ApprovedHook {
        hook_id,
        hash: current_hash,
    })
}

pub(crate) async fn set_enabled(
    state: &Sessions,
    workspace_id: Option<&WorkspaceId>,
    hook_id: &str,
    enabled: bool,
) -> Result<(), ErrorCode> {
    let settings_snapshot = state.settings_snapshot();

    let (source, scoped_ws_id) = match workspace_id {
        Some(ws_id) => {
            let ws_root = workspace_root_for(state, ws_id).ok_or(ErrorCode::NotFound)?;
            let ws_hooks = hooks::load_workspace_hooks(&ws_root);
            if ws_hooks
                .hooks
                .iter()
                .any(|entry| entry.hook_id() == hook_id)
            {
                (HookSource::Workspace, Some(ws_id.clone()))
            } else if hooks::load_profile_hooks(&settings_snapshot)
                .hooks
                .iter()
                .any(|entry| entry.hook_id() == hook_id)
            {
                (HookSource::Profile, None)
            } else {
                return Err(ErrorCode::NotFound);
            }
        }
        None => {
            if hooks::load_profile_hooks(&settings_snapshot)
                .hooks
                .iter()
                .any(|entry| entry.hook_id() == hook_id)
            {
                (HookSource::Profile, None)
            } else if is_workspace_hook_in_any_open_workspace(state, hook_id) {
                return Err(ErrorCode::InvalidParams);
            } else {
                return Err(ErrorCode::NotFound);
            }
        }
    };

    let key = hooks::disabled_key(source, scoped_ws_id.as_ref(), hook_id);
    {
        let _guard = state.settings_lock.lock().await;
        let mut updated = state.settings_snapshot();
        let hooks_cfg = updated.hooks.get_or_insert_with(Default::default);
        if enabled {
            hooks_cfg.disabled.retain(|entry| entry != &key);
        } else if !hooks_cfg.disabled.iter().any(|entry| entry == &key) {
            hooks_cfg.disabled.push(key);
        }
        crate::base::settings::save_settings(&state.profile_root, &updated)
            .map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = state.settings.write() {
            *slot = updated;
        }
    }

    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Hook,
        json!({
            "action": "set_enabled",
            "workspace_id": scoped_ws_id.as_ref().map(|id| id.as_str()),
            "hook_id": hook_id,
            "enabled": enabled,
        }),
    ));

    Ok(())
}
