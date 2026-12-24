//! Listing, approving and switching hooks.

use std::path::PathBuf;

use serde_json::json;
use windagent_extension_api::{HookSource, HookView};
use windagent_types::{ErrorCode, Failure, WorkspaceId};

use super::hook::NormalizedHook;
use super::load::{load_merged_hooks, load_profile_hooks, load_workspace_hooks};
use super::scripts::{ScriptAnalysis, analyze_command_scripts, compute_approval_hash};
use super::view::{build_hook_view, disabled_key};
use crate::{Extension, ExtensionAudit};

/// The hooks a workspace runs, with what could not be read.
pub struct HookList {
    pub hooks: Vec<HookView>,
    pub warnings: Vec<String>,
}

/// An approved hook and the content it was approved with.
pub struct ApprovedHook {
    pub hook_id: String,
    pub hash: String,
}

impl Extension {
    #[must_use]
    pub fn list_hooks(&self, workspace_id: &WorkspaceId) -> HookList {
        let settings = self.host.hooks_settings();
        let root = self.host.workspace_root(workspace_id);
        let loaded = load_merged_hooks(settings.as_ref(), root.as_deref());
        let hooks = loaded
            .hooks
            .iter()
            .map(|hook| {
                build_hook_view(
                    hook,
                    Some(workspace_id),
                    root.as_deref(),
                    &self.hook_approvals,
                    settings.as_ref(),
                )
            })
            .collect();
        HookList {
            hooks,
            warnings: loaded.warnings,
        }
    }

    /// One hook as the workspace, or the profile without a workspace, sees it.
    #[must_use]
    pub fn hook(&self, workspace_id: Option<&WorkspaceId>, hook_id: &str) -> Option<HookView> {
        let settings = self.host.hooks_settings();
        let root = workspace_id.and_then(|id| self.host.workspace_root(id));
        let loaded = load_merged_hooks(settings.as_ref(), root.as_deref());
        let hook = loaded.hooks.iter().find(|hook| hook.hook_id() == hook_id)?;
        Some(build_hook_view(
            hook,
            workspace_id,
            root.as_deref(),
            &self.hook_approvals,
            settings.as_ref(),
        ))
    }

    /// Approves a hook as the user saw it; the hash must still be the current one.
    pub fn approve_hook(
        &self,
        workspace_id: Option<&WorkspaceId>,
        hook_id: &str,
        approved_hash: &str,
    ) -> Result<ApprovedHook, Failure> {
        let (hook, scope) = self.find_hook(workspace_id, hook_id)?;
        let hook_id = hook.hook_id();
        let analysis = match &scope {
            Some((_, root)) => analyze_command_scripts(hook.effective_command(), root),
            None => ScriptAnalysis::default(),
        };
        // Oversized scripts are never shown in full, so they cannot be approved.
        if analysis.oversized {
            return Err(Failure::new(
                ErrorCode::InvalidParams,
                "Script của hook lớn hơn 1 MiB nên không thể duyệt: giảm kích thước script rồi thử lại.",
            ));
        }
        let current_hash = compute_approval_hash(&hook_id, &analysis.scripts);
        if current_hash != approved_hash {
            return Err(ErrorCode::HookChanged {
                hook_id,
                current_hash,
            }
            .into());
        }
        if hook.source == HookSource::Workspace {
            let Some((workspace_id, _)) = scope else {
                return Err(ErrorCode::InvalidParams.into());
            };
            self.hook_approvals
                .set(&workspace_id, &hook_id, &current_hash)
                .map_err(|_| ErrorCode::Internal)?;
            self.host.audit(
                ExtensionAudit::Hook,
                json!({
                    "action": "approve",
                    "workspace_id": workspace_id.as_str(),
                    "hook_id": hook_id,
                    "hash": current_hash,
                }),
            );
        }
        Ok(ApprovedHook {
            hook_id,
            hash: current_hash,
        })
    }

    /// Switches a hook on or off: a workspace hook for that workspace only, a
    /// profile hook everywhere.
    pub async fn set_hook_enabled(
        &self,
        workspace_id: Option<&WorkspaceId>,
        hook_id: &str,
        enabled: bool,
    ) -> Result<(), ErrorCode> {
        let (hook, scope) = self.find_hook(workspace_id, hook_id)?;
        let workspace = scope
            .filter(|_| hook.source == HookSource::Workspace)
            .map(|(id, _)| id);
        let key = disabled_key(hook.source, workspace.as_ref(), hook_id);
        self.host.switch_hook(key, enabled).await?;
        self.host.audit(
            ExtensionAudit::Hook,
            json!({
                "action": "set_enabled",
                "workspace_id": workspace.as_ref().map(WorkspaceId::as_str),
                "hook_id": hook_id,
                "enabled": enabled,
            }),
        );
        Ok(())
    }

    /// Finds a hook by id: in the workspace first, then in the profile. Without
    /// a workspace, a hook that some open workspace has is a wrong question,
    /// not an unknown hook.
    fn find_hook(
        &self,
        workspace_id: Option<&WorkspaceId>,
        hook_id: &str,
    ) -> Result<(NormalizedHook, Option<(WorkspaceId, PathBuf)>), ErrorCode> {
        let settings = self.host.hooks_settings();
        let is_it = |hook: &NormalizedHook| hook.hook_id() == hook_id;
        let profile = || {
            load_profile_hooks(settings.as_ref())
                .hooks
                .into_iter()
                .find(is_it)
        };
        let Some(id) = workspace_id else {
            if let Some(hook) = profile() {
                return Ok((hook, None));
            }
            let elsewhere = self
                .host
                .open_workspace_roots()
                .iter()
                .any(|root| load_workspace_hooks(root).hooks.iter().any(is_it));
            return Err(if elsewhere {
                ErrorCode::InvalidParams
            } else {
                ErrorCode::NotFound
            });
        };
        let root = self.host.workspace_root(id).ok_or(ErrorCode::NotFound)?;
        load_workspace_hooks(&root)
            .hooks
            .into_iter()
            .find(is_it)
            .or_else(profile)
            .map(|hook| (hook, Some((id.clone(), root))))
            .ok_or(ErrorCode::NotFound)
    }
}
