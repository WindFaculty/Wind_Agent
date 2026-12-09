//! Startup recovery: roll back unfinished journals and delete orphan temps
//! (DES-G3-041, ADR-G3-006 "Bổ sung sau PoC").
//!
//! Recovery runs before the host serves requests. Each unfinished journal is
//! rolled back by comparing the current hash of every target with its pre-image
//! and post-image; progress flags are never trusted because a process can die
//! between replacing a file and appending the progress record.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use windagent_store::cas::{ObjectStore, Sha256Hex};
use windagent_store::paths::ProfileRoot;

use crate::changeset::journal::{self, JournalHeader, JournalStep, ROLLED_BACK, StepKind};
use crate::error::WorkspaceError;
use crate::registry::Workspace;
use crate::util::sha256_hex;

/// Summary of one recovery pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Journals examined (unfinished ones only).
    pub journals: u64,
    pub rolled_back: u64,
    pub failed: u64,
    pub files_restored: u64,
    pub temps_removed: u64,
    pub errors: Vec<String>,
}

impl RecoveryReport {
    fn merge(&mut self, other: RecoveryReport) {
        self.journals += other.journals;
        self.rolled_back += other.rolled_back;
        self.failed += other.failed;
        self.files_restored += other.files_restored;
        self.temps_removed += other.temps_removed;
        self.errors.extend(other.errors);
    }
}

/// Deletes terminal (committed or rolled-back) journals older than
/// `max_age_days`. Called once per host start (F4c).
pub fn cleanup_terminal_journals(
    profile: &ProfileRoot,
    max_age_days: u64,
) -> Result<u64, WorkspaceError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    let max_age_ms = max_age_days.saturating_mul(86_400_000);
    let mut removed = 0u64;
    for path in journal::list_journals(profile)? {
        let Ok(parsed) = journal::read_journal(&path) else {
            continue;
        };
        if !parsed.is_terminal() {
            continue;
        }
        if now.saturating_sub(parsed.header.created_ms) < max_age_ms {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(WorkspaceError::io("delete journal", path, error));
            }
        }
    }
    Ok(removed)
}

/// Rolls back every unfinished journal under `profile` and removes orphan temps
/// below the workspace roots recorded in those journals.
///
/// This is the startup path: the host is not serving requests yet, so no
/// concurrent commit can run. Callers that already opened workspaces should use
/// [`WorkspaceRegistry::recover_all`], which takes each workspace lock.
pub fn recover_all(profile: &ProfileRoot) -> Result<RecoveryReport, WorkspaceError> {
    let objects = ObjectStore::new(profile);
    let mut report = RecoveryReport::default();
    let mut roots = BTreeSet::new();
    for path in journal::list_journals(profile)? {
        let parsed = match journal::read_journal(&path) {
            Ok(parsed) => parsed,
            Err(error) => {
                report.failed += 1;
                report
                    .errors
                    .push(format!("reading {}: {error}", path.display()));
                continue;
            }
        };
        roots.insert(parsed.header.workspace_root.clone());
        if parsed.is_terminal() {
            continue;
        }
        report.journals += 1;
        let outcome = rollback_journal(&parsed.header, &objects, &path);
        report.files_restored += outcome.restored;
        if outcome.errors.is_empty() {
            report.rolled_back += 1;
        } else {
            report.failed += 1;
            report.errors.extend(outcome.errors);
        }
    }
    for root in roots {
        let root = PathBuf::from(&root);
        report.temps_removed += remove_orphan_temps(&root).unwrap_or_else(|error| {
            report.errors.push(error);
            0
        });
    }
    Ok(report)
}

/// Recovers the journals of one open workspace and cleans its orphan temps,
/// under the workspace ChangeSet lock.
pub async fn recover_workspace(workspace: &Workspace) -> Result<RecoveryReport, WorkspaceError> {
    recover_workspace_inner(workspace, true).await
}

/// Recovers unfinished journals of one open workspace synchronously, only
/// walking the workspace tree for orphan temps synchronously when unfinished
/// journals were present (avoiding multi-second tree walks on clean opens).
pub async fn recover_workspace_journals(
    workspace: &Workspace,
) -> Result<RecoveryReport, WorkspaceError> {
    recover_workspace_inner(workspace, false).await
}

async fn recover_workspace_inner(
    workspace: &Workspace,
    sweep_when_clean: bool,
) -> Result<RecoveryReport, WorkspaceError> {
    let _guard = workspace.acquire(None).await;
    let objects = ObjectStore::new(workspace.profile());
    let mut report = RecoveryReport::default();
    let dir = workspace.profile().journal_dir(workspace.id());
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if sweep_when_clean {
                report.temps_removed +=
                    remove_orphan_temps(workspace.root()).map_err(WorkspaceError::Internal)?;
            }
            return Ok(report);
        }
        Err(error) => {
            return Err(WorkspaceError::io("list journals", dir, error));
        }
    };
    for entry in entries {
        let entry =
            entry.map_err(|error| WorkspaceError::io("list journals", dir.clone(), error))?;
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            continue;
        }
        let parsed = match journal::read_journal(&path) {
            Ok(parsed) => parsed,
            Err(error) => {
                report.failed += 1;
                report
                    .errors
                    .push(format!("reading {}: {error}", path.display()));
                continue;
            }
        };
        if parsed.is_terminal() {
            continue;
        }
        report.journals += 1;
        let outcome = rollback_journal(&parsed.header, &objects, &path);
        report.files_restored += outcome.restored;
        if outcome.errors.is_empty() {
            report.rolled_back += 1;
        } else {
            report.failed += 1;
            report.errors.extend(outcome.errors);
        }
    }
    if report.journals > 0 || sweep_when_clean {
        report.temps_removed +=
            remove_orphan_temps(workspace.root()).map_err(WorkspaceError::Internal)?;
    }
    Ok(report)
}

