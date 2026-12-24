//! What changed between a snapshot and another one, or the files now.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use windagent_session_api::{CheckpointDiffFile, CheckpointFileStatus, CheckpointKind};
use windagent_types::{ErrorCode, SafeU64};
use windagent_workspace::Workspace;

use crate::store::{find_paired_turn_start, load_meta};
use crate::{CheckpointError, CheckpointManager, RawDiffEntry};

impl CheckpointManager {
    /// Computes diff between `against` (base) and `checkpoint_id` (target).
    pub async fn diff(
        self: &Arc<Self>,
        workspace: &Arc<Workspace>,
        checkpoint_id: &str,
        against: Option<&str>,
        max_untracked_bytes: u64,
    ) -> Result<Vec<CheckpointDiffFile>, CheckpointError> {
        let ws_id = workspace.id().clone();
        let lock = self.lock_for(&ws_id);
        let _guard = lock.lock().await;

        let manager = Arc::clone(self);
        let ws = Arc::clone(workspace);
        let checkpoint_id = checkpoint_id.to_string();
        let against = against.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            manager.diff_locked(&ws, &checkpoint_id, against.as_deref(), max_untracked_bytes)
        })
        .await
        .map_err(|error| CheckpointError::Failed(error.to_string()))?
    }

    pub(crate) fn diff_locked(
        &self,
        workspace: &Workspace,
        checkpoint_id: &str,
        against: Option<&str>,
        max_untracked_bytes: u64,
    ) -> Result<Vec<CheckpointDiffFile>, CheckpointError> {
        self.ensure_git_available()?;
        let store = self.store_dir(workspace.id())?;
        let target = load_meta(&store, workspace.id(), checkpoint_id)?;

        let base_tree = match against {
            None => match target.kind {
                CheckpointKind::TurnEnd => {
                    let paired = match &target.paired_checkpoint_id {
                        Some(paired_id) => load_meta(&store, workspace.id(), paired_id)?,
                        None => find_paired_turn_start(
                            &store,
                            workspace.id(),
                            &target.session_id,
                            &target.turn_id,
                        )?
                        .ok_or(CheckpointError::Code(ErrorCode::NotFound))?,
                    };
                    paired.tree
                }
                CheckpointKind::TurnStart | CheckpointKind::Rescue => {
                    let store = self.ensure_store_initialized(workspace, None)?;
                    let (wt_tree, _) = self.capture_tree_only(
                        workspace,
                        &store,
                        max_untracked_bytes,
                        false,
                        None,
                    )?;
                    wt_tree
                }
            },
            Some("working_tree") => {
                let store = self.ensure_store_initialized(workspace, None)?;
                let (wt_tree, _) =
                    self.capture_tree_only(workspace, &store, max_untracked_bytes, false, None)?;
                wt_tree
            }
            Some(other_id) => {
                let other = load_meta(&store, workspace.id(), other_id)?;
                other.tree
            }
        };

        self.compute_tree_diff(&store, &base_tree, &target.tree)
    }

    pub(crate) fn count_tree_diff(
        &self,
        store: &Path,
        base_tree: &str,
        target_tree: &str,
    ) -> Result<u64, CheckpointError> {
        if base_tree == target_tree {
            return Ok(0);
        }
        let entries = self.diff_tree_raw(store, base_tree, target_tree)?;
        Ok(entries.len() as u64)
    }

    pub(crate) fn compute_tree_diff(
        &self,
        store: &Path,
        base_tree: &str,
        target_tree: &str,
    ) -> Result<Vec<CheckpointDiffFile>, CheckpointError> {
        if base_tree == target_tree {
            return Ok(Vec::new());
        }
        let raw_entries = self.diff_tree_raw(store, base_tree, target_tree)?;
        let numstats = self.diff_tree_numstat(store, base_tree, target_tree)?;
        let mut files: Vec<CheckpointDiffFile> = raw_entries
            .into_iter()
            .map(|entry| {
                let (added, removed) = numstats.get(&entry.path).copied().unwrap_or((0, 0));
                CheckpointDiffFile {
                    path: entry.path,
                    status: entry.status,
                    added: SafeU64::saturating(added),
                    removed: SafeU64::saturating(removed),
                }
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    pub(crate) fn diff_tree_raw(
        &self,
        store: &Path,
        base_tree: &str,
        target_tree: &str,
    ) -> Result<Vec<RawDiffEntry>, CheckpointError> {
        let out = self
            .git_bare(
                store,
                &[
                    "diff-tree",
                    "-r",
                    "--no-renames",
                    "--raw",
                    "-z",
                    base_tree,
                    target_tree,
                ],
            )
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !out.status.success() {
            return Err(CheckpointError::Failed(format!(
                "git diff-tree --raw failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let mut entries = Vec::new();
        let mut parts = out.stdout.split(|byte| *byte == 0);
        while let Some(header) = parts.next() {
            if header.is_empty() {
                continue;
            }
            let Some(path_bytes) = parts.next() else {
                break;
            };
            let header_str = String::from_utf8_lossy(header);
            let trimmed = header_str.strip_prefix(':').unwrap_or(header_str.as_ref());
            let cols: Vec<&str> = trimmed.split_whitespace().collect();
            if cols.len() < 5 {
                continue;
            }
            let status = match cols[4].chars().next() {
                Some('A') => CheckpointFileStatus::Added,
                Some('D') => CheckpointFileStatus::Deleted,
                _ => CheckpointFileStatus::Modified,
            };
            entries.push(RawDiffEntry {
                src_mode: cols[0].to_string(),
                dst_mode: cols[1].to_string(),
                _src_oid: cols[2].to_string(),
                dst_oid: cols[3].to_string(),
                status,
                path: String::from_utf8_lossy(path_bytes).into_owned(),
            });
        }
        Ok(entries)
    }

    pub(crate) fn diff_tree_numstat(
        &self,
        store: &Path,
        base_tree: &str,
        target_tree: &str,
    ) -> Result<HashMap<String, (u64, u64)>, CheckpointError> {
        let out = self
            .git_bare(
                store,
                &[
                    "diff-tree",
                    "-r",
                    "--no-renames",
                    "--numstat",
                    "-z",
                    base_tree,
                    target_tree,
                ],
            )
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !out.status.success() {
            return Err(CheckpointError::Failed(format!(
                "git diff-tree --numstat failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let mut stats = HashMap::new();
        for chunk in out.stdout.split(|byte| *byte == 0) {
            if chunk.is_empty() {
                continue;
            }
            let line = String::from_utf8_lossy(chunk);
            let mut fields = line.splitn(3, '\t');
            let Some(added_str) = fields.next() else {
                continue;
            };
            let Some(removed_str) = fields.next() else {
                continue;
            };
            let Some(path) = fields.next() else {
                continue;
            };
            let added = added_str.parse::<u64>().unwrap_or(0);
            let removed = removed_str.parse::<u64>().unwrap_or(0);
            stats.insert(path.to_string(), (added, removed));
        }
        Ok(stats)
    }
}
