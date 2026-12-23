//! Atomic multi-file commit with a write-ahead journal (DES-G3-041).
//!
//! Order: per-workspace lock -> validate everything -> write `.<name>.wa-tmp-<id>`
//! temps and fsync -> put pre-images into CAS -> write+fsync the journal header
//! -> apply each step -> append progress lines -> record `committed` -> audit
//! -> events. Every failure (including Win32 error 32) rolls back by comparing
//! each target's current hash with its pre/post image.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windagent_store::cas::Sha256Hex;
use windagent_store::{AuditKind, AuditRecord};
use windagent_types::{ChangeSetId, WorkspaceId};
use windagent_workspace_api::{ChangeSource, FileChangeStatus, VersionToken};

use crate::changeset::journal::{
    self, COMMITTED, JournalHeader, JournalStep, ROLLED_BACK, StepKind,
};
use crate::changeset::{ChangeSet, ChangeSetHunk, OpKind};
use crate::error::WorkspaceError;
use crate::paths::{ensure_parent_dirs, path_string, validate_parent_chain, validate_relative};
use crate::read::read_file_with_version;
use crate::registry::Workspace;
use crate::review::{FileReview, HunkReview, ReviewState, StoredChangeSet, op_display_path};
use crate::util::sha256_hex;
use crate::watcher::{EventSource, OwnWrite, WorkspaceEvent};

