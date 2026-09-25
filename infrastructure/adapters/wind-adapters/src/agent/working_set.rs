//! P19.3 durable working-set store: SQLite persistence behind the agent port.
//!
//! The store maps the agent-facing working-set view onto the context-engine
//! snapshot, revalidates captured content hashes against the workspace on
//! load and invalidates entries that moved while the turn was suspended.

use crate::agent::context::{working_set_parts, working_set_to_view};
use crate::persistence::{WorkingSetRepository, WorkingSetRow};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use wind_agent::ports::working_set_store::WorkingSetStore;
use wind_agent::ContextWorkingSet;
use wind_context::{ContentHash, TaskScope, WorkingSet, WorkingSetSnapshot};
use wind_kernel::{Clock, ErrorCode, RuntimeError, TurnId};
use wind_platform::database::Storage;

/// SQLite-backed durable working set (one row per turn).
pub struct StorageWorkingSetStore {
    storage: Arc<Storage>,
    clock: Arc<dyn Clock>,
    /// Workspace root used to revalidate captured hashes on load. `None`
    /// disables revalidation (the stored state is returned as-is).
    workspace_root: Option<PathBuf>,
}

impl StorageWorkingSetStore {
    pub fn new(
        storage: Arc<Storage>,
        clock: Arc<dyn Clock>,
        workspace_root: Option<PathBuf>,
    ) -> Self {
        Self {
            storage,
            clock,
            workspace_root,
        }
    }
}

impl WorkingSetStore for StorageWorkingSetStore {
    fn load(&self, turn_id: &TurnId) -> Result<Option<ContextWorkingSet>, RuntimeError> {
        let row = self
            .storage
            .read(|conn| WorkingSetRepository.get(conn, turn_id))
            .map_err(|error| error.to_runtime("corr_agent"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let snapshot: WorkingSetSnapshot = serde_json::from_str(&row.payload).map_err(|error| {
            RuntimeError::new(
                ErrorCode::StorageError,
                format!("working set payload for {turn_id} is not valid JSON: {error}"),
                "corr_agent",
            )
        })?;
        let mut working_set = WorkingSet::restore(snapshot).map_err(|error| {
            RuntimeError::new(
                ErrorCode::StorageError,
                format!("working set snapshot rejected: {error}"),
                "corr_agent",
            )
        })?;
        if let Some(root) = &self.workspace_root {
            let owner = working_set.task().clone();
            let invalidation = working_set
                .revalidate(&owner, &mut |path| current_hash(root, path))
                .map_err(|error| {
                    RuntimeError::new(
                        ErrorCode::Internal,
                        format!("working set revalidation failed: {error}"),
                        "corr_agent",
                    )
                })?;
            if !invalidation.is_empty() {
                tracing::info!(
                    component = "wind-adapters",
                    event = "working_set.revalidated",
                    turn_id = turn_id.as_str(),
                    stale_files = invalidation.stale_files.len() as u64,
                    missing_files = invalidation.missing_files.len() as u64,
                    "stale working-set entries invalidated after restart"
                );
            }
        }
        Ok(Some(working_set_to_view(&working_set)))
    }

    fn save(&self, turn_id: &TurnId, working_set: &ContextWorkingSet) -> Result<(), RuntimeError> {
        let task = TaskScope::new(turn_id.as_str(), "");
        let snapshot = WorkingSet::from_parts(task, working_set_parts(working_set)).snapshot();
        let payload = serde_json::to_string(&snapshot).map_err(|error| {
            RuntimeError::new(
                ErrorCode::Internal,
                format!("working set serialization failed: {error}"),
                "corr_agent",
            )
        })?;
        let row = WorkingSetRow {
            turn_id: turn_id.clone(),
            schema_version: snapshot.schema_version,
            effect_revision: snapshot.effect_revision,
            payload,
            updated_at: self.clock.now(),
        };
        self.storage
            .commit(move |tx| WorkingSetRepository.upsert(tx, &row))
            .map_err(|error| error.to_runtime("corr_agent"))
    }
}

/// Hash a stored workspace-relative path. Absolute paths and parent-directory
/// escapes are never revalidated: an unverifiable entry is conservatively
/// invalidated by the caller's `None`.
fn current_hash(root: &Path, path: &str) -> Option<ContentHash> {
    let relative = Path::new(path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return None;
    }
    wind_workspace::hash_file(&root.join(relative))
        .ok()
        .flatten()
        .and_then(|hash| ContentHash::new(hash).ok())
}
