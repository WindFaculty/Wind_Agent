//! Taking a snapshot.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use windagent_clock::now_ms;
use windagent_session_api::{CheckpointKind, CheckpointSettings};
use windagent_types::{ErrorCode, SessionId, TurnId};
use windagent_workspace::Workspace;

use crate::git::map_git_failure;
use crate::restore::join_rel_path;
use crate::store::{
    cleanup_stale_temp_indexes, find_paired_turn_start, increment_counter, is_lock_io_error,
    replace_file, write_meta_and_ref,
};
use crate::{
    CHECKPOINT_REFS_SUBDIR, CheckpointError, CheckpointManager, CheckpointMeta,
    EMPTY_GITCONFIG_NAME, INITIALIZED_MARKER_NAME, ITEMS_DIR_NAME, META_DIR_NAME,
};

impl CheckpointManager {
    /// Captures a checkpoint for `workspace` (`turn_start`, `turn_end`, or `rescue`).
    pub async fn capture(
        self: &Arc<Self>,
        workspace: &Arc<Workspace>,
        session_id: &SessionId,
        turn_id: &TurnId,
        kind: CheckpointKind,
        seq: u64,
        settings: &CheckpointSettings,
    ) -> Result<Option<CheckpointMeta>, CheckpointError> {
        self.capture_cancellable(
            workspace,
            session_id,
            turn_id,
            kind,
            seq,
            settings,
            &CancellationToken::new(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    /// [`CheckpointManager::capture`], given up when `cancel` fires.
    pub async fn capture_cancellable(
        self: &Arc<Self>,
        workspace: &Arc<Workspace>,
        session_id: &SessionId,
        turn_id: &TurnId,
        kind: CheckpointKind,
        seq: u64,
        settings: &CheckpointSettings,
        cancel: &CancellationToken,
    ) -> Result<Option<CheckpointMeta>, CheckpointError> {
        if kind != CheckpointKind::Rescue && !settings.enabled {
            return Ok(None);
        }
        let ws_id = workspace.id().clone();
        let lock = self.lock_for(&ws_id);
        let guard = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(None),
            () = self.shutdown.cancelled() => return Ok(None),
            guard = lock.lock_owned() => guard,
        };

        let manager = Arc::clone(self);
        let ws = Arc::clone(workspace);
        let session_id = session_id.clone();
        let turn_id = turn_id.clone();
        let settings = settings.clone();
        let capture_cancel = cancel.clone();
        let task = tokio::task::spawn_blocking(move || {
            // Keep the workspace serialized if the async caller stops waiting.
            let _guard = guard;
            let meta = manager.capture_locked(
                &ws,
                &session_id,
                &turn_id,
                kind,
                seq,
                settings.max_untracked_bytes.get(),
                Some(&capture_cancel),
            )?;
            let deleted = if kind == CheckpointKind::TurnEnd
                && manager
                    .check_capture_cancelled(Some(&capture_cancel))
                    .is_ok()
            {
                manager.prune_expired_metadata_locked(
                    ws.id(),
                    settings.keep_turns.get() as usize,
                    settings.keep_rescues.get() as usize,
                )?
            } else {
                0
            };
            Ok::<_, CheckpointError>((meta, deleted))
        });
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(None),
            () = self.shutdown.cancelled() => return Ok(None),
            result = task => result.map_err(|error| CheckpointError::Failed(error.to_string()))?,
        };
        let (meta, deleted_for_gc) = match result {
            Err(CheckpointError::Cancelled) => return Ok(None),
            result => result?,
        };

        if deleted_for_gc > 0 {
            self.schedule_background_gc(&ws_id);
        }
        Ok(Some(meta))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn capture_locked(
        &self,
        workspace: &Workspace,
        session_id: &SessionId,
        turn_id: &TurnId,
        kind: CheckpointKind,
        seq: u64,
        max_untracked_bytes: u64,
        cancel: Option<&CancellationToken>,
    ) -> Result<CheckpointMeta, CheckpointError> {
        self.check_capture_cancelled(cancel)?;
        let store = self.ensure_store_initialized(workspace, cancel)?;
        let (tree, skipped_files) =
            self.capture_tree_only(workspace, &store, max_untracked_bytes, true, cancel)?;
        self.check_capture_cancelled(cancel)?;

        let paired_meta = if kind == CheckpointKind::TurnEnd {
            find_paired_turn_start(&store, workspace.id(), session_id, turn_id)?
        } else {
            None
        };
        let files_changed = match &paired_meta {
            Some(start_meta) => self.count_tree_diff(&store, &start_meta.tree, &tree)?,
            None => 0,
        };

        self.check_capture_cancelled(cancel)?;
        let next_num = increment_counter(&store)?;
        let checkpoint_id = format!("cp-{}-{next_num:06}", workspace.id().as_str());
        let created_ms = u64::try_from(now_ms()).unwrap_or(0);
        let meta = CheckpointMeta {
            checkpoint_id: checkpoint_id.clone(),
            workspace_id: workspace.id().clone(),
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            kind,
            created_ms,
            tree: tree.clone(),
            seq,
            files_changed,
            ignored_skipped: skipped_files.len() as u64,
            skipped_files,
            paired_checkpoint_id: paired_meta.map(|m| m.checkpoint_id),
        };
        write_meta_and_ref(&store, &meta)?;
        Ok(meta)
    }

    pub(crate) fn check_capture_cancelled(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), CheckpointError> {
        if cancel.is_some_and(|token| token.is_cancelled() || self.shutdown.is_cancelled()) {
            return Err(CheckpointError::Cancelled);
        }
        Ok(())
    }

    pub(crate) fn ensure_store_initialized(
        &self,
        workspace: &Workspace,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, CheckpointError> {
        self.ensure_git_available()?;
        self.check_capture_cancelled(cancel)?;
        let store = self.store_dir(workspace.id())?;
        let marker = store.join(INITIALIZED_MARKER_NAME);
        let empty_cfg = store.join(EMPTY_GITCONFIG_NAME);
        if marker.exists() && empty_cfg.exists() {
            return Ok(store);
        }

        fs::create_dir_all(store.join("info"))
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        fs::create_dir_all(store.join("refs").join(CHECKPOINT_REFS_SUBDIR))
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        fs::create_dir_all(store.join(META_DIR_NAME).join(ITEMS_DIR_NAME))
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !empty_cfg.exists() {
            fs::write(&empty_cfg, b"")
                .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        }

        if !store.join("HEAD").exists() {
            let output = self
                .git_bare(&store, &["init", "--bare", "--quiet"])
                .map_err(|error| CheckpointError::Failed(error.to_string()))?;
            if !output.status.success() {
                return Err(CheckpointError::Failed(format!(
                    "git init failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
        }

        // Write attributes and exclude BEFORE the first `add` so CRLF/LF stays byte-identical.
        fs::write(store.join("info").join("attributes"), b"* -text\n")
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        fs::write(store.join("info").join("exclude"), b".windagent/\n")
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;

        for (key, value) in [
            ("core.autocrlf", "false"),
            ("core.eol", "lf"),
            ("core.safecrlf", "false"),
            ("core.longpaths", "true"),
            ("core.quotePath", "false"),
            ("core.symlinks", "false"),
            ("core.fsmonitor", "false"),
            ("core.splitIndex", "false"),
            ("gc.auto", "0"),
        ] {
            self.check_capture_cancelled(cancel)?;
            let _ = self.git_bare(&store, &["config", key, value]);
        }

        // One-time renormalize if an index already existed prior to `* -text`.
        let index_path = store.join("index");
        if index_path.exists() {
            let _ = self.run_git_worktree(
                &store,
                workspace.display_root(),
                &index_path,
                &["add", "--renormalize", "."],
                None,
                cancel,
            );
        }

        self.check_capture_cancelled(cancel)?;
        cleanup_stale_temp_indexes(&store);
        fs::write(&marker, b"1").map_err(|error| CheckpointError::Failed(error.to_string()))?;
        Ok(store)
    }

    pub(crate) fn capture_tree_only(
        &self,
        workspace: &Workspace,
        store: &Path,
        max_untracked_bytes: u64,
        persist_index: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<(String, Vec<String>), CheckpointError> {
        let persistent_index = store.join("index");
        let temp_index = store.join(format!("index.tmp.{}", uuid::Uuid::new_v4()));
        if persistent_index.exists() {
            let _ = fs::copy(&persistent_index, &temp_index);
        }

        let attempt =
            self.stage_and_write_tree(workspace, store, &temp_index, max_untracked_bytes, cancel);
        let result = match attempt {
            Ok(ok) => Ok(ok),
            Err(CheckpointError::Failed(ref msg))
                if persistent_index.exists()
                    && (msg.contains("index file")
                        || msg.contains("bad signature")
                        || msg.contains("corrupt")) =>
            {
                let _ = fs::remove_file(&temp_index);
                self.stage_and_write_tree(
                    workspace,
                    store,
                    &temp_index,
                    max_untracked_bytes,
                    cancel,
                )
            }
            Err(err) => Err(err),
        };
        let result = result.and_then(|snapshot| {
            self.check_capture_cancelled(cancel)?;
            Ok(snapshot)
        });

        match result {
            Ok((tree, skipped)) => {
                if persist_index {
                    if let Err(error) = replace_file(&temp_index, &persistent_index) {
                        let _ = fs::remove_file(&temp_index);
                        return Err(CheckpointError::Failed(format!(
                            "failed to persist checkpoint index: {error}"
                        )));
                    }
                } else {
                    let _ = fs::remove_file(&temp_index);
                }
                Ok((tree, skipped))
            }
            Err(err) => {
                let _ = fs::remove_file(&temp_index);
                Err(err)
            }
        }
    }

    pub(crate) fn stage_and_write_tree(
        &self,
        workspace: &Workspace,
        store: &Path,
        index_path: &Path,
        max_untracked_bytes: u64,
        cancel: Option<&CancellationToken>,
    ) -> Result<(String, Vec<String>), CheckpointError> {
        self.check_capture_cancelled(cancel)?;
        let work_tree = workspace.display_root();
        let ls_out = self
            .run_git_worktree(
                store,
                work_tree,
                index_path,
                &["ls-files", "--others", "--exclude-standard", "-z"],
                None,
                cancel,
            )
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !ls_out.status.success() {
            let stderr = String::from_utf8_lossy(&ls_out.stderr).trim().to_string();
            return Err(map_git_failure(stderr));
        }

        let mut skipped_files = Vec::new();
        for raw_path in ls_out.stdout.split(|byte| *byte == 0) {
            self.check_capture_cancelled(cancel)?;
            if raw_path.is_empty() {
                continue;
            }
            let rel = String::from_utf8_lossy(raw_path).into_owned();
            let full = join_rel_path(workspace.root(), &rel);
            match fs::metadata(&full) {
                Ok(meta) if meta.is_file() && meta.len() > max_untracked_bytes => {
                    skipped_files.push(rel);
                }
                Ok(_) => {}
                Err(error) if is_lock_io_error(&error) => {
                    return Err(CheckpointError::Code(ErrorCode::FileLocked { path: rel }));
                }
                Err(_) => {}
            }
        }

        self.check_capture_cancelled(cancel)?;
        let add_out = if skipped_files.is_empty() {
            self.run_git_worktree(
                store,
                work_tree,
                index_path,
                &["add", "-A", "--", "."],
                None,
                cancel,
            )
        } else {
            let mut pathspec = Vec::from(b".\0".as_slice());
            for rel in &skipped_files {
                pathspec.extend_from_slice(b":(literal,exclude)");
                pathspec.extend_from_slice(rel.as_bytes());
                pathspec.push(0);
            }
            self.run_git_worktree(
                store,
                work_tree,
                index_path,
                &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
                Some(&pathspec),
                cancel,
            )
        }
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;

        if !add_out.status.success() {
            let stderr = String::from_utf8_lossy(&add_out.stderr).trim().to_string();
            return Err(map_git_failure(stderr));
        }

        self.check_capture_cancelled(cancel)?;
        let write_out = self
            .run_git_worktree(store, work_tree, index_path, &["write-tree"], None, cancel)
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !write_out.status.success() {
            let stderr = String::from_utf8_lossy(&write_out.stderr)
                .trim()
                .to_string();
            return Err(map_git_failure(stderr));
        }
        let tree = String::from_utf8_lossy(&write_out.stdout)
            .trim()
            .to_string();
        if tree.is_empty() {
            return Err(CheckpointError::Failed(
                "git write-tree returned empty tree hash".to_string(),
            ));
        }
        Ok((tree, skipped_files))
    }
}
