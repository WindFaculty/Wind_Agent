//! PoC P3: atomic multi-file ChangeSet commit for NTFS.
//!
//! Every ChangeSet is applied in place with a write-ahead journal and a
//! content-addressed pre-image store. A commit either applies all ops or, on
//! error/recovery, restores every touched path to its pre-image.
//!
//! All paths in ops are relative to the workspace root.

mod win;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const JOURNAL_FILE: &str = ".wa-journal.json";
pub const STORE_DIR: &str = "store";

const STATE_COMMITTING: &str = "committing";
const STATE_ROLLING_BACK: &str = "rolling-back";
const STATE_COMMITTED: &str = "committed";
const STATE_ROLLED_BACK: &str = "rolled-back";
const STATE_ROLLBACK_FAILED: &str = "rollback-failed";

#[derive(Debug, Clone)]
pub enum Op {
    Edit {
        path: PathBuf,
        base_sha256: String,
        new_bytes: Vec<u8>,
    },
    Create {
        path: PathBuf,
        new_bytes: Vec<u8>,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
        base_sha256: String,
    },
    Delete {
        path: PathBuf,
        base_sha256: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct ChangeSet {
    pub ops: Vec<Op>,
}

#[derive(Debug, Clone)]
pub struct CommitReport {
    pub id: String,
    pub steps: usize,
}

#[derive(Debug, Clone)]
pub struct CommitFailure {
    pub step: Option<usize>,
    pub os_code: Option<i32>,
    pub message: String,
    pub rolled_back: bool,
    pub rollback_errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RecoveryReport {
    pub journal_state: String,
    pub actions: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug)]
pub enum Error {
    Validation(String),
    Io(String),
    Commit(CommitFailure),
    Recovery(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Validation(m) | Error::Io(m) | Error::Recovery(m) => f.write_str(m),
            Error::Commit(c) => write!(
                f,
                "commit failed at step {:?} (os {:?}, rolled_back={}): {}",
                c.step, c.os_code, c.rolled_back, c.message
            ),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Step {
    kind: String,
    /// Target path; for rename this is the source.
    path: String,
    dest: Option<String>,
    temp: Option<String>,
    backup: Option<String>,
    pre_sha256: Option<String>,
    existed: bool,
    done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    id: String,
    state: String,
    steps: Vec<Step>,
    error: Option<String>,
}

struct Prepared {
    step: Step,
    target_abs: PathBuf,
    dest_abs: Option<PathBuf>,
    temp_abs: Option<PathBuf>,
}

struct Candidate {
    kind: &'static str,
    path: PathBuf,
    dest: Option<PathBuf>,
    new_bytes: Option<Vec<u8>>,
    preimage: Option<Vec<u8>>,
    pre_sha256: Option<String>,
    existed: bool,
}

pub struct Workspace {
    root: PathBuf,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

/// Reads the current journal state, if a journal exists and parses.
pub fn journal_state(root: &Path) -> Option<String> {
    let bytes = fs::read(root.join(JOURNAL_FILE)).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value.get("state")?.as_str().map(str::to_owned)
}

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{}", std::process::id(), nanos)
}

fn is_terminal(state: &str) -> bool {
    state == STATE_COMMITTED || state == STATE_ROLLED_BACK
}

fn rel_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn validate_rel(path: &Path) -> Result<(), Error> {
    if path.as_os_str().is_empty() {
        return Err(Error::Validation("empty path in ChangeSet".into()));
    }
    for component in path.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(Error::Validation(format!(
                "path must be relative and normal: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn sibling(rel: &Path, name: &str) -> PathBuf {
    match rel.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

fn write_sync_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn write_sync_truncate(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn io_context(context: &str, err: io::Error) -> Error {
    match err.raw_os_error() {
        Some(code) => Error::Io(format!("{context}: {err} (Win32 error {code})")),
        None => Error::Io(format!("{context}: {err}")),
    }
}

impl Workspace {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn journal_path(&self) -> PathBuf {
        self.root.join(JOURNAL_FILE)
    }

    pub fn commit(&self, changeset: &ChangeSet) -> Result<CommitReport, Error> {
        self.commit_with_hook(changeset, |_| Ok(()))
    }

    /// Same as `commit`, but calls `hook(step_index)` after each target has
    /// been replaced and before that step is marked done in the journal.
    /// Hook error (or process exit inside the hook) exercises the crash window.
    pub fn commit_with_hook<F>(
        &self,
        changeset: &ChangeSet,
        mut hook: F,
    ) -> Result<CommitReport, Error>
    where
        F: FnMut(usize) -> Result<(), String>,
    {
        if changeset.ops.is_empty() {
            return Err(Error::Validation("ChangeSet has no ops".into()));
        }
        let journal_path = self.journal_path();
        if journal_path.exists() {
            let existing = self.load_journal()?;
            if !is_terminal(&existing.state) {
                return Err(Error::Validation(format!(
                    "unfinished journal in state '{}'; run recovery first",
                    existing.state
                )));
            }
        }

        let (id, prepared) = self.prepare(changeset)?;
        let mut journal = Journal {
            id: id.clone(),
            state: STATE_COMMITTING.into(),
            steps: prepared.iter().map(|p| p.step.clone()).collect(),
            error: None,
        };
        if let Err(err) = self.write_journal(&journal) {
            self.cleanup_temps(&prepared);
            return Err(io_context("writing journal", err));
        }

        for (index, step) in prepared.iter().enumerate() {
            if let Err((code, message)) = Self::apply_step(step) {
                return Err(self.fail_commit(journal, index, code, message));
            }
            if let Err(message) = hook(index) {
                return Err(self.fail_commit(journal, index, None, message));
            }
            journal.steps[index].done = true;
            if let Err(err) = self.write_journal(&journal) {
                let code = err.raw_os_error();
                return Err(self.fail_commit(
                    journal,
                    index,
                    code,
                    format!("journal update after step {index}: {err}"),
                ));
            }
        }

        journal.state = STATE_COMMITTED.into();
        if let Err(err) = self.write_journal(&journal) {
            let code = err.raw_os_error();
            return Err(self.fail_commit(
                journal,
                changeset.ops.len() - 1,
                code,
                format!("final journal write: {err}"),
            ));
        }
        Ok(CommitReport {
            id,
            steps: changeset.ops.len(),
        })
    }

    /// Restores a non-terminal journal, if present. Returns None when there is
    /// nothing to recover.
    pub fn recover(&self) -> Result<Option<RecoveryReport>, Error> {
        let journal_path = self.journal_path();
        let journal_tmp = self.root.join(".wa-journal.json.new");
        if !journal_path.exists() {
            let _ = fs::remove_file(journal_tmp);
            return Ok(None);
        }
        let mut journal = self.load_journal()?;
        if is_terminal(&journal.state) {
            let _ = fs::remove_file(journal_tmp);
            return Ok(None);
        }

        journal.state = STATE_ROLLING_BACK.into();
        if let Err(err) = self.write_journal(&journal) {
            return Err(io_context("writing recovery journal", err));
        }
        let _ = fs::remove_file(journal_tmp);

        let outcome = self.rollback(&journal);
        journal.state = if outcome.errors.is_empty() {
            STATE_ROLLED_BACK.into()
        } else {
            STATE_ROLLBACK_FAILED.into()
        };
        if !outcome.errors.is_empty() {
            let previous = journal.error.take().unwrap_or_default();
            journal.error = Some(format!(
                "{previous}recovery rollback errors: {}",
                outcome.errors.join("; ")
            ));
        }
        self.write_journal(&journal)
            .map_err(|err| io_context("writing recovered journal", err))?;

        Ok(Some(RecoveryReport {
            journal_state: journal.state,
            actions: outcome.actions,
            errors: outcome.errors,
        }))
    }

    fn load_journal(&self) -> Result<Journal, Error> {
        let path = self.journal_path();
        let bytes = fs::read(&path).map_err(|e| io_context("reading journal", e))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| Error::Recovery(format!("corrupt journal {}: {e}", path.display())))
    }

    fn write_journal(&self, journal: &Journal) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(journal).map_err(io::Error::other)?;
        let tmp = self.root.join(".wa-journal.json.new");
        write_sync_truncate(&tmp, &bytes)?;
        win::move_file(&tmp, &self.journal_path(), true)
    }

    fn prepare(&self, changeset: &ChangeSet) -> Result<(String, Vec<Prepared>), Error> {
        let id = new_id();
        let mut seen: HashSet<String> = HashSet::new();
        let mut candidates: Vec<Candidate> = Vec::with_capacity(changeset.ops.len());

        for op in &changeset.ops {
            match op {
                Op::Edit {
                    path,
                    base_sha256,
                    new_bytes,
                } => {
                    validate_rel(path)?;
                    self.register(&mut seen, path)?;
                    let (preimage, pre_sha) = self.read_existing(path)?;
                    check_base(path, base_sha256, &pre_sha)?;
                    candidates.push(Candidate {
                        kind: "edit",
                        path: path.clone(),
                        dest: None,
                        new_bytes: Some(new_bytes.clone()),
                        preimage: Some(preimage),
                        pre_sha256: Some(pre_sha),
                        existed: true,
                    });
                }
                Op::Create { path, new_bytes } => {
                    validate_rel(path)?;
                    self.register(&mut seen, path)?;
                    let abs = self.root.join(path);
                    self.require_parent_dir(path)?;
                    if abs.exists() {
                        return Err(Error::Validation(format!(
                            "create target already exists: {}",
                            path.display()
                        )));
                    }
                    candidates.push(Candidate {
                        kind: "create",
                        path: path.clone(),
                        dest: None,
                        new_bytes: Some(new_bytes.clone()),
                        preimage: None,
                        pre_sha256: None,
                        existed: false,
                    });
                }
                Op::Rename {
                    from,
                    to,
                    base_sha256,
                } => {
                    validate_rel(from)?;
                    validate_rel(to)?;
                    self.register(&mut seen, from)?;
                    self.register(&mut seen, to)?;
                    let (preimage, pre_sha) = self.read_existing(from)?;
                    check_base(from, base_sha256, &pre_sha)?;
                    self.require_parent_dir(to)?;
                    if self.root.join(to).exists() {
                        return Err(Error::Validation(format!(
                            "rename destination already exists: {}",
                            to.display()
                        )));
                    }
                    candidates.push(Candidate {
                        kind: "rename",
                        path: from.clone(),
                        dest: Some(to.clone()),
                        new_bytes: None,
                        preimage: Some(preimage),
                        pre_sha256: Some(pre_sha),
                        existed: true,
                    });
                }
                Op::Delete { path, base_sha256 } => {
                    validate_rel(path)?;
                    self.register(&mut seen, path)?;
                    let (preimage, pre_sha) = self.read_existing(path)?;
                    check_base(path, base_sha256, &pre_sha)?;
                    candidates.push(Candidate {
                        kind: "delete",
                        path: path.clone(),
                        dest: None,
                        new_bytes: None,
                        preimage: Some(preimage),
                        pre_sha256: Some(pre_sha),
                        existed: true,
                    });
                }
            }
        }

        // Validation is complete. Only now create temps and backup copies.
        let mut prepared = Vec::with_capacity(candidates.len());
        for (index, candidate) in candidates.into_iter().enumerate() {
            let target_abs = self.root.join(&candidate.path);
            let mut temp_abs = None;
            let mut temp_rel = None;
            if let Some(bytes) = &candidate.new_bytes {
                let name = candidate
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into());
                let temp_name = format!(".{name}.wa-tmp-{id}");
                let abs = target_abs
                    .parent()
                    .expect("validated path has parent")
                    .join(&temp_name);
                let rel = sibling(&candidate.path, &temp_name);
                if let Err(err) = write_sync_new(&abs, bytes) {
                    let _ = fs::remove_file(&abs);
                    self.cleanup_temps(&prepared);
                    return Err(io_context(
                        &format!("writing temp for {}", candidate.path.display()),
                        err,
                    ));
                }
                temp_abs = Some(abs);
                temp_rel = Some(rel);
            }

            let backup_rel = match (&candidate.preimage, &candidate.pre_sha256) {
                (Some(bytes), Some(sha)) => match self.write_backup(sha, bytes, &id, index) {
                    Ok(rel) => Some(rel),
                    Err(err) => {
                        if let Some(abs) = &temp_abs {
                            let _ = fs::remove_file(abs);
                        }
                        self.cleanup_temps(&prepared);
                        return Err(err);
                    }
                },
                _ => None,
            };

            prepared.push(Prepared {
                step: Step {
                    kind: candidate.kind.into(),
                    path: rel_string(&candidate.path),
                    dest: candidate.dest.as_deref().map(rel_string),
                    temp: temp_rel.as_deref().map(rel_string),
                    backup: backup_rel.as_deref().map(rel_string),
                    pre_sha256: candidate.pre_sha256.clone(),
                    existed: candidate.existed,
                    done: false,
                },
                target_abs,
                dest_abs: candidate.dest.map(|p| self.root.join(p)),
                temp_abs,
            });
        }

        Ok((id, prepared))
    }

    fn register(&self, seen: &mut HashSet<String>, path: &Path) -> Result<(), Error> {
        // Windows paths are case-insensitive; reject duplicate targets.
        let key = path.to_string_lossy().to_lowercase();
        if !seen.insert(key) {
            return Err(Error::Validation(format!(
                "multiple ops touch the same path: {}",
                path.display()
            )));
        }
        Ok(())
    }

    fn read_existing(&self, rel: &Path) -> Result<(Vec<u8>, String), Error> {
        let abs = self.root.join(rel);
        let meta = fs::metadata(&abs)
            .map_err(|e| Error::Validation(format!("cannot stat {}: {e}", rel.display())))?;
        if !meta.is_file() {
            return Err(Error::Validation(format!(
                "not a regular file: {}",
                rel.display()
            )));
        }
        let bytes = fs::read(&abs)
            .map_err(|e| Error::Validation(format!("cannot read {}: {e}", rel.display())))?;
        let sha = sha256_hex(&bytes);
        Ok((bytes, sha))
    }

    fn require_parent_dir(&self, rel: &Path) -> Result<(), Error> {
        let abs = self.root.join(rel);
        let parent = abs
            .parent()
            .ok_or_else(|| Error::Validation(format!("path has no parent: {}", rel.display())))?;
        if !parent.is_dir() {
            return Err(Error::Validation(format!(
                "parent directory does not exist: {}",
                parent.display()
            )));
        }
        Ok(())
    }

    fn write_backup(
        &self,
        sha: &str,
        bytes: &[u8],
        id: &str,
        index: usize,
    ) -> Result<PathBuf, Error> {
        let dir = self.root.join(STORE_DIR);
        fs::create_dir_all(&dir).map_err(|e| io_context("creating store dir", e))?;
        let rel = PathBuf::from(STORE_DIR).join(sha);
        let abs = self.root.join(&rel);
        if abs.exists() {
            return Ok(rel);
        }
        let tmp = dir.join(format!(".tmp-{id}-{index}"));
        if let Err(err) = write_sync_new(&tmp, bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(io_context("writing backup temp", err));
        }
        match win::move_file(&tmp, &abs, false) {
            Ok(()) => Ok(rel),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&tmp);
                Ok(rel)
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                Err(io_context("publishing backup", err))
            }
        }
    }

    fn apply_step(step: &Prepared) -> Result<(), (Option<i32>, String)> {
        let (syscall, result) = match step.step.kind.as_str() {
            "edit" => (
                "ReplaceFileW",
                win::replace_file(
                    &step.target_abs,
                    step.temp_abs.as_ref().expect("edit has temp"),
                ),
            ),
            "create" => (
                "MoveFileExW",
                win::move_file(
                    step.temp_abs.as_ref().expect("create has temp"),
                    &step.target_abs,
                    false,
                ),
            ),
            "delete" => ("DeleteFileW", win::delete_file(&step.target_abs)),
            "rename" => (
                "MoveFileExW",
                win::move_file(
                    &step.target_abs,
                    step.dest_abs.as_ref().expect("rename has dest"),
                    false,
                ),
            ),
            other => unreachable!("unknown step kind {other}"),
        };
        result.map_err(|err| {
            let code = err.raw_os_error();
            let code_text = code.map(|c| c.to_string()).unwrap_or_else(|| "n/a".into());
            (
                code,
                format!(
                    "{syscall} on {} failed: {err} (Win32 error {code_text})",
                    step.step.path
                ),
            )
        })
    }

    fn fail_commit(
        &self,
        mut journal: Journal,
        step: usize,
        code: Option<i32>,
        message: String,
    ) -> Error {
        journal.state = STATE_ROLLING_BACK.into();
        journal.error = Some(format!(
            "step {step} ({}): {message}",
            journal.steps[step].kind
        ));
        let _ = self.write_journal(&journal);

        let outcome = self.rollback(&journal);
        journal.state = if outcome.errors.is_empty() {
            STATE_ROLLED_BACK.into()
        } else {
            STATE_ROLLBACK_FAILED.into()
        };
        if !outcome.errors.is_empty() {
            let previous = journal.error.take().unwrap_or_default();
            journal.error = Some(format!(
                "{previous}; rollback errors: {}",
                outcome.errors.join("; ")
            ));
        }
        let _ = self.write_journal(&journal);

        Error::Commit(CommitFailure {
            step: Some(step),
            os_code: code,
            message,
            rolled_back: outcome.errors.is_empty(),
            rollback_errors: outcome.errors,
        })
    }

    fn rollback(&self, journal: &Journal) -> RollbackOutcome {
        let mut outcome = RollbackOutcome::default();
        for (index, step) in journal.steps.iter().enumerate().rev() {
            let target = self.root.join(&step.path);
            match step.kind.as_str() {
                "edit" | "delete" => {
                    if step.existed {
                        match self.restore_if_changed(&target, step, index, &journal.id) {
                            Ok(true) => outcome.actions.push(format!("restored {}", step.path)),
                            Ok(false) => {}
                            Err(err) => outcome.errors.push(err),
                        }
                    }
                }
                "create" => {
                    if target.exists() {
                        match win::delete_file(&target) {
                            Ok(()) => outcome
                                .actions
                                .push(format!("deleted created {}", step.path)),
                            Err(err) => outcome.errors.push(format!(
                                "deleting created {} failed: {err} (Win32 error {:?})",
                                step.path,
                                err.raw_os_error()
                            )),
                        }
                    }
                }
                "rename" => {
                    if step.existed {
                        match self.restore_if_changed(&target, step, index, &journal.id) {
                            Ok(true) => outcome.actions.push(format!("restored {}", step.path)),
                            Ok(false) => {}
                            Err(err) => outcome.errors.push(err),
                        }
                    }
                    if let Some(dest) = &step.dest {
                        let dest_abs = self.root.join(dest);
                        if dest_abs.exists() {
                            match win::delete_file(&dest_abs) {
                                Ok(()) => outcome
                                    .actions
                                    .push(format!("deleted rename destination {dest}")),
                                Err(err) => outcome.errors.push(format!(
                                    "deleting rename destination {dest} failed: {err} (Win32 error {:?})",
                                    err.raw_os_error()
                                )),
                            }
                        }
                    }
                }
                other => outcome
                    .errors
                    .push(format!("unknown journal step kind {other}")),
            }
            if let Some(temp) = &step.temp {
                let temp_abs = self.root.join(temp);
                if temp_abs.exists() {
                    match fs::remove_file(&temp_abs) {
                        Ok(()) => outcome.actions.push(format!("removed temp {temp}")),
                        Err(err) => outcome
                            .errors
                            .push(format!("removing temp {temp} failed: {err}")),
                    }
                }
            }
        }
        outcome
    }

    /// Returns Ok(true) if the pre-image was written back, Ok(false) if the
    /// target already matches the pre-image.
    fn restore_if_changed(
        &self,
        target: &Path,
        step: &Step,
        index: usize,
        id: &str,
    ) -> Result<bool, String> {
        let pre_sha = step
            .pre_sha256
            .as_deref()
            .ok_or_else(|| format!("journal step for {} has no pre-image hash", step.path))?;

        if target.exists() {
            match fs::read(target) {
                Ok(current) if sha256_hex(&current) == pre_sha => return Ok(false),
                Ok(_) => {}
                Err(err) => {
                    return Err(format!("cannot read {} before restore: {err}", step.path));
                }
            }
        }

        let backup_rel = step
            .backup
            .as_deref()
            .ok_or_else(|| format!("journal step for {} has no backup", step.path))?;
        let bytes = fs::read(self.root.join(backup_rel))
            .map_err(|e| format!("reading backup {backup_rel} for {}: {e}", step.path))?;
        let got = sha256_hex(&bytes);
        if got != pre_sha {
            return Err(format!(
                "backup {backup_rel} for {} is corrupt: expected {pre_sha}, got {got}",
                step.path
            ));
        }

        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let restore_tmp = target
            .parent()
            .expect("target has parent")
            .join(format!(".{name}.wa-tmp-restore-{id}-{index}"));
        write_sync_truncate(&restore_tmp, &bytes)
            .map_err(|e| format!("writing restore temp for {}: {e}", step.path))?;

        let result = if target.exists() {
            win::replace_file(target, &restore_tmp)
        } else {
            win::move_file(&restore_tmp, target, false)
        };
        if let Err(err) = result {
            let _ = fs::remove_file(&restore_tmp);
            return Err(format!(
                "restoring {} failed: {err} (Win32 error {:?})",
                step.path,
                err.raw_os_error()
            ));
        }

        match fs::read(target) {
            Ok(restored) if sha256_hex(&restored) == pre_sha => Ok(true),
            Ok(restored) => Err(format!(
                "restored {} still mismatches: expected {pre_sha}, got {}",
                step.path,
                sha256_hex(&restored)
            )),
            Err(err) => Err(format!("cannot verify restored {}: {err}", step.path)),
        }
    }

    fn cleanup_temps(&self, prepared: &[Prepared]) {
        for step in prepared {
            if let Some(temp) = &step.temp_abs {
                let _ = fs::remove_file(temp);
            }
        }
    }
}

#[derive(Default)]
struct RollbackOutcome {
    actions: Vec<String>,
    errors: Vec<String>,
}

fn check_base(path: &Path, expected: &str, actual: &str) -> Result<(), Error> {
    if !expected.eq_ignore_ascii_case(actual) {
        return Err(Error::Validation(format!(
            "base hash mismatch for {}: expected {expected}, actual {actual}",
            path.display()
        )));
    }
    Ok(())
}
