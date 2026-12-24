//! Workspace recovery entry points on [`Workspace`] and [`WorkspaceRegistry`].

use std::fs;

use windagent_store::cas::ObjectStore;

use crate::changeset::journal;
use crate::changeset::recover::{
    RecoveryReport, recover_all as recover_closed, remove_orphan_temps, rollback_journal,
};
use crate::error::WorkspaceError;

use super::{Workspace, WorkspaceRegistry};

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

impl WorkspaceRegistry {
    /// Startup recovery for every open workspace plus journals of workspaces
    /// that are not open yet.
    pub async fn recover_all(&self) -> Result<RecoveryReport, WorkspaceError> {
        let mut report = RecoveryReport::default();
        for workspace in self.list() {
            report.merge(recover_workspace(&workspace).await?);
        }
        report.merge(recover_closed(self.profile())?);
        Ok(report)
    }
}
