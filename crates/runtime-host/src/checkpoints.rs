//! Per-workspace isolated git snapshot store, capture, diff, restore and
//! retention (DES-G5-210, DES-G5-211, DES-G5-012, ADR-G5-008).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use windagent_agent::{CapturedCheckpoint, CheckpointService};
use windagent_session_api::{
    CheckpointDiffFile, CheckpointFileStatus, CheckpointKind, CheckpointSettings, CheckpointSummary,
};
use windagent_store::{AuditKind, AuditLog, AuditRecord, ProfileRoot, now_ms};
use windagent_types::{ErrorCode, SafeU64, SessionId, TurnId, WorkspaceId};
use windagent_workspace::Workspace;

use crate::base::log::HostLog;

pub(crate) mod ops;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const STORE_DIR_NAME: &str = "store";
const META_DIR_NAME: &str = "windagent_meta";
const ITEMS_DIR_NAME: &str = "items";
const COUNTER_FILE_NAME: &str = "counter";
const EMPTY_GITCONFIG_NAME: &str = "empty.gitconfig";
const INITIALIZED_MARKER_NAME: &str = "windagent_initialized";
const CHECKPOINT_REFS_SUBDIR: &str = "checkpoints";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointMeta {
    pub checkpoint_id: String,
    pub workspace_id: WorkspaceId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub kind: CheckpointKind,
    pub created_ms: u64,
    pub tree: String,
    pub seq: u64,
    pub files_changed: u64,
    pub ignored_skipped: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_checkpoint_id: Option<String>,
}

impl CheckpointMeta {
    #[must_use]
    pub fn to_summary(&self) -> CheckpointSummary {
        CheckpointSummary {
            checkpoint_id: self.checkpoint_id.clone(),
            session_id: self.session_id.clone(),
            turn_id: self.turn_id.clone(),
            kind: self.kind,
            created_ms: SafeU64::saturating(self.created_ms),
            files_changed: SafeU64::saturating(self.files_changed),
            ignored_skipped: SafeU64::saturating(self.ignored_skipped),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RestoreFilesOutcome {
    pub rescue: CheckpointMeta,
    pub restored_paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum CheckpointError {
    Code(ErrorCode),
    GitUnavailable,
    Cancelled,
    Failed(String),
}

impl CheckpointError {
    #[must_use]
    pub fn into_error_code(self) -> ErrorCode {
        match self {
            Self::Code(code) => code,
            Self::GitUnavailable => ErrorCode::NotFound,
            Self::Cancelled => ErrorCode::Internal,
            Self::Failed(_) => ErrorCode::Internal,
        }
    }
}

impl std::fmt::Display for CheckpointError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Code(code) => write!(formatter, "{}", code.as_str()),
            Self::GitUnavailable => write!(formatter, "git executable not available"),
            Self::Cancelled => write!(formatter, "checkpoint capture cancelled"),
            Self::Failed(reason) => write!(formatter, "{reason}"),
        }
    }
}

impl std::error::Error for CheckpointError {}

#[derive(Debug, Clone)]
struct TreeEntry {
    mode: String,
    oid: String,
}

#[derive(Debug, Clone)]
struct RawDiffEntry {
    src_mode: String,
    dst_mode: String,
    _src_oid: String,
    dst_oid: String,
    status: CheckpointFileStatus,
    path: String,
}

/// Manages isolated per-workspace git snapshot stores under `<profile>/checkpoints/<workspace_id>/store`.
pub struct CheckpointManager {
    profile_root: ProfileRoot,
    audit: Arc<AuditLog>,
    log: Arc<HostLog>,
    shutdown: CancellationToken,
    git_binary: PathBuf,
    git_verified: AtomicBool,
    missing_git_audited: AtomicBool,
    workspace_locks: Mutex<HashMap<WorkspaceId, Arc<tokio::sync::Mutex<()>>>>,
    gc_tasks: Mutex<HashMap<WorkspaceId, JoinHandle<()>>>,
}

impl CheckpointManager {
    pub fn new(
        profile_root: ProfileRoot,
        audit: Arc<AuditLog>,
        log: Arc<HostLog>,
        shutdown: CancellationToken,
    ) -> Self {
        Self::with_git_binary(profile_root, audit, log, shutdown, PathBuf::from("git"))
    }

