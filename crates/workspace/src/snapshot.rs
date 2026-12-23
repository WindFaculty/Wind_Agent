//! Snapshot and diff support for external agents (DES-G3-034, used by F7).
//!
//! A snapshot maps every non-ignored file to its size, mtime and SHA-256. The
//! hash is only recomputed when size or mtime changed since the previous
//! snapshot. External agent runs are bracketed by snapshots; the diff and the
//! CAS pre-images become a recorded ChangeSet (`source: external_agent`) that
//! the user can review and revert, without committing anything to disk.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use windagent_store::cas::Sha256Hex;
use windagent_types::{SafeU64, WorkspaceId};
use windagent_workspace_api::{ChangeSource, VersionToken};

use crate::changeset::compile::diff_hunks;
use crate::changeset::{ChangeSet, ChangeSetMeta, ChangeSetOp, OpKind};
use crate::error::WorkspaceError;
use crate::paths::path_string;
use crate::read::Document;
use crate::registry::Workspace;
use crate::search::walk_files;
use crate::util::{new_changeset_id, sha256_hex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFingerprint {
    pub size: u64,
    pub mtime_ms: u64,
    /// Full-resolution mtime used to decide whether the cached hash is still valid.
    pub mtime_ns: u128,
    pub sha256: String,
    /// The hash was taken while the mtime was still racy; never reuse it.
    pub racy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub workspace_id: WorkspaceId,
    pub files: BTreeMap<String, FileFingerprint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeKind {
    Created,
    Updated,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub kind: FileChangeKind,
    pub before: Option<FileFingerprint>,
    pub after: Option<FileFingerprint>,
}

/// Captures a snapshot of every non-ignored file.
pub fn snapshot(workspace: &Workspace) -> Result<Snapshot, WorkspaceError> {
    snapshot_with(workspace, None)
}

/// Captures a snapshot, reusing hashes from `previous` when size and mtime are
/// unchanged.
pub fn snapshot_with(
    workspace: &Workspace,
    previous: Option<&Snapshot>,
) -> Result<Snapshot, WorkspaceError> {
    let mut files = BTreeMap::new();
    for relative in walk_files(workspace, true)? {
        let absolute = workspace.root().join(&relative);
        let metadata = match fs::metadata(&absolute) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if !metadata.is_file() {
            continue;
        }
        let key = path_string(&relative);
        let size = metadata.len();
        let mtime_ms = mtime_ms(&metadata);
        let mtime_ns = mtime_ns(&metadata);
        let sha256 = previous
            .and_then(|previous| previous.files.get(&key))
            .filter(|fingerprint| {
                !fingerprint.racy && fingerprint.size == size && fingerprint.mtime_ns == mtime_ns
            })
            .map(|fingerprint| fingerprint.sha256.clone())
            .unwrap_or_else(|| {
                fs::read(&absolute)
                    .map(|bytes| sha256_hex(&bytes))
                    .unwrap_or_default()
            });
        files.insert(
            key,
            FileFingerprint {
                size,
                mtime_ms,
                mtime_ns,
                racy: is_racy(&metadata),
                sha256,
            },
        );
    }
    Ok(Snapshot {
        workspace_id: workspace.id().clone(),
        files,
    })
}

/// Computes created/updated/deleted files between two snapshots.
pub fn diff(before: &Snapshot, after: &Snapshot) -> Vec<FileChange> {
    let mut changes = Vec::new();
    let mut keys: Vec<&String> = before.files.keys().chain(after.files.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let old = before.files.get(key);
        let new = after.files.get(key);
        match (old, new) {
            (None, Some(new)) => changes.push(FileChange {
                path: key.clone(),
                kind: FileChangeKind::Created,
                before: None,
                after: Some(new.clone()),
            }),
            (Some(old), None) => changes.push(FileChange {
                path: key.clone(),
                kind: FileChangeKind::Deleted,
                before: Some(old.clone()),
                after: None,
            }),
            (Some(old), Some(new)) if old.sha256 != new.sha256 => changes.push(FileChange {
                path: key.clone(),
                kind: FileChangeKind::Updated,
                before: Some(old.clone()),
                after: Some(new.clone()),
            }),
            _ => {}
        }
    }
    changes
}

/// Turns a diff plus CAS pre-images into a recorded ChangeSet. The files are
/// already on disk, so nothing is committed; the ChangeSet is registered for
/// review and audit.
pub fn record_external_changes(
    workspace: &Workspace,
    changes: &[FileChange],
    meta: ChangeSetMeta,
) -> Result<ChangeSet, WorkspaceError> {
    let mut ops = Vec::new();
    for change in changes {
        let path = PathBuf::from(change.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        match change.kind {
            FileChangeKind::Created => {
                let after = change.after.as_ref().ok_or_else(|| {
                    WorkspaceError::InvalidParams("created change has no after image".to_string())
                })?;
                let bytes = read_and_verify(workspace, &path, after)?;
                let hunks = diff_hunks(&change.path, "", &decode(&path, &bytes));
                ops.push(ChangeSetOp {
                    kind: OpKind::Create,
                    path,
                    to: None,
                    base: None,
                    new_bytes: Some(bytes.clone()),
                    pre_hash: None,
                    post_hash: Some(after.sha256.clone()),
                    added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
                    removed: 0,
                    hunks,
                });
            }
            FileChangeKind::Updated => {
                let before = change.before.as_ref().ok_or_else(|| {
                    WorkspaceError::InvalidParams("updated change has no before image".to_string())
                })?;
                let after = change.after.as_ref().ok_or_else(|| {
                    WorkspaceError::InvalidParams("updated change has no after image".to_string())
                })?;
                let bytes = read_and_verify(workspace, &path, after)?;
                let pre = pre_image(workspace, &before.sha256)?;
                let hunks = diff_hunks(&change.path, &decode(&path, &pre), &decode(&path, &bytes));
                ops.push(ChangeSetOp {
                    kind: OpKind::Update,
                    path,
                    to: None,
                    base: Some(fingerprint_token(before)),
                    new_bytes: Some(bytes.clone()),
                    pre_hash: Some(before.sha256.clone()),
                    post_hash: Some(after.sha256.clone()),
                    added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
                    removed: hunks.iter().map(|hunk| hunk.old_lines).sum(),
                    hunks,
                });
            }
            FileChangeKind::Deleted => {
                let before = change.before.as_ref().ok_or_else(|| {
                    WorkspaceError::InvalidParams("deleted change has no before image".to_string())
                })?;
                let pre = pre_image(workspace, &before.sha256)?;
                let hunks = diff_hunks(&change.path, &decode(&path, &pre), "");
                ops.push(ChangeSetOp {
                    kind: OpKind::Delete,
                    path,
                    to: None,
                    base: Some(fingerprint_token(before)),
                    new_bytes: None,
                    pre_hash: Some(before.sha256.clone()),
                    post_hash: None,
                    added: 0,
                    removed: hunks.iter().map(|hunk| hunk.old_lines).sum(),
                    hunks,
                });
            }
        }
    }
    if ops.is_empty() {
        return Err(WorkspaceError::InvalidParams(
            "external change has no file operations".to_string(),
        ));
    }
    let changeset = ChangeSet {
        id: new_changeset_id(),
        workspace_id: workspace.id().clone(),
        session_id: meta.session_id,
        turn_id: meta.turn_id,
        tool_call_id: meta.tool_call_id,
        source: ChangeSource::ExternalAgent,
        created_ms: crate::util::now_ms(),
        ops,
    };
    workspace.record_changeset(&changeset);
    Ok(changeset)
}

fn read_and_verify(
    workspace: &Workspace,
    path: &Path,
    fingerprint: &FileFingerprint,
) -> Result<Vec<u8>, WorkspaceError> {
    let absolute = workspace.root().join(path);
    let bytes =
        fs::read(&absolute).map_err(|error| WorkspaceError::io("read", absolute.clone(), error))?;
    if sha256_hex(&bytes) != fingerprint.sha256 {
        return Err(WorkspaceError::Internal(format!(
            "file {} changed while recording external changes",
            path.display()
        )));
    }
    Ok(bytes)
}

fn pre_image(workspace: &Workspace, hash: &str) -> Result<Vec<u8>, WorkspaceError> {
    let hash =
        Sha256Hex::parse(hash).map_err(|error| WorkspaceError::Internal(error.to_string()))?;
    Ok(workspace.objects().get(&hash)?)
}

fn fingerprint_token(fingerprint: &FileFingerprint) -> VersionToken {
    VersionToken {
        sha256: fingerprint.sha256.clone(),
        size: SafeU64::saturating(fingerprint.size),
        mtime_ms: SafeU64::saturating(fingerprint.mtime_ms),
    }
}

fn decode(path: &Path, bytes: &[u8]) -> String {
    Document::load(path, bytes)
        .map(|document| document.lf_text())
        .unwrap_or_default()
}

fn mtime_ms(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .unwrap_or(SystemTime::UNIX_EPOCH)
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// Window inside which a file's mtime is too close to "now" to prove it has
/// not changed since: NTFS stamps LastWriteTime from the coarse system clock
/// (1-16 ms), so two same-size writes can share one mtime. Like git's
/// "racily clean" rule, hashes taken inside this window are never reused.
const RACY_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

fn is_racy(metadata: &fs::Metadata) -> bool {
    metadata
        .modified()
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_none_or(|age| age < RACY_WINDOW)
}

/// Full-resolution modification time (NTFS: 100 ns). Cache keys use it so a
/// same-size rewrite inside one millisecond is never mistaken for "unchanged".
fn mtime_ns(metadata: &fs::Metadata) -> u128 {
    metadata
        .modified()
        .unwrap_or(SystemTime::UNIX_EPOCH)
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingerprint(hash: &str) -> FileFingerprint {
        FileFingerprint {
            size: 1,
            mtime_ms: 0,
            mtime_ns: 0,
            sha256: hash.to_string(),
            racy: false,
        }
    }

    #[test]
    fn diff_reports_create_update_delete() {
        let before = Snapshot {
            workspace_id: WorkspaceId::from("w"),
            files: BTreeMap::from([
                ("a.txt".to_string(), fingerprint("a")),
                ("b.txt".to_string(), fingerprint("b")),
            ]),
        };
        let after = Snapshot {
            workspace_id: WorkspaceId::from("w"),
            files: BTreeMap::from([
                ("b.txt".to_string(), fingerprint("b2")),
                ("c.txt".to_string(), fingerprint("c")),
            ]),
        };
        let changes = diff(&before, &after);
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[0].path, "a.txt");
        assert_eq!(changes[0].kind, FileChangeKind::Deleted);
        assert_eq!(changes[1].path, "b.txt");
        assert_eq!(changes[1].kind, FileChangeKind::Updated);
        assert_eq!(changes[2].path, "c.txt");
        assert_eq!(changes[2].kind, FileChangeKind::Created);
    }
}