impl crate::registry::WorkspaceRegistry {
    /// Startup recovery for every open workspace plus journals of workspaces
    /// that are not open yet.
    pub async fn recover_all(&self) -> Result<RecoveryReport, WorkspaceError> {
        let mut report = RecoveryReport::default();
        for workspace in self.list() {
            report.merge(recover_workspace(&workspace).await?);
        }
        report.merge(recover_all(self.profile())?);
        Ok(report)
    }
}

#[derive(Default)]
struct RollbackOutcome {
    restored: u64,
    errors: Vec<String>,
}

fn rollback_journal(
    header: &JournalHeader,
    objects: &ObjectStore,
    journal_path: &Path,
) -> RollbackOutcome {
    let root = PathBuf::from(&header.workspace_root);
    let mut outcome = RollbackOutcome::default();
    for step in header.steps.iter().rev() {
        if let Err(error) = rollback_step(&root, objects, step, &mut outcome) {
            outcome.errors.push(error);
        }
        if let Some(temp) = &step.temp {
            let temp = root.join(temp);
            if temp.exists() {
                match fs::remove_file(&temp) {
                    Ok(()) => {}
                    Err(error) => outcome
                        .errors
                        .push(format!("removing temp {}: {error}", temp.display())),
                }
            }
        }
    }
    let state = if outcome.errors.is_empty() {
        ROLLED_BACK
    } else {
        "rollback-failed"
    };
    let joined = outcome.errors.join("; ");
    let _ = journal::append_state(
        journal_path,
        state,
        if outcome.errors.is_empty() {
            None
        } else {
            Some(&joined)
        },
    );
    outcome
}

fn rollback_step(
    root: &Path,
    objects: &ObjectStore,
    step: &JournalStep,
    outcome: &mut RollbackOutcome,
) -> Result<(), String> {
    let target = root.join(&step.path);
    match step.kind {
        StepKind::Create => {
            if target.exists() {
                let bytes =
                    fs::read(&target).map_err(|error| format!("reading {}: {error}", step.path))?;
                if Some(sha256_hex(&bytes)) == step.post_hash {
                    windagent_platform::fs::delete_file(&target)
                        .map_err(|error| format!("deleting created {}: {error}", step.path))?;
                    outcome.restored += 1;
                } else {
                    return Err(format!(
                        "created file {} changed since the crash; left in place",
                        step.path
                    ));
                }
            }
        }
        StepKind::Update | StepKind::Delete | StepKind::Rename | StepKind::UpdateMove => {
            if let Some(pre_hash) = &step.pre_hash
                && restore_pre_image(&target, &step.path, pre_hash, objects)?
            {
                outcome.restored += 1;
            }
            if let Some(to) = &step.to {
                let destination = root.join(to);
                if destination.exists() {
                    let bytes = fs::read(&destination)
                        .map_err(|error| format!("reading {}: {error}", to))?;
                    if Some(sha256_hex(&bytes)) == step.post_hash {
                        windagent_platform::fs::delete_file(&destination)
                            .map_err(|error| format!("deleting moved {to}: {error}"))?;
                        outcome.restored += 1;
                    } else {
                        return Err(format!(
                            "moved file {to} changed since the crash; left in place"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn restore_pre_image(
    target: &Path,
    relative: &str,
    pre_hash: &str,
    objects: &ObjectStore,
) -> Result<bool, String> {
    if target.exists() {
        let current = fs::read(target).map_err(|error| format!("reading {relative}: {error}"))?;
        if sha256_hex(&current) == pre_hash {
            return Ok(false);
        }
    }
    let hash = Sha256Hex::parse(pre_hash)
        .map_err(|error| format!("invalid pre-image hash for {relative}: {error}"))?;
    let bytes = objects
        .get(&hash)
        .map_err(|error| format!("reading pre-image for {relative}: {error}"))?;
    if sha256_hex(&bytes) != pre_hash {
        return Err(format!("pre-image for {relative} is corrupt"));
    }
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let temp = target
        .parent()
        .ok_or_else(|| format!("{relative} has no parent"))?
        .join(format!(".{name}.wa-tmp-recover"));
    let written = (|| -> std::io::Result<()> {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(format!("writing restore temp for {relative}: {error}"));
    }
    let replaced = if target.exists() {
        windagent_platform::fs::replace_file(target, &temp)
    } else {
        windagent_platform::fs::move_file(&temp, target, false)
    };
    if let Err(error) = replaced {
        let _ = fs::remove_file(&temp);
        return Err(format!("restoring {relative}: {error}"));
    }
    let current = fs::read(target).map_err(|error| format!("verifying {relative}: {error}"))?;
    if sha256_hex(&current) == pre_hash {
        Ok(true)
    } else {
        Err(format!(
            "restored {relative} still mismatches its pre-image"
        ))
    }
}

/// Deletes leftover `*.wa-tmp-*` files below `root`. Returns the count.
pub fn remove_orphan_temps(root: &Path) -> Result<u64, String> {
    let mut removed = 0;
    walk(root, &mut removed)?;
    Ok(removed)
}

fn walk(dir: &Path, removed: &mut u64) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("listing {}: {error}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|error| format!("listing {}: {error}", dir.display()))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".windagent") {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|error| format!("stat {}: {error}", path.display()))?;
        if file_type.is_dir() {
            walk(&path, removed)?;
        } else if name.contains(".wa-tmp-") {
            fs::remove_file(&path)
                .map_err(|error| format!("removing {}: {error}", path.display()))?;
            *removed += 1;
        }
    }
    Ok(())
}
