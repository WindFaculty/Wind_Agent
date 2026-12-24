//! Handle of the query index, which opens after the rest of the host.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use tokio::sync::Notify;
use windagent_session_store::index::{IndexReader, IndexWriter};
use windagent_types::ErrorCode;

enum IndexStatus {
    Pending,
    Ready(Arc<IndexAccess>),
    Failed(String),
}

/// One open index writer plus the path readers should open.
pub struct IndexAccess {
    pub writer: Arc<IndexWriter>,
    pub path: PathBuf,
}

/// Lazily available index. Recovery opens it after a rebuild; handlers wait.
pub struct IndexHandle {
    status: RwLock<IndexStatus>,
    notify: Notify,
    state: RwLock<String>,
    progress: AtomicU64,
}

impl Default for IndexHandle {
    fn default() -> Self {
        Self {
            status: RwLock::new(IndexStatus::Pending),
            notify: Notify::new(),
            state: RwLock::new("unknown".to_string()),
            progress: AtomicU64::new(0),
        }
    }
}

impl IndexHandle {
    pub fn set_ready(&self, access: Arc<IndexAccess>) {
        if let Ok(mut status) = self.status.write() {
            *status = IndexStatus::Ready(access);
        }
        self.set_state("ready", 100);
        self.notify.notify_waiters();
    }

    pub fn set_failed(&self, reason: String) {
        if let Ok(mut status) = self.status.write() {
            *status = IndexStatus::Failed(reason);
        }
        self.set_state("error", 0);
        self.notify.notify_waiters();
    }

    pub fn set_state(&self, state: &str, progress: u64) {
        if let Ok(mut current) = self.state.write() {
            *current = state.to_string();
        }
        self.progress.store(progress, Ordering::SeqCst);
    }

    pub fn state(&self) -> (String, u64) {
        (
            self.state
                .read()
                .map(|state| state.clone())
                .unwrap_or_else(|_| "unknown".to_string()),
            self.progress.load(Ordering::SeqCst),
        )
    }

    /// Returns the ready index, waiting for a background rebuild when needed.
    pub async fn access(&self) -> Result<Arc<IndexAccess>, ErrorCode> {
        loop {
            // Registered before the check, so a change in between is not missed.
            let changed = self.notify.notified();
            {
                let status = self.status.read().map_err(|_| ErrorCode::Internal)?;
                match &*status {
                    IndexStatus::Ready(access) => return Ok(Arc::clone(access)),
                    IndexStatus::Failed(reason) => {
                        eprintln!("windagent-runtime-host: index unavailable: {reason}");
                        return Err(ErrorCode::Internal);
                    }
                    IndexStatus::Pending => {}
                }
            }
            changed.await;
        }
    }

    pub async fn try_access(&self) -> Option<Arc<IndexAccess>> {
        match &*self.status.read().ok()? {
            IndexStatus::Ready(access) => Some(Arc::clone(access)),
            _ => None,
        }
    }

    pub async fn reader<T, F>(&self, query: F) -> Result<T, ErrorCode>
    where
        T: Send + 'static,
        F: FnOnce(&IndexReader) -> Result<T, windagent_session_store::StoreError> + Send + 'static,
    {
        let access = self.access().await?;
        let path = access.path.clone();
        tokio::task::spawn_blocking(move || {
            let reader = IndexReader::open(&path).map_err(|error| {
                eprintln!("windagent-runtime-host: cannot open index reader: {error}");
                ErrorCode::Internal
            })?;
            query(&reader).map_err(|error| {
                eprintln!("windagent-runtime-host: index query failed: {error}");
                ErrorCode::Internal
            })
        })
        .await
        .map_err(|_| ErrorCode::Internal)?
    }
}
