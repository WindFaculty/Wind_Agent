//! Nothing reads a workspace before the journals of the last run are repaired.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use windagent_types::{ErrorCode, SessionId, WorkspaceId};

use super::{SessionActor, Sessions, WorkspaceActor};

/// The longest a caller waits for the repair before it goes on without it.
const PATIENCE: Duration = Duration::from_secs(120);

/// The one repair pass of a host.
pub struct Startup {
    begun: AtomicBool,
    repaired: watch::Sender<bool>,
}

impl Default for Startup {
    fn default() -> Self {
        Self {
            begun: AtomicBool::new(false),
            repaired: watch::channel(false).0,
        }
    }
}

impl Startup {
    /// Whether the caller is the one to repair.
    pub(crate) fn begin(&self) -> bool {
        !self.begun.swap(true, Ordering::SeqCst)
    }

    pub(crate) fn finish(&self) {
        self.repaired.send_replace(true);
    }

    /// Returns at once when no repair was started: there is nothing to wait for.
    async fn wait(&self, shutdown: &CancellationToken) {
        if !self.begun.load(Ordering::SeqCst) {
            return;
        }
        let mut repaired = self.repaired.subscribe();
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            _ = tokio::time::timeout(PATIENCE, repaired.wait_for(|done| *done)) => {}
        }
    }
}

impl Sessions {
    pub async fn wait_journals(&self) {
        self.startup.wait(&self.shutdown).await;
    }

    /// The workspace, opened when it is not yet, after its journals are repaired.
    pub(crate) async fn open_workspace(
        self: &Arc<Self>,
        id: &WorkspaceId,
    ) -> Result<Arc<WorkspaceActor>, ErrorCode> {
        self.wait_journals().await;
        self.ensure_workspace(id).await
    }

    /// The session, loaded when it is not yet, after the journals are repaired.
    pub(crate) async fn open_session(
        self: &Arc<Self>,
        id: &SessionId,
    ) -> Result<Arc<SessionActor>, ErrorCode> {
        self.wait_journals().await;
        self.ensure_session(id).await
    }
}
