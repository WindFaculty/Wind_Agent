//! Dropping old snapshots and cleaning the store after them.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use serde_json::json;
use windagent_session_api::CheckpointKind;
use windagent_types::{ErrorCode, TurnId, WorkspaceId};

use crate::store::{
    cmp_checkpoint_ids_desc, load_all_metadata, meta_file_path, valid_checkpoint_id,
};
use crate::{CHECKPOINT_REFS_SUBDIR, CheckpointError, CheckpointManager, CheckpointMeta};

impl CheckpointManager {
    /// Runs retention and prunes unreachable objects synchronously (exposed for
    /// tests and maintenance; normal turns run `git gc` in the background).
    pub async fn prune_and_gc_now(
        self: &Arc<Self>,
        workspace_id: &WorkspaceId,
        keep_turns: usize,
        keep_rescues: usize,
    ) -> Result<usize, CheckpointError> {
        let ws_id = workspace_id.clone();
        let lock = self.lock_for(&ws_id);
        let _guard = lock.lock().await;
        let manager = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let deleted =
                manager.prune_expired_metadata_locked(&ws_id, keep_turns, keep_rescues)?;
            if deleted > 0 {
                let store = manager.store_dir(&ws_id)?;
                manager.run_gc_locked(&store)?;
            }
            Ok(deleted)
        })
        .await
        .map_err(|error| CheckpointError::Failed(error.to_string()))?
    }

    /// Waits for any background `git gc` task currently queued for `workspace_id`.
    pub async fn wait_for_gc(&self, workspace_id: &WorkspaceId) {
        let handle = {
            let mut tasks = self
                .gc_tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tasks.remove(workspace_id)
        };
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }

    pub(crate) fn schedule_background_gc(self: &Arc<Self>, workspace_id: &WorkspaceId) {
        if self.shutdown.is_cancelled() {
            return;
        }
        let manager = Arc::clone(self);
        let ws_id = workspace_id.clone();
        let handle = tokio::spawn(async move {
            let lock = manager.lock_for(&ws_id);
            let _guard = lock.lock().await;
            if manager.shutdown.is_cancelled() {
                return;
            }
            let Ok(store) = manager.store_dir(&ws_id) else {
                return;
            };
            let manager_clone = Arc::clone(&manager);
            let res =
                tokio::task::spawn_blocking(move || manager_clone.run_gc_locked(&store)).await;
            if let Ok(Err(error)) = res {
                manager.log.log(
                    "checkpoint_gc_failed",
                    json!({ "workspace_id": ws_id.as_str(), "error": error.to_string() }),
                );
            }
        });
        let mut tasks = self
            .gc_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(prev) = tasks.insert(workspace_id.clone(), handle) {
            // Let the previous handle finish cleanly or drop handle (it is detached
            // and serialized by `lock_for`).
            drop(prev);
        }
    }

    pub(crate) fn prune_expired_metadata_locked(
        &self,
        workspace_id: &WorkspaceId,
        keep_turns: usize,
        keep_rescues: usize,
    ) -> Result<usize, CheckpointError> {
        let store = self.store_dir(workspace_id)?;
        let items = load_all_metadata(&store, workspace_id)?;
        if items.is_empty() {
            return Ok(0);
        }

        let mut rescues: Vec<&CheckpointMeta> = Vec::new();
        let mut turns: HashMap<TurnId, Vec<&CheckpointMeta>> = HashMap::new();

        for item in &items {
            match item.kind {
                CheckpointKind::Rescue => rescues.push(item),
                CheckpointKind::TurnStart | CheckpointKind::TurnEnd => {
                    turns.entry(item.turn_id.clone()).or_default().push(item);
                }
            }
        }

        let mut to_delete: Vec<&CheckpointMeta> = Vec::new();

        rescues.sort_by(|a, b| {
            b.created_ms
                .cmp(&a.created_ms)
                .then_with(|| cmp_checkpoint_ids_desc(&a.checkpoint_id, &b.checkpoint_id))
        });
        if rescues.len() > keep_rescues {
            to_delete.extend(rescues.into_iter().skip(keep_rescues));
        }

        let mut turn_groups: Vec<(u64, String, Vec<&CheckpointMeta>)> = turns
            .into_values()
            .map(|group| {
                let newest_ms = group.iter().map(|m| m.created_ms).max().unwrap_or(0);
                let newest_id = group
                    .iter()
                    .map(|m| m.checkpoint_id.as_str())
                    .max()
                    .unwrap_or("")
                    .to_string();
                (newest_ms, newest_id, group)
            })
            .collect();
        turn_groups.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| cmp_checkpoint_ids_desc(&a.1, &b.1))
        });
        if turn_groups.len() > keep_turns {
            for (_, _, group) in turn_groups.into_iter().skip(keep_turns) {
                to_delete.extend(group);
            }
        }

        let deleted = to_delete.len();
        if deleted == 0 {
            return Ok(0);
        }
        let mut commands = String::new();
        for meta in &to_delete {
            use std::fmt::Write as _;
            if !valid_checkpoint_id(&meta.checkpoint_id) {
                return Err(CheckpointError::Code(ErrorCode::InvalidParams));
            }
            let _ = writeln!(
                commands,
                "delete refs/{CHECKPOINT_REFS_SUBDIR}/{}",
                meta.checkpoint_id
            );
        }
        let mut child = self
            .base_git_cmd(&store)
            .args(["update-ref", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        let sent = child
            .stdin
            .take()
            .expect("piped update-ref stdin")
            .write_all(commands.as_bytes());
        let out = child
            .wait_with_output()
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !out.status.success() {
            return Err(CheckpointError::Failed(format!(
                "git update-ref failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        sent.map_err(|error| CheckpointError::Failed(error.to_string()))?;
        for meta in to_delete {
            let meta_path = meta_file_path(&store, &meta.checkpoint_id);
            let _ = fs::remove_file(meta_path);
        }
        Ok(deleted)
    }

    pub(crate) fn run_gc_locked(&self, store: &Path) -> Result<(), CheckpointError> {
        if !store.join("HEAD").exists() {
            return Ok(());
        }
        self.ensure_git_available()?;
        let out = self
            .git_bare(store, &["gc", "--prune=now", "--quiet"])
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !out.status.success() {
            return Err(CheckpointError::Failed(format!(
                "git gc failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(())
    }
}
