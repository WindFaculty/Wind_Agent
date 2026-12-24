//! Writing the files of a snapshot back into the workspace.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::{fs, io};

use windagent_session_api::{CheckpointFileStatus, CheckpointKind};
use windagent_types::{ErrorCode, SessionId};
use windagent_workspace::Workspace;

use crate::store::{is_lock_io_error, load_meta, write_meta};
use crate::{CheckpointError, CheckpointManager, INITIALIZED_MARKER_NAME, RestoreFilesOutcome};

impl CheckpointManager {
    /// Validates `files` (when provided), captures a rescue checkpoint, and
    /// restores either all files or the selected files from `checkpoint_id`.
    #[allow(clippy::too_many_arguments)]
    pub async fn restore_files(
        self: &Arc<Self>,
        workspace: &Arc<Workspace>,
        checkpoint_id: &str,
        rescue_session_id: &SessionId,
        rescue_seq: u64,
        files: Option<&[String]>,
        restore_files_to_disk: bool,
        max_untracked_bytes: u64,
    ) -> Result<RestoreFilesOutcome, CheckpointError> {
        let ws_id = workspace.id().clone();
        let lock = self.lock_for(&ws_id);
        let guard = lock.lock_owned().await;

        let manager = Arc::clone(self);
        let ws = Arc::clone(workspace);
        let checkpoint_id = checkpoint_id.to_string();
        let rescue_session_id = rescue_session_id.clone();
        let files = files.map(|slice| slice.to_vec());
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            manager.restore_locked(
                &ws,
                &checkpoint_id,
                &rescue_session_id,
                rescue_seq,
                files.as_deref(),
                restore_files_to_disk,
                max_untracked_bytes,
            )
        })
        .await
        .map_err(|error| CheckpointError::Failed(error.to_string()))?
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn restore_locked(
        &self,
        workspace: &Workspace,
        checkpoint_id: &str,
        rescue_session_id: &SessionId,
        rescue_seq: u64,
        files: Option<&[String]>,
        restore_files_to_disk: bool,
        max_untracked_bytes: u64,
    ) -> Result<RestoreFilesOutcome, CheckpointError> {
        self.ensure_git_available()?;
        let store = self.store_dir(workspace.id())?;
        let target = load_meta(&store, workspace.id(), checkpoint_id)?;

        let normalized_files = if let Some(requested) = files {
            if requested.is_empty() {
                return Err(CheckpointError::Code(ErrorCode::InvalidParams));
            }
            let mut normalized = Vec::with_capacity(requested.len());
            let mut seen = HashSet::new();
            for raw in requested {
                let norm = normalize_rel_path(raw)
                    .ok_or(CheckpointError::Code(ErrorCode::InvalidParams))?;
                if seen.insert(norm.clone()) {
                    normalized.push(norm);
                }
            }
            // Validate every path exists in target tree OR exists in the working tree
            // (or snapshot index) before taking the rescue checkpoint.
            let target_entries = self.list_tree(&store, &target.tree)?;
            let wt_tree = if store.join(INITIALIZED_MARKER_NAME).exists() {
                let (wt_tree, _) =
                    self.capture_tree_only(workspace, &store, max_untracked_bytes, false, None)?;
                Some(self.list_tree(&store, &wt_tree)?)
            } else {
                None
            };
            for path in &normalized {
                let in_target = target_entries.contains_key(path);
                let in_working = wt_tree
                    .as_ref()
                    .is_some_and(|entries| entries.contains_key(path));
                if !in_target && !in_working {
                    return Err(CheckpointError::Code(ErrorCode::InvalidParams));
                }
            }
            Some((normalized, target_entries))
        } else {
            None
        };

        // Always take a rescue checkpoint right before any restore.
        let mut rescue = self.capture_locked(
            workspace,
            rescue_session_id,
            &target.turn_id,
            CheckpointKind::Rescue,
            rescue_seq,
            max_untracked_bytes,
            None,
        )?;

        if !restore_files_to_disk {
            return Ok(RestoreFilesOutcome {
                rescue,
                restored_paths: Vec::new(),
            });
        }

        let mut writes: Vec<(String, String)> = Vec::new();
        let mut deletes: Vec<String> = Vec::new();

        if let Some((requested, target_entries)) = normalized_files {
            let rescue_entries = self.list_tree(&store, &rescue.tree)?;
            for path in requested {
                match target_entries.get(&path) {
                    Some(target_entry) => {
                        if target_entry.mode == "160000" {
                            continue;
                        }
                        let unchanged = rescue_entries.get(&path).is_some_and(|cur| {
                            cur.oid == target_entry.oid && cur.mode == target_entry.mode
                        });
                        if !unchanged {
                            writes.push((path.clone(), target_entry.oid.clone()));
                        }
                    }
                    None => {
                        if let Some(cur) = rescue_entries.get(&path)
                            && cur.mode != "160000"
                        {
                            deletes.push(path.clone());
                        }
                    }
                }
            }
        } else {
            let raw_diffs = self.diff_tree_raw(&store, &rescue.tree, &target.tree)?;
            for entry in raw_diffs {
                if entry.src_mode == "160000" || entry.dst_mode == "160000" {
                    continue;
                }
                match entry.status {
                    CheckpointFileStatus::Added | CheckpointFileStatus::Modified => {
                        writes.push((entry.path.clone(), entry.dst_oid));
                    }
                    CheckpointFileStatus::Deleted => {
                        deletes.push(entry.path.clone());
                    }
                }
            }
        }

        let root = workspace.root();
        let mut skipped = Vec::new();
        let mut touched_paths = self.cat_file_batch(&store, root, writes, &mut skipped)?;

        for rel_path in deletes {
            let Some(full_path) = safe_restore_path(root, &rel_path)? else {
                skipped.push(rel_path);
                continue;
            };
            match fs::remove_file(&full_path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(map_fs_io_error(&rel_path, error)),
            }
            prune_empty_parents(root, &full_path);
            touched_paths.push(rel_path);
        }

        if !skipped.is_empty() {
            rescue.skipped_files.extend(skipped);
            rescue.skipped_files.sort();
            rescue.skipped_files.dedup();
            rescue.ignored_skipped = rescue.skipped_files.len() as u64;
            write_meta(&store, &rescue)?;
        }

        Ok(RestoreFilesOutcome {
            rescue,
            restored_paths: touched_paths,
        })
    }
}

