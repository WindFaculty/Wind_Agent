//! `skill.*`, `mcp.*`, `hook.*`, `agent.*` and topic `extension`.

mod agents;
mod hooks;
mod mcp;
mod skills;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use windagent_api_v4::ns::extension::{
    Agent, ExtensionEvent, ExtensionTopic, Hook, HookSource, Skill,
};
use windagent_events::AnyEvent;
use windagent_rpc::Router;

use super::Bridge;

/// Skills last published for each workspace, so topic `extension` sends only
/// what changed since the previous snapshot.
#[derive(Default)]
pub struct Extensions {
    skills: Mutex<HashMap<String, Vec<Skill>>>,
    /// Hooks last read per scope: the profile or one workspace. A later read
    /// that differs publishes the changed or removed hooks.
    hooks: Mutex<HashMap<String, Vec<Hook>>>,
    /// Agents last read from `agent.list`; a later read publishes updates.
    agents: Mutex<Option<Vec<Agent>>>,
    /// Held from reading a server or a hook until its event is sent, so an
    /// older view never follows a newer one.
    sending: tokio::sync::Mutex<()>,
}

impl Extensions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn skills(&self) -> MutexGuard<'_, HashMap<String, Vec<Skill>>> {
        self.skills.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hooks(&self) -> MutexGuard<'_, HashMap<String, Vec<Hook>>> {
        self.hooks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn agents(&self) -> MutexGuard<'_, Option<Vec<Agent>>> {
        self.agents.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub fn register(router: &mut Router<Bridge>) {
    skills::register(router);
    mcp::register(router);
    hooks::register(router);
    agents::register(router);
}

/// Turns host updates into events of topic `extension`.
pub async fn project(bridge: &Bridge, event: &AnyEvent) {
    if let Some(changed) = event.get::<windagent_extension_api::SkillsChangedNotification>() {
        skills::sync_workspace(bridge, &changed.workspace_id);
    } else if let Some(status) = event.get::<windagent_extension_api::McpStatusNotification>() {
        mcp::status_changed(bridge, &status.server_id).await;
    }
}

pub(super) fn publish(bridge: &Bridge, event: &ExtensionEvent) {
    bridge.hub.publish::<ExtensionTopic>(None, event);
}

/// Key of the profile hook list; workspace lists use the workspace id.
pub(super) const PROFILE_SCOPE: &str = "profile";

/// Keeps the hook snapshot in step with a hook changed by an RPC, so the next
/// list does not announce the same change again.
pub(super) fn record_hook(
    bridge: &Bridge,
    workspace_id: Option<&windagent_types::WorkspaceId>,
    hook: &Hook,
) {
    let key = if hook.source == HookSource::Profile {
        PROFILE_SCOPE.to_string()
    } else {
        match workspace_id {
            Some(id) => id.as_str().to_string(),
            None => return,
        }
    };
    let mut map = bridge.extensions.hooks();
    if let Some(list) = map.get_mut(&key)
        && let Some(old) = list.iter_mut().find(|old| old.hook_id == hook.hook_id)
    {
        *old = hook.clone();
    }
}

/// Folder of a workspace on disk: the open actor first, then the registry record.
pub(super) fn workspace_root(
    state: &windagent_host_sessions::sessions::Sessions,
    workspace_id: &windagent_types::WorkspaceId,
) -> Option<PathBuf> {
    if let Some(actor) = state.workspace(workspace_id) {
        return Some(actor.workspace.display_root().to_path_buf());
    }
    state
        .record(workspace_id)
        .map(|record| PathBuf::from(record.root))
}

/// Workspaces whose views follow a profile-wide change: the open ones and
/// every registered record, in a stable order.
pub(super) fn known_workspaces(
    state: &windagent_host_sessions::sessions::Sessions,
) -> Vec<windagent_types::WorkspaceId> {
    let mut ids: Vec<String> = state
        .workspaces
        .read()
        .map(|map| map.keys().map(|id| id.as_str().to_string()).collect())
        .unwrap_or_default();
    for record in state.records() {
        let id = record.workspace_id.as_str().to_string();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.sort();
    ids.into_iter()
        .map(windagent_types::WorkspaceId::from)
        .collect()
}