    pub fn with_git_binary(
        profile_root: ProfileRoot,
        audit: Arc<AuditLog>,
        log: Arc<HostLog>,
        shutdown: CancellationToken,
        git_binary: PathBuf,
    ) -> Self {
        Self {
            profile_root,
            audit,
            log,
            shutdown,
            git_binary,
            git_verified: AtomicBool::new(false),
            missing_git_audited: AtomicBool::new(false),
            workspace_locks: Mutex::new(HashMap::new()),
            gc_tasks: Mutex::new(HashMap::new()),
        }
    }

    pub fn store_dir(&self, workspace_id: &WorkspaceId) -> Result<PathBuf, CheckpointError> {
        if !valid_checkpoint_id(workspace_id.as_str()) {
            return Err(CheckpointError::Code(ErrorCode::InvalidParams));
        }
        Ok(self
            .profile_root
            .checkpoints_dir(workspace_id)
            .join(STORE_DIR_NAME))
    }

    fn lock_for(&self, workspace_id: &WorkspaceId) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .workspace_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(
            locks
                .entry(workspace_id.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    fn note_git_missing(&self, reason: &str) {
        if !self.missing_git_audited.swap(true, Ordering::SeqCst) {
            let _ = self.audit.append(AuditRecord::new(
                AuditKind::Checkpoint,
                json!({
                    "event": "checkpoint_disabled",
                    "reason": "git_missing",
                    "detail": reason,
                }),
            ));
            self.log
                .log("checkpoint_git_missing", json!({ "reason": reason }));
        }
    }

    fn ensure_git_available(&self) -> Result<(), CheckpointError> {
        if self.git_verified.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut cmd = Command::new(&self.git_binary);
        cmd.arg("--version")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        apply_no_window(&mut cmd);
        match cmd.output() {
            Ok(out) if out.status.success() => {
                self.git_verified.store(true, Ordering::Relaxed);
                Ok(())
            }
            Ok(out) => {
                let reason = String::from_utf8_lossy(&out.stderr).trim().to_string();
                self.note_git_missing(&reason);
                Err(CheckpointError::GitUnavailable)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.note_git_missing(&error.to_string());
                Err(CheckpointError::GitUnavailable)
            }
            Err(error) => {
                self.note_git_missing(&error.to_string());
                Err(CheckpointError::GitUnavailable)
            }
        }
    }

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
    async fn capture_cancellable(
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

    /// Lists stored checkpoints for `workspace_id`, newest first.
    pub async fn list(
        self: &Arc<Self>,
        workspace_id: &WorkspaceId,
        limit: Option<usize>,
    ) -> Result<Vec<CheckpointSummary>, CheckpointError> {
        let store = self.store_dir(workspace_id)?;
        let ws_id = workspace_id.clone();
        tokio::task::spawn_blocking(move || {
            let mut items = load_all_metadata(&store, &ws_id)?;
            items.sort_by(|a, b| {
                b.created_ms
                    .cmp(&a.created_ms)
                    .then_with(|| cmp_checkpoint_ids_desc(&a.checkpoint_id, &b.checkpoint_id))
            });
            if let Some(limit) = limit {
                items.truncate(limit);
            }
            Ok(items.into_iter().map(|meta| meta.to_summary()).collect())
        })
        .await
        .map_err(|error| CheckpointError::Failed(error.to_string()))?
    }

    /// Loads one checkpoint metadata record and validates it belongs to `workspace_id`.
    pub async fn get_meta(
        self: &Arc<Self>,
        workspace_id: &WorkspaceId,
        checkpoint_id: &str,
    ) -> Result<CheckpointMeta, CheckpointError> {
        let store = self.store_dir(workspace_id)?;
        let ws_id = workspace_id.clone();
        let id = checkpoint_id.to_string();
        tokio::task::spawn_blocking(move || load_meta(&store, &ws_id, &id))
            .await
            .map_err(|error| CheckpointError::Failed(error.to_string()))?
    }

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

    /// Waits for all in-flight background `git gc` tasks during host shutdown.
    pub async fn shutdown_all(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut tasks = self
                .gc_tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tasks.drain().map(|(_, handle)| handle).collect()
        };
        for handle in handles {
            let _ = handle.await;
        }
    }

    fn schedule_background_gc(self: &Arc<Self>, workspace_id: &WorkspaceId) {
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

    fn ensure_store_initialized(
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

    fn capture_tree_only(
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

    fn stage_and_write_tree(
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

    fn check_capture_cancelled(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), CheckpointError> {
        if cancel.is_some_and(|token| token.is_cancelled() || self.shutdown.is_cancelled()) {
            return Err(CheckpointError::Cancelled);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn capture_locked(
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

    fn diff_locked(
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

    #[allow(clippy::too_many_arguments)]
    fn restore_locked(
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

    fn count_tree_diff(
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

    fn compute_tree_diff(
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

    fn diff_tree_raw(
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

    fn diff_tree_numstat(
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

    fn list_tree(
        &self,
        store: &Path,
        tree: &str,
    ) -> Result<BTreeMap<String, TreeEntry>, CheckpointError> {
        let out = self
            .git_bare(store, &["ls-tree", "-r", "-z", tree])
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !out.status.success() {
            return Err(CheckpointError::Failed(format!(
                "git ls-tree failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let mut entries = BTreeMap::new();
        for record in out.stdout.split(|byte| *byte == 0) {
            if record.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(record);
            let Some((meta, path)) = text.split_once('\t') else {
                continue;
            };
            let mut cols = meta.split_whitespace();
            let Some(mode) = cols.next() else {
                continue;
            };
            let Some(_obj_type) = cols.next() else {
                continue;
            };
            let Some(oid) = cols.next() else {
                continue;
            };
            entries.insert(
                path.to_string(),
                TreeEntry {
                    mode: mode.to_string(),
                    oid: oid.to_string(),
                },
            );
        }
        Ok(entries)
    }

    fn cat_file_batch(
        &self,
        store: &Path,
        root: &Path,
        writes: Vec<(String, String)>,
        skipped: &mut Vec<String>,
    ) -> Result<Vec<String>, CheckpointError> {
        let mut restored = Vec::with_capacity(writes.len());
        if writes.is_empty() {
            return Ok(restored);
        }
        let mut cmd = self.base_git_cmd(store);
        cmd.arg("cat-file")
            .arg("--batch")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        let result = (|| {
            let mut input = child.stdin.take().expect("piped cat-file stdin");
            let mut output = BufReader::new(child.stdout.take().expect("piped cat-file stdout"));
            let mut header = String::new();
            // Drain each response before sending another request, even for large blobs.
            for (path, oid) in writes {
                let Some(full_path) = safe_restore_path(root, &path)? else {
                    skipped.push(path);
                    continue;
                };
                let parent = full_path.parent().expect("workspace file has a parent");
                fs::create_dir_all(parent).map_err(|error| map_fs_io_error(&path, error))?;

                writeln!(input, "{oid}").map_err(|error| map_fs_io_error(&path, error))?;
                header.clear();
                output
                    .read_line(&mut header)
                    .map_err(|error| map_fs_io_error(&path, error))?;
                let mut fields = header.split_whitespace();
                let size = match (fields.next(), fields.next(), fields.next()) {
                    (Some(actual), Some("blob"), Some(size)) if actual == oid => {
                        size.parse::<u64>().map_err(|error| {
                            CheckpointError::Failed(format!("bad cat-file size: {error}"))
                        })?
                    }
                    _ => {
                        return Err(CheckpointError::Failed(format!(
                            "missing blob {oid} for {path}"
                        )));
                    }
                };
                // Recheck after directory creation and the Git request, at the point of use.
                let mut blob = (&mut output).take(size);
                let copied = if let Some(full_path) = safe_restore_path(root, &path)? {
                    let mut file = fs::File::create(full_path)
                        .map_err(|error| map_fs_io_error(&path, error))?;
                    let copied = io::copy(&mut blob, &mut file)
                        .map_err(|error| map_fs_io_error(&path, error))?;
                    restored.push(path);
                    copied
                } else {
                    skipped.push(path);
                    io::copy(&mut blob, &mut io::sink())
                        .map_err(|error| CheckpointError::Failed(error.to_string()))?
                };
                let mut delimiter = [0];
                if copied != size
                    || output.read_exact(&mut delimiter).is_err()
                    || delimiter != *b"\n"
                {
                    return Err(CheckpointError::Failed(
                        "truncated cat-file --batch stream".to_string(),
                    ));
                }
            }
            Ok(restored)
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait();
        let restored = result?;
        let status = status.map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !status.success() {
            return Err(CheckpointError::Failed(
                "git cat-file --batch failed".to_string(),
            ));
        }

        Ok(restored)
    }

    fn prune_expired_metadata_locked(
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

    fn run_gc_locked(&self, store: &Path) -> Result<(), CheckpointError> {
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

    fn base_git_cmd(&self, store: &Path) -> Command {
        let mut cmd = Command::new(&self.git_binary);
        let empty_cfg = store.join(EMPTY_GITCONFIG_NAME);
        cmd.arg("--no-pager")
            .arg(format!("--git-dir={}", store.display()))
            .arg("-c")
            .arg("core.autocrlf=false")
            .arg("-c")
            .arg("core.eol=lf")
            .arg("-c")
            .arg("core.longpaths=true")
            .arg("-c")
            .arg("core.quotePath=false")
            .arg("-c")
            .arg("gc.auto=0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", empty_cfg)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env_remove("GIT_INDEX_FILE");
        apply_no_window(&mut cmd);
        cmd
    }

    fn git_bare(&self, store: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
        let mut cmd = self.base_git_cmd(store);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.output()
    }

    fn run_git_worktree(
        &self,
        store: &Path,
        work_tree: &Path,
        index_path: &Path,
        args: &[&str],
        stdin_bytes: Option<&[u8]>,
        cancel: Option<&CancellationToken>,
    ) -> std::io::Result<std::process::Output> {
        let mut cmd = self.base_git_cmd(store);
        cmd.arg(format!("--work-tree={}", work_tree.display()))
            .args(args)
            .current_dir(work_tree)
            .env("GIT_INDEX_FILE", index_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cancel) = cancel {
            use tokio::io::AsyncWriteExt as _;

            let mut cmd = tokio::process::Command::from(cmd);
            cmd.kill_on_drop(true);
            cmd.stdin(if stdin_bytes.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
            // This runs on the blocking capture worker, which owns the store lock.
            return tokio::runtime::Handle::current().block_on(async {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                    () = self.shutdown.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                    output = async {
                        let mut child = cmd.spawn()?;
                        let stdin = child.stdin.take();
                        let send = async {
                            if let (Some(mut stdin), Some(bytes)) = (stdin, stdin_bytes) {
                                stdin.write_all(bytes).await?;
                            }
                            Ok(())
                        };
                        let (out, ()) = tokio::try_join!(child.wait_with_output(), send)?;
                        Ok(out)
                    } => output,
                }
            });
        }
        if let Some(bytes) = stdin_bytes {
            cmd.stdin(Stdio::piped());
            let mut child = cmd.spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(bytes)?;
            }
            child.wait_with_output()
        } else {
            cmd.stdin(Stdio::null());
            cmd.output()
        }
    }
}

/// Bridges `Session` turn lifecycle hooks to [`CheckpointManager`].
pub struct HostCheckpointService {
    pub state: std::sync::Weak<crate::base::Base>,
    pub manager: Arc<CheckpointManager>,
    pub workspace: Arc<Workspace>,
}

impl CheckpointService for HostCheckpointService {
    fn capture_turn_start<'a>(
        &'a self,
        session_id: &'a SessionId,
        turn_id: &'a TurnId,
        seq: u64,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<CapturedCheckpoint>, String>> {
        Box::pin(async move {
            let Some(state) = self.state.upgrade() else {
                return Ok(None);
            };
            let settings = state.settings_snapshot().checkpoints.unwrap_or_default();
            match self
                .manager
                .capture_cancellable(
                    &self.workspace,
                    session_id,
                    turn_id,
                    CheckpointKind::TurnStart,
                    seq,
                    &settings,
                    cancel,
                )
                .await
            {
                Ok(Some(meta)) => Ok(Some(CapturedCheckpoint {
                    checkpoint_id: meta.checkpoint_id,
                    files_changed: meta.files_changed,
                })),
                Ok(None) => Ok(None),
                Err(CheckpointError::GitUnavailable) => Ok(None),
                Err(error) => {
                    state.log.log(
                        "checkpoint_turn_start_failed",
                        json!({
                            "workspace_id": self.workspace.id().as_str(),
                            "turn_id": turn_id.as_str(),
                            "error": error.to_string(),
                        }),
                    );
                    Ok(None)
                }
            }
        })
    }

    fn capture_turn_end<'a>(
        &'a self,
        session_id: &'a SessionId,
        turn_id: &'a TurnId,
        seq: u64,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<CapturedCheckpoint>, String>> {
        Box::pin(async move {
            let Some(state) = self.state.upgrade() else {
                return Ok(None);
            };
            let settings = state.settings_snapshot().checkpoints.unwrap_or_default();
            match self
                .manager
                .capture_cancellable(
                    &self.workspace,
                    session_id,
                    turn_id,
                    CheckpointKind::TurnEnd,
                    seq,
                    &settings,
                    cancel,
                )
                .await
            {
                Ok(Some(meta)) => Ok(Some(CapturedCheckpoint {
                    checkpoint_id: meta.checkpoint_id,
                    files_changed: meta.files_changed,
                })),
                Ok(None) => Ok(None),
                Err(CheckpointError::GitUnavailable) => Ok(None),
                Err(error) => {
                    state.log.log(
                        "checkpoint_turn_end_failed",
                        json!({
                            "workspace_id": self.workspace.id().as_str(),
                            "turn_id": turn_id.as_str(),
                            "error": error.to_string(),
                        }),
                    );
                    Ok(None)
                }
            }
        })
    }
}

#[cfg(windows)]
fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn apply_no_window(_cmd: &mut Command) {}

fn meta_file_path(store: &Path, checkpoint_id: &str) -> PathBuf {
    store
        .join(META_DIR_NAME)
        .join(ITEMS_DIR_NAME)
        .join(format!("{checkpoint_id}.json"))
}

fn ref_file_path(store: &Path, checkpoint_id: &str) -> PathBuf {
    store
        .join("refs")
        .join(CHECKPOINT_REFS_SUBDIR)
        .join(checkpoint_id)
}

fn valid_checkpoint_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn load_meta(
    store: &Path,
    workspace_id: &WorkspaceId,
    checkpoint_id: &str,
) -> Result<CheckpointMeta, CheckpointError> {
    if !valid_checkpoint_id(checkpoint_id) {
        return Err(CheckpointError::Code(ErrorCode::NotFound));
    }
    let path = meta_file_path(store, checkpoint_id);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(CheckpointError::Code(ErrorCode::NotFound));
        }
        Err(error) => return Err(CheckpointError::Failed(error.to_string())),
    };
    let meta: CheckpointMeta =
        serde_json::from_str(&raw).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    if meta.workspace_id != *workspace_id {
        return Err(CheckpointError::Code(ErrorCode::NotFound));
    }
    Ok(meta)
}

fn load_all_metadata(
    store: &Path,
    workspace_id: &WorkspaceId,
) -> Result<Vec<CheckpointMeta>, CheckpointError> {
    let dir = store.join(META_DIR_NAME).join(ITEMS_DIR_NAME);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(CheckpointError::Failed(error.to_string())),
    };
    let mut result = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if path.extension() != Some(OsStr::new("json")) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(meta) = serde_json::from_str::<CheckpointMeta>(&raw)
            && meta.workspace_id == *workspace_id
        {
            result.push(meta);
        }
    }
    Ok(result)
}

fn find_paired_turn_start(
    store: &Path,
    workspace_id: &WorkspaceId,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Option<CheckpointMeta>, CheckpointError> {
    let items = load_all_metadata(store, workspace_id)?;
    Ok(items
        .into_iter()
        .filter(|meta| {
            meta.kind == CheckpointKind::TurnStart
                && meta.session_id == *session_id
                && meta.turn_id == *turn_id
        })
        .max_by(|a, b| a.checkpoint_id.cmp(&b.checkpoint_id)))
}

fn increment_counter(store: &Path) -> Result<u64, CheckpointError> {
    let meta_dir = store.join(META_DIR_NAME);
    fs::create_dir_all(&meta_dir).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    let counter_path = meta_dir.join(COUNTER_FILE_NAME);
    let current = match fs::read_to_string(&counter_path) {
        Ok(raw) => raw.trim().parse::<u64>().unwrap_or(0),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => return Err(CheckpointError::Failed(error.to_string())),
    };
    let next = current.saturating_add(1);
    let tmp = meta_dir.join(format!("counter.tmp.{}", uuid::Uuid::new_v4()));
    fs::write(&tmp, next.to_string())
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;
    replace_file(&tmp, &counter_path)
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;
    Ok(next)
}

fn write_meta(store: &Path, meta: &CheckpointMeta) -> Result<(), CheckpointError> {
    let items_dir = store.join(META_DIR_NAME).join(ITEMS_DIR_NAME);
    fs::create_dir_all(&items_dir).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    let meta_path = meta_file_path(store, &meta.checkpoint_id);
    let tmp_meta = items_dir.join(format!("{}.json.tmp", meta.checkpoint_id));
    let encoded = serde_json::to_string_pretty(meta)
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;
    fs::write(&tmp_meta, encoded).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    replace_file(&tmp_meta, &meta_path).map_err(|error| CheckpointError::Failed(error.to_string()))
}

fn write_meta_and_ref(store: &Path, meta: &CheckpointMeta) -> Result<(), CheckpointError> {
    write_meta(store, meta)?;
    let refs_dir = store.join("refs").join(CHECKPOINT_REFS_SUBDIR);
    fs::create_dir_all(&refs_dir).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    let ref_path = ref_file_path(store, &meta.checkpoint_id);
    fs::write(&ref_path, format!("{}\n", meta.tree))
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;
    Ok(())
}

fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..5 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if attempt < 4 && is_lock_io_error(&error) => {
                last_err = Some(error);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => {
                let _ = fs::remove_file(from);
                return Err(error);
            }
        }
    }
    let _ = fs::remove_file(from);
    Err(last_err.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

fn cleanup_stale_temp_indexes(store: &Path) {
    let Ok(entries) = fs::read_dir(store) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("index.tmp.") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn cmp_checkpoint_ids_desc(a: &str, b: &str) -> std::cmp::Ordering {
    let seq_a = a.rsplit('-').next().and_then(|s| s.parse::<u64>().ok());
    let seq_b = b.rsplit('-').next().and_then(|s| s.parse::<u64>().ok());
    match (seq_a, seq_b) {
        (Some(sa), Some(sb)) => sb.cmp(&sa),
        _ => b.cmp(a),
    }
}

fn normalize_rel_path(raw: &str) -> Option<String> {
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

fn join_rel_path(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for segment in rel.split('/') {
        if !segment.is_empty() {
            out.push(segment);
        }
    }
    out
}

fn safe_restore_path(root: &Path, rel: &str) -> Result<Option<PathBuf>, CheckpointError> {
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

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

fn prune_empty_parents(workspace_root: &Path, removed_file: &Path) {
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

fn is_lock_io_error(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32) | Some(33))
        || error.kind() == std::io::ErrorKind::PermissionDenied
}

fn map_fs_io_error(rel_path: &str, error: std::io::Error) -> CheckpointError {
    if is_lock_io_error(&error) {
        CheckpointError::Code(ErrorCode::FileLocked {
            path: rel_path.to_string(),
        })
    } else {
        CheckpointError::Failed(format!("{rel_path}: {error}"))
    }
}

fn map_git_failure(stderr: String) -> CheckpointError {
    let lower = stderr.to_lowercase();
    if (lower.contains("permission denied")
        || lower.contains("sharing violation")
        || lower.contains("being used by another process")
        || lower.contains("unable to open"))
        && let Some(path) = extract_locked_path_from_git_stderr(&stderr)
    {
        return CheckpointError::Code(ErrorCode::FileLocked { path });
    }
    CheckpointError::Failed(stderr)
}

fn extract_locked_path_from_git_stderr(stderr: &str) -> Option<String> {
    for line in stderr.lines() {
        // Git formats e.g. `error: open("locked.txt"): Permission denied`
        if let Some(start) = line.find("open(\"") {
            let rest = &line[start + 6..];
            if let Some(end) = rest.find("\")") {
                return Some(rest[..end].to_string());
            }
        }
        // Or `fatal: unable to open 'locked.txt': Permission denied`
        if let Some(start) = line.find('\'')
            && let Some(end) = line[start + 1..].find('\'')
        {
            return Some(line[start + 1..start + 1 + end].to_string());
        }
    }
    None
}
