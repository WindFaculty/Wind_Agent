//! Operation lifecycle: per-`.blend` locking, timeout, cancellation and
//! rollback checkpoints (WP10.6).
//!
//! WP10 requires that two operations never write the same `.blend` at once, and
//! that a failed scripted edit rolls back to the checkpoint taken before it.
//! Both live here:
//!
//! * [`BlendLock`] is a process-wide, path-keyed exclusive lock. A second
//!   attempt on the same path is refused with the current owner, so the batch is
//!   deterministically lost, not silently interleaved.
//! * [`CheckpointStore`] copies the `.blend` to a checkpoint path before an
//!   edit and restores it on failure.
//! * [`OperationGuard`] ties an `OperationId` to a locked path and a checkpoint,
//!   guaranteeing the lock is released even when the body fails.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::error::{io_error, BlenderError};

/// Lifecycle state of one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OperationState {
    Prepared,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    RolledBack,
}

impl OperationState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            OperationState::Succeeded
                | OperationState::Failed
                | OperationState::Cancelled
                | OperationState::RolledBack
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OperationState::Prepared => "PREPARED",
            OperationState::Running => "RUNNING",
            OperationState::Succeeded => "SUCCEEDED",
            OperationState::Failed => "FAILED",
            OperationState::Cancelled => "CANCELLED",
            OperationState::RolledBack => "ROLLED_BACK",
        }
    }
}

/// A held lock on one `.blend` path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlendLease {
    pub operation_id: String,
    pub path: PathBuf,
    token: u64,
}

impl BlendLease {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Process-wide lock table keyed by canonicalized `.blend` path.
#[derive(Debug, Default)]
pub struct BlendLock {
    held: Mutex<HashMap<PathBuf, (String, u64)>>,
    next_token: AtomicU64,
}

impl BlendLock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Try to acquire the lock for `path` as `operation_id`.
    pub fn acquire(
        &self,
        path: impl AsRef<Path>,
        operation_id: impl Into<String>,
    ) -> Result<BlendLease, BlenderError> {
        let path = normalize(path.as_ref());
        let operation_id = operation_id.into();
        let mut held = self.held.lock().map_err(poisoned)?;
        if let Some((owner, _)) = held.get(&path) {
            return Err(BlenderError::BlendLocked {
                path: path.display().to_string(),
                owner: owner.clone(),
            });
        }
        let token = self.next_token.fetch_add(1, Ordering::SeqCst) + 1;
        held.insert(path.clone(), (operation_id.clone(), token));
        Ok(BlendLease {
            operation_id,
            path,
            token,
        })
    }

    /// Release a lease. A lease that was already superseded is ignored.
    pub fn release(&self, lease: &BlendLease) -> Result<(), BlenderError> {
        let mut held = self.held.lock().map_err(poisoned)?;
        if let Some((_, token)) = held.get(&lease.path) {
            if *token == lease.token {
                held.remove(&lease.path);
            }
        }
        Ok(())
    }

    /// The owner of `path`, when locked.
    pub fn owner(&self, path: impl AsRef<Path>) -> Option<String> {
        let path = normalize(path.as_ref());
        self.held
            .lock()
            .ok()
            .and_then(|held| held.get(&path).map(|(owner, _)| owner.clone()))
    }

    pub fn is_locked(&self, path: impl AsRef<Path>) -> bool {
        self.owner(path).is_some()
    }
}

/// Copies `.blend` files to checkpoint paths before a mutation.
#[derive(Debug, Clone)]
pub struct CheckpointStore {
    root: PathBuf,
}

impl CheckpointStore {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Copy `blend` to `checkpoint` (a file name under the checkpoint root).
    pub fn create(&self, blend: &Path, checkpoint: &str) -> Result<PathBuf, BlenderError> {
        if !blend.is_file() {
            return Err(BlenderError::Checkpoint {
                checkpoint: checkpoint.to_string(),
                action: "created".to_string(),
                message: format!("source blend {} does not exist", blend.display()),
            });
        }
        std::fs::create_dir_all(&self.root).map_err(io_error)?;
        let target = self.root.join(checkpoint);
        std::fs::copy(blend, &target).map_err(|error| BlenderError::Checkpoint {
            checkpoint: checkpoint.to_string(),
            action: "created".to_string(),
            message: error.to_string(),
        })?;
        Ok(target)
    }

    /// Restore a checkpoint over `blend`.
    pub fn restore(&self, checkpoint: &str, blend: &Path) -> Result<(), BlenderError> {
        let source = self.root.join(checkpoint);
        if !source.is_file() {
            return Err(BlenderError::Checkpoint {
                checkpoint: checkpoint.to_string(),
                action: "restored".to_string(),
                message: "checkpoint file is missing".to_string(),
            });
        }
        if let Some(parent) = blend.parent() {
            std::fs::create_dir_all(parent).map_err(io_error)?;
        }
        std::fs::copy(&source, blend).map_err(|error| BlenderError::Checkpoint {
            checkpoint: checkpoint.to_string(),
            action: "restored".to_string(),
            message: error.to_string(),
        })?;
        Ok(())
    }