/// Stages of a commit, exposed so tests can crash the process at each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitStage {
    TempsWritten,
    JournalWritten,
    StepApplied(usize),
    AllApplied,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedFile {
    pub path: String,
    pub op: OpKind,
    pub pre_hash: Option<String>,
    pub post_hash: Option<String>,
    pub added: u64,
    pub removed: u64,
    pub hunks: Vec<ChangeSetHunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedChangeSet {
    pub id: ChangeSetId,
    pub workspace_id: WorkspaceId,
    pub source: ChangeSource,
    pub files: Vec<CommittedFile>,
}

struct PreparedStep {
    kind: StepKind,
    path: PathBuf,
    to: Option<PathBuf>,
    temp: Option<PathBuf>,
    temp_abs: Option<PathBuf>,
    pre_hash: Option<String>,
    post_hash: Option<String>,
    pre_bytes: Option<Vec<u8>>,
    new_bytes: Option<Vec<u8>>,
}

impl Workspace {
    /// Commits a ChangeSet under the per-workspace lock.
    pub async fn commit(&self, changeset: ChangeSet) -> Result<CommittedChangeSet, WorkspaceError> {
        let _guard = self.acquire(changeset.turn_id.as_ref()).await;
        self.commit_locked(&changeset, None)
    }

    /// Same as [`Self::commit`] but calls `hook` at each commit stage.
    pub async fn commit_with_hook(
        &self,
        changeset: ChangeSet,
        hook: &mut dyn FnMut(CommitStage),
    ) -> Result<CommittedChangeSet, WorkspaceError> {
        let _guard = self.acquire(changeset.turn_id.as_ref()).await;
        self.commit_locked(&changeset, Some(hook))
    }

    fn commit_locked(
        &self,
        changeset: &ChangeSet,
        mut hook: Option<&mut dyn FnMut(CommitStage)>,
    ) -> Result<CommittedChangeSet, WorkspaceError> {
        if changeset.workspace_id != *self.id() {
            return Err(WorkspaceError::InvalidParams(
                "ChangeSet belongs to another workspace".to_string(),
            ));
        }
        if changeset.ops.is_empty() {
            return Err(WorkspaceError::InvalidParams(
                "ChangeSet has no ops".to_string(),
            ));
        }
        let journal_path = journal::journal_path(self.profile(), self.id(), &changeset.id);
        if let Some(unfinished) = journal::has_unfinished(self.profile(), self.id())? {
            return Err(WorkspaceError::Internal(format!(
                "unfinished journal {}; run recovery first",
                unfinished.display()
            )));
        }

        let steps = self.prepare(&changeset.ops, &changeset.id)?;
        if let Some(hook) = hook.as_mut() {
            (*hook)(CommitStage::TempsWritten);
        }

        let header = JournalHeader {
            v: journal::JOURNAL_VERSION,
            changeset_id: changeset.id.to_string(),
            workspace_id: changeset.workspace_id.to_string(),
            workspace_root: self.root().to_string_lossy().into_owned(),
            created_ms: changeset.created_ms,
            source: changeset.source,
            session_id: changeset.session_id.as_ref().map(ToString::to_string),
            turn_id: changeset.turn_id.as_ref().map(ToString::to_string),
            tool_call_id: changeset.tool_call_id.as_ref().map(ToString::to_string),
            error: None,
            steps: steps
                .iter()
                .map(|step| JournalStep {
                    kind: step.kind,
                    path: path_string(&step.path),
                    to: step.to.as_deref().map(path_string),
                    temp: step.temp.as_deref().map(path_string),
                    pre_hash: step.pre_hash.clone(),
                    post_hash: step.post_hash.clone(),
                })
                .collect(),
        };
        if let Err(error) = journal::write_header(&journal_path, &header) {
            remove_temps(&steps);
            return Err(error);
        }
        if let Some(hook) = hook.as_mut() {
            (*hook)(CommitStage::JournalWritten);
        }

        for (index, step) in steps.iter().enumerate() {
            if let Err(error) = self.apply_step(step) {
                return Err(self.fail(changeset, &steps, &journal_path, error));
            }
            if let Err(error) = journal::append_step(&journal_path, index) {
                return Err(self.fail(changeset, &steps, &journal_path, error));
            }
            if let Some(hook) = hook.as_mut() {
                (*hook)(CommitStage::StepApplied(index));
            }
        }
        if let Some(hook) = hook.as_mut() {
            (*hook)(CommitStage::AllApplied);
        }

        if let Err(error) = journal::append_state(&journal_path, COMMITTED, None) {
            return Err(self.fail(changeset, &steps, &journal_path, error));
        }

        let files = collect_files(changeset);
        self.audit_commit(changeset, &files);
        self.record(changeset);
        self.announce(changeset, &steps);
        Ok(CommittedChangeSet {
            id: changeset.id.clone(),
            workspace_id: changeset.workspace_id.clone(),
            source: changeset.source,
            files,
        })
    }

    /// Validates every op, then creates any missing destination parent
    /// directories and writes temps plus pre-images. Targets themselves are
    /// not modified here.
    fn prepare(
        &self,
        ops: &[crate::changeset::ChangeSetOp],
        id: &ChangeSetId,
    ) -> Result<Vec<PreparedStep>, WorkspaceError> {
        let id = id.to_string();
        let mut seen: HashSet<String> = HashSet::new();
        let mut steps = Vec::with_capacity(ops.len());
        for op in ops {
            validate_relative(&op.path)?;
            let key = path_string(&op.path).to_lowercase();
            if !seen.insert(key) {
                return Err(WorkspaceError::InvalidParams(format!(
                    "multiple ops touch the same path: {}",
                    op.path.display()
                )));
            }
            let target = self.absolute(&op.path)?;
            if let Some(to) = &op.to {
                validate_relative(to)?;
                let key = path_string(to).to_lowercase();
                if !seen.insert(key) {
                    return Err(WorkspaceError::InvalidParams(format!(
                        "multiple ops touch the same path: {}",
                        to.display()
                    )));
                }
            }
            match op.kind {
                OpKind::Create => {
                    if target.exists() {
                        return Err(WorkspaceError::InvalidParams(format!(
                            "create target already exists: {}",
                            op.path.display()
                        )));
                    }
                    validate_parent_chain(self.root(), &target)?;
                    let new_bytes = op.new_bytes.clone().ok_or_else(|| {
                        WorkspaceError::InvalidParams("create op has no content".to_string())
                    })?;
                    let post_hash = sha256_hex(&new_bytes);
                    check_hash(&op.path, op.post_hash.as_deref(), &post_hash)?;
                    let temp_abs = temp_path(&target, &id);
                    steps.push(PreparedStep {
                        kind: StepKind::Create,
                        path: op.path.clone(),
                        to: None,
                        temp: Some(relative_temp(self, &op.path, &temp_abs)),
                        temp_abs: Some(temp_abs),
                        pre_hash: None,
                        post_hash: Some(post_hash),
                        pre_bytes: None,
                        new_bytes: Some(new_bytes),
                    });
                }
                OpKind::Update => {
                    let (bytes, version) = read_file_with_version(&target)?;
                    check_base(&op.path, op.base.as_ref(), &version)?;
                    let new_bytes = op.new_bytes.clone().ok_or_else(|| {
                        WorkspaceError::InvalidParams("update op has no content".to_string())
                    })?;
                    let post_hash = sha256_hex(&new_bytes);
                    check_hash(&op.path, op.pre_hash.as_deref(), &sha256_hex(&bytes))?;
                    check_hash(&op.path, op.post_hash.as_deref(), &post_hash)?;
                    let destination = match &op.to {
                        Some(to) => {
                            let destination = self.absolute(to)?;
                            if destination.exists() {
                                return Err(WorkspaceError::InvalidParams(format!(
                                    "move destination already exists: {}",
                                    to.display()
                                )));
                            }
                            validate_parent_chain(self.root(), &destination)?;
                            Some(destination)
                        }
                        None => None,
                    };
                    let temp_abs = temp_path(destination.as_ref().unwrap_or(&target), &id);
                    steps.push(PreparedStep {
                        kind: if destination.is_some() {
                            StepKind::UpdateMove
                        } else {
                            StepKind::Update
                        },
                        path: op.path.clone(),
                        to: op.to.clone(),
                        temp: Some(relative_temp(self, &op.path, &temp_abs)),
                        temp_abs: Some(temp_abs),
                        pre_hash: Some(sha256_hex(&bytes)),
                        post_hash: Some(post_hash),
                        pre_bytes: Some(bytes),
                        new_bytes: Some(new_bytes),
                    });
                }
                OpKind::Delete => {
                    let (bytes, version) = read_file_with_version(&target)?;
                    check_base(&op.path, op.base.as_ref(), &version)?;
                    check_hash(&op.path, op.pre_hash.as_deref(), &sha256_hex(&bytes))?;
                    steps.push(PreparedStep {
                        kind: StepKind::Delete,
                        path: op.path.clone(),
                        to: None,
                        temp: None,
                        temp_abs: None,
                        pre_hash: Some(sha256_hex(&bytes)),
                        post_hash: None,
                        pre_bytes: Some(bytes),
                        new_bytes: None,
                    });
                }
                OpKind::Rename => {
                    let (bytes, version) = read_file_with_version(&target)?;
                    check_base(&op.path, op.base.as_ref(), &version)?;
                    check_hash(&op.path, op.pre_hash.as_deref(), &sha256_hex(&bytes))?;
                    let to = op.to.as_ref().ok_or_else(|| {
                        WorkspaceError::InvalidParams("rename op has no destination".to_string())
                    })?;
                    let destination = self.absolute(to)?;
                    if destination.exists() {
                        return Err(WorkspaceError::InvalidParams(format!(
                            "rename destination already exists: {}",
                            to.display()
                        )));
                    }
                    validate_parent_chain(self.root(), &destination)?;
                    let hash = sha256_hex(&bytes);
                    steps.push(PreparedStep {
                        kind: StepKind::Rename,
                        path: op.path.clone(),
                        to: Some(to.clone()),
                        temp: None,
                        temp_abs: None,
                        pre_hash: Some(hash.clone()),
                        post_hash: Some(hash),
                        pre_bytes: Some(bytes),
                        new_bytes: None,
                    });
                }
            }
        }

        // Validation passed; only now create missing destination parents
        // (`mkdir -p`, components re-checked one by one) and then temps and
        // pre-images. A compiled-but-not-committed ChangeSet creates nothing.
        for step in &steps {
            let destination = match step.kind {
                StepKind::Create => Some(&step.path),
                StepKind::Rename | StepKind::UpdateMove => step.to.as_ref(),
                StepKind::Update | StepKind::Delete => None,
            };
            if let Some(destination) = destination {
                ensure_parent_dirs(self.root(), &self.root().join(destination))?;
            }
        }
        // Validation passed; only now create temps and store pre-images.
        for step in &steps {
            if let Some(bytes) = &step.new_bytes
                && let Some(temp) = &step.temp_abs
                && let Err(error) = write_temp(temp, bytes)
            {
                remove_temps(&steps);
                return Err(error);
            }
            if let Some(bytes) = &step.pre_bytes
                && let Err(error) = self.objects().put_bytes(bytes)
            {
                remove_temps(&steps);
                return Err(error.into());
            }
            // The post-image is stored too so `changeset/get` can serve
            // `post_content_ref` through `blob/read` (F6b/F4c).
            if let Some(bytes) = &step.new_bytes
                && let Err(error) = self.objects().put_bytes(bytes)
            {
                remove_temps(&steps);
                return Err(error.into());
            }
        }
        Ok(steps)
    }

    fn absolute(&self, relative: &Path) -> Result<PathBuf, WorkspaceError> {
        let display = path_string(relative);
        let resolved = crate::paths::resolve(self, &display, None)?;
        if resolved.outside {
            return Err(WorkspaceError::OutsideWorkspace { path: display });
        }
        Ok(resolved.absolute)
    }

    fn apply_step(&self, step: &PreparedStep) -> Result<(), WorkspaceError> {
        let target = self.root().join(&step.path);
        let temp = || {
            step.temp_abs
                .as_deref()
                .ok_or_else(|| WorkspaceError::Internal("step has no temp file".to_string()))
        };
        let destination = || {
            step.to
                .as_ref()
                .map(|to| self.root().join(to))
                .ok_or_else(|| WorkspaceError::Internal("move step has no destination".to_string()))
        };
        // A destination parent created during prepare may have been removed
        // since; re-ensuring is a cheap stat walk when it still exists.
        match step.kind {
            StepKind::Create => ensure_parent_dirs(self.root(), &target)?,
            StepKind::Rename | StepKind::UpdateMove => {
                ensure_parent_dirs(self.root(), &destination()?)?;
            }
            StepKind::Update | StepKind::Delete => {}
        }
        let outcome = match step.kind {
            StepKind::Create => {
                let temp = temp()?;
                with_retry(|| windagent_platform::fs::move_file(temp, &target, false))
            }
            StepKind::Update => {
                let temp = temp()?;
                with_retry(|| windagent_platform::fs::replace_file(&target, temp))
            }
            StepKind::Delete => with_retry(|| windagent_platform::fs::delete_file(&target)),
            StepKind::Rename => {
                let destination = destination()?;
                with_retry(|| windagent_platform::fs::move_file(&target, &destination, false))
            }
            StepKind::UpdateMove => {
                let temp = temp()?;
                let destination = destination()?;
                with_retry(
                    || match windagent_platform::fs::move_file(temp, &destination, false) {
                        Ok(()) => windagent_platform::fs::delete_file(&target),
                        Err(error) => Err(error),
                    },
                )
            }
        };
        outcome.map_err(|error| {
            if error.win32_code() == Some(32) {
                WorkspaceError::FileLocked {
                    path: step.path.clone(),
                }
            } else {
                WorkspaceError::Platform(error)
            }
        })
    }

    /// Rolls back every step by hash and records the terminal journal state.
    fn fail(
        &self,
        changeset: &ChangeSet,
        steps: &[PreparedStep],
        journal_path: &Path,
        error: WorkspaceError,
    ) -> WorkspaceError {
        let rollback_errors = self.rollback(steps, &changeset.id);
        if rollback_errors.is_empty() {
            let _ = journal::append_state(journal_path, ROLLED_BACK, None);
            remove_temps(steps);
            error
        } else {
            let joined = rollback_errors.join("; ");
            let _ = journal::append_state(journal_path, "rollback-failed", Some(&joined));
            WorkspaceError::RollbackFailed {
                message: error.to_string(),
                errors: rollback_errors,
            }
        }
    }

    fn rollback(&self, steps: &[PreparedStep], id: &ChangeSetId) -> Vec<String> {
        let mut errors = Vec::new();
        for step in steps.iter().rev() {
            let target = self.root().join(&step.path);
            match step.kind {
                StepKind::Create => {
                    if target.exists() {
                        match fs::read(&target) {
                            Ok(bytes) if Some(sha256_hex(&bytes)) == step.post_hash => {
                                if let Err(error) = windagent_platform::fs::delete_file(&target) {
                                    errors.push(format!(
                                        "deleting created {} failed: {error}",
                                        step.path.display()
                                    ));
                                }
                            }
                            Ok(_) => errors.push(format!(
                                "created file {} changed since commit; left in place",
                                step.path.display()
                            )),
                            Err(error) => errors.push(format!(
                                "reading created {} failed: {error}",
                                step.path.display()
                            )),
                        }
                    }
                }
                StepKind::Update | StepKind::Delete | StepKind::Rename | StepKind::UpdateMove => {
                    if let Some(pre_hash) = &step.pre_hash
                        && let Err(error) = self.restore(&target, &step.path, pre_hash, id)
                    {
                        errors.push(error);
                    }
                    if let Some(to) = &step.to {
                        let destination = self.root().join(to);
                        if destination.exists() {
                            match fs::read(&destination) {
                                Ok(bytes) if Some(sha256_hex(&bytes)) == step.post_hash => {
                                    if let Err(error) =
                                        windagent_platform::fs::delete_file(&destination)
                                    {
                                        errors.push(format!(
                                            "deleting moved {} failed: {error}",
                                            to.display()
                                        ));
                                    }
                                }
                                Ok(_) => errors.push(format!(
                                    "moved file {} changed since commit; left in place",
                                    to.display()
                                )),
                                Err(error) => errors.push(format!(
                                    "reading moved {} failed: {error}",
                                    to.display()
                                )),
                            }
                        }
                    }
                }
            }
            if let Some(temp) = &step.temp_abs
                && temp.exists()
                && let Err(error) = fs::remove_file(temp)
            {
                errors.push(format!("removing temp {} failed: {error}", temp.display()));
            }
        }
        errors
    }

    /// Restores `pre_hash` over `target` unless the current content already
    /// matches. Uses a same-directory temp and the platform replace/move calls.
    fn restore(
        &self,
        target: &Path,
        relative: &Path,
        pre_hash: &str,
        id: &ChangeSetId,
    ) -> Result<(), String> {
        if target.exists() {
            match fs::read(target) {
                Ok(bytes) if sha256_hex(&bytes) == pre_hash => return Ok(()),
                Ok(_) => {}
                Err(error) => {
                    return Err(format!(
                        "reading {} before restore failed: {error}",
                        relative.display()
                    ));
                }
            }
        }
        let hash = Sha256Hex::parse(pre_hash)
            .map_err(|error| format!("invalid pre-image hash {pre_hash}: {error}"))?;
        let bytes = self
            .objects()
            .get(&hash)
            .map_err(|error| format!("reading pre-image for {}: {error}", relative.display()))?;
        if sha256_hex(&bytes) != pre_hash {
            return Err(format!("pre-image for {} is corrupt", relative.display()));
        }
        let name = target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let restore_temp = target
            .parent()
            .ok_or_else(|| format!("{} has no parent", relative.display()))?
            .join(format!(".{name}.wa-tmp-restore-{id}"));
        let written = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&restore_temp)?;
            file.write_all(&bytes)?;
            file.sync_all()
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&restore_temp);
            return Err(format!(
                "writing restore temp for {}: {error}",
                relative.display()
            ));
        }
        let replaced = if target.exists() {
            windagent_platform::fs::replace_file(target, &restore_temp)
        } else {
            windagent_platform::fs::move_file(&restore_temp, target, false)
        };
        if let Err(error) = replaced {
            let _ = fs::remove_file(&restore_temp);
            return Err(format!("restoring {} failed: {error}", relative.display()));
        }
        match fs::read(target) {
            Ok(bytes) if sha256_hex(&bytes) == pre_hash => Ok(()),
            Ok(_) => Err(format!(
                "restored {} still mismatches its pre-image",
                relative.display()
            )),
            Err(error) => Err(format!("verifying {} failed: {error}", relative.display())),
        }
    }

    fn audit_commit(&self, changeset: &ChangeSet, files: &[CommittedFile]) {
        let Some(audit) = self.audit() else {
            return;
        };
        let record = AuditRecord::new(
            AuditKind::Changeset,
            serde_json::json!({
                "changeset_id": changeset.id.to_string(),
                "workspace_id": changeset.workspace_id.to_string(),
                "session_id": changeset.session_id.as_ref().map(ToString::to_string),
                "turn_id": changeset.turn_id.as_ref().map(ToString::to_string),
                "tool_call_id": changeset.tool_call_id.as_ref().map(ToString::to_string),
                "source": changeset.source,
                "result": "committed",
                "files": files.iter().map(|file| serde_json::json!({
                    "path": file.path,
                    "op": file.op.as_str(),
                    "pre_hash": file.pre_hash,
                    "post_hash": file.post_hash,
                    "added": file.added,
                    "removed": file.removed,
                })).collect::<Vec<_>>(),
            }),
        );
        // A failed audit append must not undo a committed ChangeSet.
        let _ = audit.append(record);
    }

    fn record(&self, changeset: &ChangeSet) {
        self.record_changeset(changeset);
    }

    /// Registers a committed or externally recorded ChangeSet for review.
    /// Đây là điểm ghi duy nhất của cả commit thành công lẫn thay đổi bên
    /// ngoài (snapshot), nên revision bump tại đây đúng một lần cho cả hai
    /// đường; commit thất bại không bao giờ tới đây.
    pub fn record_changeset(&self, changeset: &ChangeSet) {
        self.bump_revision();
        let files = changeset
            .ops
            .iter()
            .map(|op| FileReview {
                path: op_display_path(op),
                old_path: op.to.as_ref().map(|_| op.path.clone()),
                status: if op.to.is_some() {
                    FileChangeStatus::Renamed
                } else {
                    op.kind.status()
                },
                state: ReviewState::Unreviewed,
                hunks: op
                    .hunks
                    .iter()
                    .map(|hunk| HunkReview {
                        hunk_id: hunk.hunk_id.clone(),
                        state: ReviewState::Unreviewed,
                    })
                    .collect(),
            })
            .collect();
        self.review_store_mut().insert(StoredChangeSet {
            changeset: changeset.clone(),
            files,
            state: ReviewState::Unreviewed,
        });
    }

    fn announce(&self, changeset: &ChangeSet, steps: &[PreparedStep]) {
        let mut paths = Vec::new();
        {
            let mut own = self.own_writes();
            for step in steps {
                let path = path_string(&step.path);
                let key = path.to_lowercase();
                own.insert(
                    key,
                    OwnWrite {
                        path: path.clone(),
                        post_hash: step.post_hash.clone(),
                        at: Instant::now(),
                    },
                );
                paths.push(path);
                if let Some(to) = &step.to {
                    let path = path_string(to);
                    own.insert(
                        path.to_lowercase(),
                        OwnWrite {
                            path: path.clone(),
                            post_hash: step.post_hash.clone(),
                            at: Instant::now(),
                        },
                    );
                    paths.push(path);
                }
            }
        }
        self.emit(WorkspaceEvent::FilesChanged {
            paths,
            source: EventSource::from(changeset.source),
        });
    }
}