pub(crate) fn normalize_rel_path(raw: &str) -> Option<String> {
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for component in Path::new(trimmed).components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_str()?;
                if s.is_empty() {
                    continue;
                }
                parts.push(s);
            }
            Component::CurDir => continue,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    if parts[0].eq_ignore_ascii_case(".git") || parts[0].eq_ignore_ascii_case(".windagent") {
        return None;
    }
    Some(parts.join("/"))
}

pub(crate) fn join_rel_path(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for segment in rel.split('/') {
        if !segment.is_empty() {
            out.push(segment);
        }
    }
    out
}

pub(crate) fn safe_restore_path(
    root: &Path,
    rel: &str,
) -> Result<Option<PathBuf>, CheckpointError> {
    if !rel.split('/').all(|segment| {
        matches!(
            Path::new(segment).components().next(),
            Some(Component::Normal(part)) if part == segment
        )
    }) {
        return Ok(None);
    }
    if is_reparse_point(&fs::symlink_metadata(root).map_err(|error| map_fs_io_error(rel, error))?) {
        return Ok(None);
    }
    let full_path = join_rel_path(root, rel);
    let Ok(relative) = full_path.strip_prefix(root) else {
        return Ok(None);
    };
    let mut current = root.to_path_buf();
    let mut parent = root.to_path_buf();
    let mut components = relative.components().peekable();
    while let Some(Component::Normal(part)) = components.next() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if is_reparse_point(&meta) => return Ok(None),
            Ok(_) if components.peek().is_some() => parent.clone_from(&current),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(map_fs_io_error(rel, error)),
        }
    }
    let resolved = parent
        .canonicalize()
        .map_err(|error| map_fs_io_error(rel, error))?;
    Ok(resolved.starts_with(root).then_some(full_path))
}

pub(crate) fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

pub(crate) fn prune_empty_parents(workspace_root: &Path, removed_file: &Path) {
    let mut cursor = removed_file.parent();
    while let Some(dir) = cursor {
        if dir == workspace_root {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cursor = dir.parent();
    }
}

pub(crate) fn map_fs_io_error(rel_path: &str, error: std::io::Error) -> CheckpointError {
    if is_lock_io_error(&error) {
        CheckpointError::Code(ErrorCode::FileLocked {
            path: rel_path.to_string(),
        })
    } else {
        CheckpointError::Failed(format!("{rel_path}: {error}"))
    }
}
