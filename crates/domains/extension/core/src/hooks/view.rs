//! A hook as the user sees it: approved or not, switched on or off.

use std::path::Path;

use windagent_extension_api::{HookSource, HookView, HooksSettings};
use windagent_types::WorkspaceId;

use super::approval::HookApprovalStore;
use super::hook::NormalizedHook;
use super::scripts::{ScriptAnalysis, analyze_command_scripts, compute_approval_hash};

/// Stable disabled key stored in `HostSettings.hooks.disabled`.
/// Workspace hooks are scoped per workspace so disabling a declaration in one
/// workspace does not affect another workspace.
#[must_use]
pub fn disabled_key(
    source: HookSource,
    workspace_id: Option<&WorkspaceId>,
    hook_id: &str,
) -> String {
    match (source, workspace_id) {
        (HookSource::Workspace, Some(ws_id)) => format!("{}:{hook_id}", ws_id.as_str()),
        _ => hook_id.to_string(),
    }
}

/// Checks whether a hook is disabled in `HooksSettings`.
#[must_use]
pub fn is_hook_disabled(
    hooks_settings: Option<&HooksSettings>,
    source: HookSource,
    workspace_id: Option<&WorkspaceId>,
    hook_id: &str,
) -> bool {
    let Some(settings) = hooks_settings else {
        return false;
    };
    let scoped = disabled_key(source, workspace_id, hook_id);
    settings
        .disabled
        .iter()
        .any(|entry| entry == &scoped || entry == hook_id)
}

/// Builds a [`HookView`] for `hooks/list` from a normalized hook declaration.
#[must_use]
pub fn build_hook_view(
    hook: &NormalizedHook,
    workspace_id: Option<&WorkspaceId>,
    workspace_root: Option<&Path>,
    approvals: &HookApprovalStore,
    hooks_settings: Option<&HooksSettings>,
) -> HookView {
    let hook_id = hook.hook_id();
    let effective_cmd = hook.effective_command().to_string();
    let analysis = match workspace_root {
        Some(root) => analyze_command_scripts(&effective_cmd, root),
        None => ScriptAnalysis::default(),
    };
    let hash = compute_approval_hash(&hook_id, &analysis.scripts);
    let (approved, approved_hash) = match hook.source {
        HookSource::Profile => (true, None),
        HookSource::Workspace => {
            let stored = workspace_id.and_then(|ws_id| approvals.get(ws_id, &hook_id));
            let is_approved = stored.as_deref() == Some(hash.as_str());
            (is_approved, stored)
        }
    };
    let enabled = !is_hook_disabled(hooks_settings, hook.source, workspace_id, &hook_id);
    HookView {
        hook_id,
        event: hook.event.as_str().to_string(),
        matcher: hook.matcher.clone(),
        command: effective_cmd,
        source: hook.source,
        approved,
        approved_hash,
        hash,
        enabled,
        on_failure_block: hook.on_failure_block(),
        scripts: analysis.scripts,
        warnings: analysis.warnings,
    }
}
