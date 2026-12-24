use std::sync::Mutex;

use futures_util::future::BoxFuture;
use windagent_session_api::SessionUpdateNotification;
use windagent_workspace_api::WorkspaceUpdate;

/// Where session updates go besides the event log (DES-G3-020).
///
/// The runtime host implements this over its `Notifier`; tests use
/// [`MemorySink`]. `send` must not drop a notification silently: the caller
/// awaits it after the event has been assigned a sequence number.
pub trait UpdateSink: Send + Sync {
    fn send<'a>(&'a self, notification: SessionUpdateNotification) -> BoxFuture<'a, ()>;
}

/// Where protocol `workspace/update` notifications go after a ChangeSet commit.
pub trait WorkspaceSink: Send + Sync {
    fn send<'a>(&'a self, update: WorkspaceUpdate) -> BoxFuture<'a, ()>;
}

/// Drops every notification; useful in crate tests that only read the log.
pub struct NoopSink;

impl UpdateSink for NoopSink {
    fn send<'a>(&'a self, _notification: SessionUpdateNotification) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

pub struct NoopWorkspaceSink;

impl WorkspaceSink for NoopWorkspaceSink {
    fn send<'a>(&'a self, _update: WorkspaceUpdate) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

/// In-memory collector for tests.
#[derive(Default)]
pub struct MemorySink {
    updates: Mutex<Vec<SessionUpdateNotification>>,
}

impl MemorySink {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn updates(&self) -> Vec<SessionUpdateNotification> {
        self.updates
            .lock()
            .map(|updates| updates.clone())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.updates
            .lock()
            .map(|updates| updates.len())
            .unwrap_or(0)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        if let Ok(mut updates) = self.updates.lock() {
            updates.clear();
        }
    }
}

impl UpdateSink for MemorySink {
    fn send<'a>(&'a self, notification: SessionUpdateNotification) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Ok(mut updates) = self.updates.lock() {
                updates.push(notification);
            }
        })
    }
}

/// In-memory collector for workspace updates.
#[derive(Default)]
pub struct MemoryWorkspaceSink {
    updates: Mutex<Vec<WorkspaceUpdate>>,
}

impl MemoryWorkspaceSink {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn updates(&self) -> Vec<WorkspaceUpdate> {
        self.updates
            .lock()
            .map(|updates| updates.clone())
            .unwrap_or_default()
    }
}

impl WorkspaceSink for MemoryWorkspaceSink {
    fn send<'a>(&'a self, update: WorkspaceUpdate) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Ok(mut updates) = self.updates.lock() {
                updates.push(update);
            }
        })
    }
}