fn collect_files(changeset: &ChangeSet) -> Vec<CommittedFile> {
    changeset
        .ops
        .iter()
        .map(|op| CommittedFile {
            path: path_string(&op.path),
            op: op.kind,
            pre_hash: op.pre_hash.clone(),
            post_hash: op.post_hash.clone(),
            added: op.added,
            removed: op.removed,
            hunks: op.hunks.clone(),
        })
        .collect()
}

/// Rejects a ChangeSet whose recorded hash does not match its content.
fn check_hash(path: &Path, expected: Option<&str>, actual: &str) -> Result<(), WorkspaceError> {
    match expected {
        Some(expected) if !expected.eq_ignore_ascii_case(actual) => {
            Err(WorkspaceError::InvalidParams(format!(
                "hash mismatch for {}: expected {expected}, actual {actual}",
                path.display()
            )))
        }
        _ => Ok(()),
    }
}

fn check_base(
    path: &Path,
    expected: Option<&VersionToken>,
    actual: &VersionToken,
) -> Result<(), WorkspaceError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    if expected.sha256.eq_ignore_ascii_case(&actual.sha256) {
        Ok(())
    } else {
        Err(WorkspaceError::Conflict {
            path: path.to_path_buf(),
            expected: expected.clone(),
            actual: actual.clone(),
        })
    }
}