    /// Whether a checkpoint exists.
    pub fn has(&self, checkpoint: &str) -> bool {
        self.root.join(checkpoint).is_file()
    }
}

/// One operation bound to a locked `.blend` and its rollback checkpoint.
#[derive(Debug)]
pub struct OperationGuard {
    lock: Arc<BlendLock>,
    lease: BlendLease,
    checkpoints: CheckpointStore,
    checkpoint: Option<String>,
    state: OperationState,
}

impl OperationGuard {
    /// Open an operation as the exclusive writer of `blend`. A checkpoint is
    /// taken before any edit when `blend` already exists.
    pub fn open(
        lock: Arc<BlendLock>,
        blend: impl AsRef<Path>,
        operation_id: impl Into<String>,
        checkpoints: CheckpointStore,
    ) -> Result<Self, BlenderError> {
        let blend = blend.as_ref().to_path_buf();
        let operation_id = operation_id.into();
        let lease = lock.acquire(&blend, operation_id)?;
        let mut guard = Self {
            lock,
            lease,
            checkpoints,
            checkpoint: None,
            state: OperationState::Prepared,
        };
        if blend.is_file() {
            let name = format!("{}_pre.blend", guard.lease.operation_id);
            guard.checkpoints.create(&blend, &name)?;
            guard.checkpoint = Some(name);
        }
        Ok(guard)
    }

    pub fn operation_id(&self) -> &str {
        &self.lease.operation_id
    }

    pub fn blend_path(&self) -> &Path {
        &self.lease.path
    }

    pub fn checkpoint(&self) -> Option<&str> {
        self.checkpoint.as_deref()
    }

    pub fn state(&self) -> OperationState {
        self.state
    }

    /// Mark the guarded work as started.
    pub fn begin(&mut self) {
        self.state = OperationState::Running;
    }

    /// Mark success and release the lock without touching the checkpoint.
    pub fn succeed(mut self) {
        self.state = OperationState::Succeeded;
        self.finish();
    }

    /// Roll the `.blend` back to its checkpoint, then release.
    pub fn rollback(mut self, error: &BlenderError) -> Result<(), BlenderError> {
        self.state = match error {
            BlenderError::Cancelled => OperationState::Cancelled,
            _ => OperationState::RolledBack,
        };
        if let Some(checkpoint) = self.checkpoint.clone() {
            self.checkpoints.restore(&checkpoint, &self.lease.path)?;
        }
        self.finish();
        Ok(())
    }

    /// Mark failure without restoring (the caller decided rollback was unsafe).
    pub fn fail(mut self) {
        self.state = OperationState::Failed;
        self.finish();
    }

    fn finish(&mut self) {
        let _ = self.lock.release(&self.lease);
    }
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        // A guard dropped without an explicit terminal call still releases the
        // lock: a leaked lock is worse than a missing state transition.
        let _ = self.lock.release(&self.lease);
    }
}

fn normalize(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn poisoned(error: impl std::fmt::Display) -> BlenderError {
    BlenderError::Io {
        message: format!("operation lock is poisoned: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wind-blender-ops-{name}-{}",
            crate::manifest::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_second_operation_on_the_same_blend_is_refused() {
        let dir = temp_dir("lock");
        let blend = dir.join("asset.blend");
        std::fs::write(&blend, b"blend").unwrap();
        let lock = Arc::new(BlendLock::new());
        let guard = OperationGuard::open(
            lock.clone(),
            &blend,
            "op_1",
            CheckpointStore::new(dir.join("checkpoints")),
        )
        .unwrap();
        assert!(lock.is_locked(&blend));
        assert_eq!(lock.owner(&blend).as_deref(), Some("op_1"));

        let error = OperationGuard::open(
            lock.clone(),
            &blend,
            "op_2",
            CheckpointStore::new(dir.join("checkpoints")),
        )
        .unwrap_err();
        assert_eq!(error.code(), "BLENDER_BLEND_LOCKED");
        assert_eq!(guard.operation_id(), "op_1");

        guard.succeed();
        assert!(!lock.is_locked(&blend));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rollback_restores_the_checkpoint() {
        let dir = temp_dir("rollback");
        let blend = dir.join("asset.blend");
        std::fs::write(&blend, b"original").unwrap();
        let lock = Arc::new(BlendLock::new());
        let checkpoints = CheckpointStore::new(dir.join("checkpoints"));
        let guard = OperationGuard::open(lock.clone(), &blend, "op_1", checkpoints).unwrap();
        std::fs::write(&blend, b"corrupted").unwrap();
        guard
            .rollback(&BlenderError::Timeout { timeout_ms: 1 })
            .unwrap();
        assert_eq!(std::fs::read(&blend).unwrap(), b"original");
        assert!(!lock.is_locked(&blend));
        std::fs::remove_dir_all(dir).ok();
    }
}
