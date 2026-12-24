//! What every way into the domain works with.

use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use windagent_log::HostLog;
use windagent_types::{Profile, WorkspaceId};

use crate::host::TriggerHost;
use crate::store::TriggerStore;

pub(crate) struct Core {
    pub store: TriggerStore,
    pub host: Arc<dyn TriggerHost>,
    pub log: Arc<HostLog>,
    pub profile: Profile,
    /// Where `gh` runs when the workspace of a trigger is gone.
    pub home: PathBuf,
    pub shutdown: CancellationToken,
}

impl Core {
    pub fn workspace_root(&self, workspace: &WorkspaceId) -> PathBuf {
        self.host
            .workspace_root(workspace)
            .unwrap_or_else(|| self.home.clone())
    }
}