fn temp_path(target: &Path, id: &str) -> PathBuf {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    target
        .parent()
        .map(|parent| parent.join(format!(".{name}.wa-tmp-{id}")))
        .unwrap_or_else(|| PathBuf::from(format!(".{name}.wa-tmp-{id}")))
}

fn relative_temp(workspace: &Workspace, op_path: &Path, temp_abs: &Path) -> PathBuf {
    workspace
        .relative_of(temp_abs)
        .unwrap_or_else(|| op_path.with_file_name(temp_abs.file_name().unwrap_or_default()))
}

fn write_temp(path: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    let _ = fs::remove_file(path);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| WorkspaceError::io("create temp", path.to_path_buf(), error))?;
    file.write_all(bytes)
        .map_err(|error| WorkspaceError::io("write temp", path.to_path_buf(), error))?;
    file.sync_all()
        .map_err(|error| WorkspaceError::io("sync temp", path.to_path_buf(), error))
}

/// Retries operations transiently blocked by virus scanners, indexers or the
/// debouncer's file-id cache (Win32 32/1175) before giving up.
fn with_retry(
    mut op: impl FnMut() -> Result<(), windagent_platform::PlatformError>,
) -> Result<(), windagent_platform::PlatformError> {
    let mut last = None;
    for attempt in 0..5 {
        match op() {
            Ok(()) => return Ok(()),
            Err(error) if matches!(error.win32_code(), Some(32 | 1175)) && attempt < 4 => {
                last = Some(error);
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(error) => return Err(error),
        }
    }
    match last {
        Some(error) => Err(error),
        None => Err(windagent_platform::PlatformError::invalid_argument(
            "retry",
            "no attempt was made",
        )),
    }
}

fn remove_temps(steps: &[PreparedStep]) {
    for step in steps {
        if let Some(temp) = &step.temp_abs {
            let _ = fs::remove_file(temp);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use tempfile::TempDir;
    use windagent_store::paths::ProfileRoot;

    use super::*;
    use crate::WorkspaceError;
    use crate::changeset::ChangeSetDraft;
    use crate::registry::WorkspaceRegistry;

    /// Builds a temp workspace the same way `tests/common` does.
    fn fixture() -> (TempDir, Arc<Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        fs::create_dir_all(&root).expect("workspace root");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&root).expect("open workspace");
        (dir, workspace)
    }

    #[tokio::test]
    async fn create_in_missing_parent_dirs_creates_file_at_commit() {
        let (_dir, workspace) = fixture();
        let target = workspace.root().join("nested/deep/types.ts");
        assert!(
            !target.parent().unwrap().exists(),
            "parent dirs must not exist before the op"
        );

        let changeset = ChangeSetDraft::new(workspace.clone())
            .create("nested/deep/types.ts", "export {};\n")
            .expect("compile accepts a missing parent chain")
            .build()
            .expect("build changeset");
        assert!(
            !target.parent().unwrap().exists(),
            "compiling alone must not create directories"
        );

        workspace.commit(changeset).await.expect("commit");
        assert_eq!(
            fs::read_to_string(&target).expect("created file exists"),
            "export {};\n"
        );
    }

    #[test]
    fn create_with_file_as_parent_component_is_an_error() {
        let (_dir, workspace) = fixture();
        fs::write(workspace.root().join("blocker"), "not a directory").expect("write blocker");

        let result = ChangeSetDraft::new(workspace.clone()).create("blocker/types.ts", "x\n");
        let error = result.expect_err("a file as parent component must be refused");
        assert!(
            matches!(error, WorkspaceError::InvalidParams(_)),
            "{error:?}"
        );
        assert!(error.to_string().contains("not a directory"), "{error}");
        assert!(!workspace.root().join("blocker/types.ts").exists());
    }

    #[test]
    fn create_with_escaping_path_is_rejected() {
        let (dir, workspace) = fixture();

        let result = ChangeSetDraft::new(workspace.clone()).create("../evil/types.ts", "x\n");
        let error = result.expect_err("an escaping path must be rejected");
        assert!(
            matches!(error, WorkspaceError::OutsideWorkspace { .. }),
            "{error:?}"
        );
        assert!(!dir.path().join("evil/types.ts").exists());
    }
}
