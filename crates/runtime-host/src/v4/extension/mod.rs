//! `skill.*`, `mcp.*`, `hook.*`, `agent.*` and topic `extension`.

mod agents;
mod hooks;
mod mcp;
mod skills;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use windagent_api_v4::ns::extension::{ExtensionEvent, ExtensionTopic, Skill};
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::Bridge;
use crate::base::notify::HostEvent;

/// Skills last published for each workspace, so topic `extension` sends only
/// what changed since the previous snapshot.
#[derive(Default)]
pub struct Extensions {
    skills: Mutex<HashMap<String, Vec<Skill>>>,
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
}

pub fn register(router: &mut Router<Bridge>) {
    skills::register(router);
    mcp::register(router);
    hooks::register(router);
    agents::register(router);
}

/// Turns host updates into events of topic `extension`.
pub async fn project(bridge: &Bridge, event: &HostEvent) {
    match event {
        HostEvent::Skills(notification) => {
            skills::sync_workspace(bridge, &notification.workspace_id);
        }
        HostEvent::Mcp(notification) => {
            mcp::status_changed(bridge, &notification.server_id).await;
        }
        _ => {}
    }
}

pub(super) fn publish(bridge: &Bridge, event: &ExtensionEvent) {
    bridge.hub.publish::<ExtensionTopic>(None, event);
}

/// Folder of a workspace on disk: the open actor first, then the registry record.
pub(super) fn workspace_root(
    state: &crate::sessions::Sessions,
    workspace_id: &v3::WorkspaceId,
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
pub(super) fn known_workspaces(state: &crate::sessions::Sessions) -> Vec<v3::WorkspaceId> {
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
    ids.into_iter().map(v3::WorkspaceId::from).collect()
}
