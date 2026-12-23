//! Write-ahead journal shared by commit and recovery (DES-G3-041).
//!
//! The first line is one JSON header with every step, temp path and pre-image
//! hash, written once and fsynced. Later lines are append-only progress
//! records. Recovery only trusts the final committed marker; everything else is
//! rolled back by comparing hashes.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windagent_store::paths::ProfileRoot;
use windagent_types::{ChangeSetId, WorkspaceId};
use windagent_workspace_api::ChangeSource;

use crate::error::WorkspaceError;

pub(crate) const JOURNAL_VERSION: u8 = 1;
pub(crate) const COMMITTED: &str = "committed";
pub(crate) const ROLLED_BACK: &str = "rolled-back";

/// One journal step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StepKind {
    Create,
    Update,
    Delete,
    Rename,
    /// Rewrite the file and move it to `to` in one op.
    UpdateMove,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct JournalStep {
    pub kind: StepKind,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct JournalHeader {
    pub v: u8,
    pub changeset_id: String,
    pub workspace_id: String,
    /// Canonical workspace root, used by recovery when the workspace is not
    /// open yet.
    pub workspace_root: String,
    pub created_ms: u64,
    pub source: ChangeSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub steps: Vec<JournalStep>,
}

/// A journal read from disk.
pub(crate) struct ParsedJournal {
    pub header: JournalHeader,
    /// Last state record found, if any.
    pub state: Option<String>,
}

impl ParsedJournal {
    pub(crate) fn is_terminal(&self) -> bool {
        matches!(self.state.as_deref(), Some(COMMITTED) | Some(ROLLED_BACK))
    }
}

pub(crate) fn journal_dir(profile: &ProfileRoot, workspace_id: &WorkspaceId) -> PathBuf {
    profile.journal_dir(workspace_id)
}

pub(crate) fn journal_path(
    profile: &ProfileRoot,
    workspace_id: &WorkspaceId,
    changeset_id: &ChangeSetId,
) -> PathBuf {
    journal_dir(profile, workspace_id).join(format!("{changeset_id}.json"))
}

/// Writes the header once and fsyncs it.
pub(crate) fn write_header(path: &Path, header: &JournalHeader) -> Result<(), WorkspaceError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| WorkspaceError::io("create journal dir", parent, error))?;
    }
    let mut bytes = serde_json::to_vec(header)
        .map_err(|error| WorkspaceError::Internal(format!("journal serialisation: {error}")))?;
    bytes.push(b'\n');
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| WorkspaceError::io("create journal", path, error))?;
    file.write_all(&bytes)
        .map_err(|error| WorkspaceError::io("write journal", path, error))?;
    file.sync_all()
        .map_err(|error| WorkspaceError::io("sync journal", path, error))
}

/// Appends one progress record without rewriting the header.
pub(crate) fn append_progress(
    path: &Path,
    record: &serde_json::Value,
    sync: bool,
) -> Result<(), WorkspaceError> {
    let mut bytes = serde_json::to_vec(record)
        .map_err(|error| WorkspaceError::Internal(format!("journal serialisation: {error}")))?;
    bytes.push(b'\n');
    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|error| WorkspaceError::io("open journal", path, error))?;
    file.write_all(&bytes)
        .map_err(|error| WorkspaceError::io("append journal", path, error))?;
    if sync {
        file.sync_data()
            .map_err(|error| WorkspaceError::io("sync journal", path, error))?;
    }
    Ok(())
}

pub(crate) fn append_state(
    path: &Path,
    state: &str,
    error: Option<&str>,
) -> Result<(), WorkspaceError> {
    let mut record = serde_json::json!({"kind": "state", "state": state});
    if let Some(error) = error {
        record["error"] = serde_json::Value::String(error.to_string());
    }
    append_progress(path, &record, true)
}

pub(crate) fn append_step(path: &Path, index: usize) -> Result<(), WorkspaceError> {
    append_progress(
        path,
        &serde_json::json!({"kind": "step", "index": index, "applied": true}),
        false,
    )
}

/// Reads a journal. Missing files are [`WorkspaceError::NotFound`].
pub(crate) fn read_journal(path: &Path) -> Result<ParsedJournal, WorkspaceError> {
    let mut file = File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            WorkspaceError::NotFound(path.to_string_lossy().into_owned())
        }
        _ => WorkspaceError::io("open journal", path, error),
    })?;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|error| WorkspaceError::io("read journal", path, error))?;
    let mut lines = text.split('\n');
    let header_line = lines
        .next()
        .ok_or_else(|| WorkspaceError::Internal(format!("empty journal {}", path.display())))?;
    let header: JournalHeader = serde_json::from_str(header_line).map_err(|error| {
        WorkspaceError::Internal(format!("corrupt journal {}: {error}", path.display()))
    })?;
    let mut state = None;
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(line)
            && let Some(value) = value.get("state").and_then(|state| state.as_str())
        {
            state = Some(value.to_string());
        }
    }
    Ok(ParsedJournal { header, state })
}

/// Every journal file under `profile/journal/<workspace_id>/`.
pub(crate) fn list_journals(profile: &ProfileRoot) -> Result<Vec<PathBuf>, WorkspaceError> {
    let root = profile.root().join("journal");
    let mut journals = Vec::new();
    let workspaces = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(journals),
        Err(error) => return Err(WorkspaceError::io("list journals", root, error)),
    };
    for workspace in workspaces {
        let workspace =
            workspace.map_err(|error| WorkspaceError::io("list journals", root.clone(), error))?;
        if !workspace
            .file_type()
            .map(|kind| kind.is_dir())
            .unwrap_or(false)
        {
            continue;
        }
        let entries = match fs::read_dir(workspace.path()) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries {
            let entry = entry
                .map_err(|error| WorkspaceError::io("list journals", workspace.path(), error))?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                journals.push(path);
            }
        }
    }
    journals.sort();
    Ok(journals)
}

/// True when the workspace has a journal that is not committed or rolled back.
pub(crate) fn has_unfinished(
    profile: &ProfileRoot,
    workspace_id: &WorkspaceId,
) -> Result<Option<PathBuf>, WorkspaceError> {
    let dir = journal_dir(profile, workspace_id);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(WorkspaceError::io("list journals", dir, error)),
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
        if let Ok(journal) = read_journal(&path)
            && !journal.is_terminal()
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
