//! Per-workspace isolated git snapshot store, capture, diff, restore and
//! retention (DES-G5-210, DES-G5-211, DES-G5-012, ADR-G5-008).

mod capture;
mod diff;
mod git;
mod restore;
mod retention;
mod store;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use windagent_audit::{AuditKind, AuditLog, AuditRecord};
use windagent_disk::ProfileRoot;
use windagent_log::HostLog;
use windagent_session_api::{CheckpointFileStatus, CheckpointKind, CheckpointSummary};
use windagent_types::{ErrorCode, SafeU64, SessionId, TurnId, WorkspaceId};

use git::apply_no_window;
use store::{cmp_checkpoint_ids_desc, load_all_metadata, load_meta, valid_checkpoint_id};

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

    pub(crate) fn lock_for(&self, workspace_id: &WorkspaceId) -> Arc<tokio::sync::Mutex<()>> {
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

    pub(crate) fn note_git_missing(&self, reason: &str) {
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

    pub(crate) fn ensure_git_available(&self) -> Result<(), CheckpointError> {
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
}
