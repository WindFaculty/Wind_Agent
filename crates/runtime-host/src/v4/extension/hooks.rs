//! `hook.*`: workspace and profile hooks with their approval state.

use windagent_api_v4::ns::extension::{
    ExtensionEvent, ExtensionTopic, Hook, HookApprove, HookApproveParams, HookEnabledSet,
    HookEnabledSetParams, HookList, HookListParams, HookListResult, HookOnFailure, HookScript,
    HookSource,
};
use windagent_api_v4::value::WorkspaceId;
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::super::{Bridge, Result, convert, error};
use super::{PROFILE_SCOPE, publish, record_hook, workspace_root};
use crate::hooks::{build_hook_view, load_merged_hooks};
use crate::sessions::hooks_ops;

pub(super) fn register(router: &mut Router<Bridge>) {
    router.handle::<HookList, _, _>(|b, p| async move { list(&b, p).await });
    router.handle::<HookApprove, _, _>(|b, p| async move { approve(&b, p).await });
    router.handle::<HookEnabledSet, _, _>(|b, p| async move { set_enabled(&b, p).await });
}

fn hook_view(view: v3::HookView) -> Hook {
    Hook {
        hook_id: view.hook_id,
        event: view.event,
        matcher: view.matcher,
        command: view.command,
        source: convert::hook_source(view.source),
        approved: view.approved,
        approved_hash: view.approved_hash,
        hash: view.hash,
        enabled: view.enabled,
        on_failure: if view.on_failure_block {
            HookOnFailure::Block
        } else {
            HookOnFailure::Ignore
        },
        scripts: view
            .scripts
            .into_iter()
            .map(|script| HookScript {
                path: script.path,
                sha256: script.sha256,
                content: script.content,
            })
            .collect(),
        warnings: view.warnings,
    }
}

/// One hook as the workspace (or the profile, without a workspace) sees it.
fn hook_after(
    state: &crate::sessions::Sessions,
    workspace_id: Option<&v3::WorkspaceId>,
    hook_id: &str,
) -> Option<Hook> {
    let settings = state.settings_snapshot();
    let root = workspace_id.and_then(|id| workspace_root(state, id));
    let loaded = load_merged_hooks(&settings, root.as_deref());
    let hook = loaded.hooks.iter().find(|hook| hook.hook_id() == hook_id)?;
    Some(hook_view(build_hook_view(
        hook,
        workspace_id,
        root.as_deref(),
        &state.hook_approvals,
        settings.hooks.as_ref(),
    )))
}

/// Event scope of a hook change: profile-only changes carry no workspace.
fn event_workspace(hook: &Hook, given: Option<&WorkspaceId>) -> Option<WorkspaceId> {
    if hook.source == HookSource::Profile {
        None
    } else {
        given.cloned()
    }
}

/// Publishes the changes between the previous hook read of a scope and this
/// one. The first read of a scope is only recorded, without events.
fn sync_scope(bridge: &Bridge, key: &str, workspace_id: Option<WorkspaceId>, current: &[Hook]) {
    let mut map = bridge.extensions.hooks();
    let Some(previous) = map.get(key).cloned() else {
        map.insert(key.to_string(), current.to_vec());
        return;
    };
    for hook in current {
        let old = previous.iter().find(|old| old.hook_id == hook.hook_id);
        if old != Some(hook) {
            publish(
                bridge,
                &ExtensionEvent::HookUpdated {
                    workspace_id: workspace_id.clone(),
                    hook: hook.clone(),
                },
            );
        }
    }
    for old in &previous {
        if !current.iter().any(|hook| hook.hook_id == old.hook_id) {
            publish(
                bridge,
                &ExtensionEvent::HookRemoved {
                    workspace_id: workspace_id.clone(),
                    hook_id: old.hook_id.clone(),
                },
            );
        }
    }
    map.insert(key.to_string(), current.to_vec());
}

async fn list(bridge: &Bridge, params: HookListParams) -> Result<HookListResult> {
    let _sending = bridge.extensions.sending.lock().await;
    let listed = hooks_ops::list(
        &bridge.state,
        &v3::WorkspaceId::from(params.workspace_id.0.clone()),
    );
    let hooks: Vec<Hook> = listed.hooks.into_iter().map(hook_view).collect();
    let workspace = WorkspaceId::from(params.workspace_id.0);
    let (profile, workspace_hooks): (Vec<Hook>, Vec<Hook>) = hooks
        .iter()
        .cloned()
        .partition(|hook| hook.source == HookSource::Profile);
    sync_scope(bridge, PROFILE_SCOPE, None, &profile);
    let key = workspace.as_str().to_string();
    sync_scope(bridge, &key, Some(workspace), &workspace_hooks);
    let watermark = bridge.hub.watermark::<ExtensionTopic>(None);
    Ok(HookListResult {
        items: hooks,
        warnings: listed.warnings,
        watermark,
    })
}

async fn approve(bridge: &Bridge, params: HookApproveParams) -> Result<Hook> {
    let workspace_id = params
        .workspace_id
        .as_ref()
        .map(|id| v3::WorkspaceId::from(id.0.clone()));
    hooks_ops::approve(
        &bridge.state,
        workspace_id.as_ref(),
        &params.hook_id,
        &params.approved_hash,
    )
    .map_err(|failure| error::from_v3(failure.into_rpc()))?;
    bridge.settled().await;
    let _sending = bridge.extensions.sending.lock().await;
    let hook = hook_after(&bridge.state, workspace_id.as_ref(), &params.hook_id)
        .ok_or_else(|| error::internal("hook missing after approval"))?;
    let scope = event_workspace(&hook, params.workspace_id.as_ref());
    record_hook(bridge, workspace_id.as_ref(), &hook);
    publish(
        bridge,
        &ExtensionEvent::HookUpdated {
            workspace_id: scope,
            hook: hook.clone(),
        },
    );
    Ok(hook)
}

async fn set_enabled(bridge: &Bridge, params: HookEnabledSetParams) -> Result<Hook> {
    let workspace_id = params
        .workspace_id
        .as_ref()
        .map(|id| v3::WorkspaceId::from(id.0.clone()));
    hooks_ops::set_enabled(
        &bridge.state,
        workspace_id.as_ref(),
        &params.hook_id,
        params.enabled,
    )
    .await
    .map_err(error::from_code)?;
    bridge.settled().await;
    let _sending = bridge.extensions.sending.lock().await;
    let hook = hook_after(&bridge.state, workspace_id.as_ref(), &params.hook_id)
        .ok_or_else(|| error::internal("hook missing after switch"))?;
    let scope = event_workspace(&hook, params.workspace_id.as_ref());
    record_hook(bridge, workspace_id.as_ref(), &hook);
    publish(
        bridge,
        &ExtensionEvent::HookUpdated {
            workspace_id: scope,
            hook: hook.clone(),
        },
    );
    Ok(hook)
}
