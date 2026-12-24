//! ChangeSets: ordered file operations compiled from agent edits and applied
//! atomically (DES-G3-041).
//!
//! A ChangeSet is the only write path. Ops are validated before anything is
//! written, pre-images go into the content-addressed store, a journal is
//! fsynced once, then each target is replaced. Any failure rolls every target
//! back by comparing hashes, never by trusting journal progress flags.

mod commit;
pub(crate) mod compile;
mod journal;
mod recover;

pub use commit::{CommitStage, CommittedChangeSet, CommittedFile};
pub use compile::{ChangeSetDraft, Edit};
pub use recover::{
    RecoveryReport, cleanup_terminal_journals, recover_all, recover_workspace,
    recover_workspace_journals, remove_orphan_temps,
};

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windagent_types::{ChangeSetId, HunkId, SessionId, ToolCallId, TurnId, WorkspaceId};
use windagent_workspace_api::{ChangeSource, FileChangeStatus, VersionToken};

use crate::util::first16;
use crate::util::sha256_hex;

/// Kind of one ChangeSet op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    Create,
    Update,
    Delete,
    Rename,
}

impl OpKind {
    #[must_use]
    pub fn status(self) -> FileChangeStatus {
        match self {
            Self::Create => FileChangeStatus::Added,
            Self::Update => FileChangeStatus::Modified,
            Self::Delete => FileChangeStatus::Deleted,
            Self::Rename => FileChangeStatus::Renamed,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
            Self::Rename => "rename",
        }
    }
}

/// One line-based diff hunk with enough context to be reverted later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSetHunk {
    pub hunk_id: HunkId,
    /// 1-based first line in the pre-image.
    pub old_start: u64,
    pub old_lines: u64,
    /// 1-based first line in the post-image.
    pub new_start: u64,
    pub new_lines: u64,
    /// Changed pre-image lines, LF-normalised.
    pub old_text: String,
    /// Changed post-image lines, LF-normalised.
    pub new_text: String,
    /// Up to two unchanged post-image lines before the hunk (exact text).
    pub match_before: String,
    /// Up to two unchanged post-image lines after the hunk (exact text).
    pub match_after: String,
    pub preview: String,
}

/// One ordered operation in a ChangeSet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSetOp {
    pub kind: OpKind,
    /// Source path for rename, target path otherwise.
    pub path: PathBuf,
    /// Rename destination.
    pub to: Option<PathBuf>,
    pub base: Option<VersionToken>,
    /// New file bytes for create/update, absent for delete/rename.
    pub new_bytes: Option<Vec<u8>>,
    pub pre_hash: Option<String>,
    pub post_hash: Option<String>,
    pub added: u64,
    pub removed: u64,
    pub hunks: Vec<ChangeSetHunk>,
}

/// Metadata that identifies and attributes a ChangeSet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSetMeta {
    pub source: ChangeSource,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub tool_call_id: Option<ToolCallId>,
}

impl Default for ChangeSetMeta {
    fn default() -> Self {
        Self {
            source: ChangeSource::Agent,
            session_id: None,
            turn_id: None,
            tool_call_id: None,
        }
    }
}

/// An ordered set of file operations plus metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSet {
    pub id: ChangeSetId,
    pub workspace_id: WorkspaceId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub tool_call_id: Option<ToolCallId>,
    pub source: ChangeSource,
    pub created_ms: u64,
    pub ops: Vec<ChangeSetOp>,
}

impl ChangeSet {
    pub fn new(workspace_id: WorkspaceId, meta: ChangeSetMeta, ops: Vec<ChangeSetOp>) -> Self {
        Self {
            id: crate::util::new_changeset_id(),
            workspace_id,
            session_id: meta.session_id,
            turn_id: meta.turn_id,
            tool_call_id: meta.tool_call_id,
            source: meta.source,
            created_ms: crate::util::now_ms(),
            ops,
        }
    }
}

/// Builds a hunk id: first 16 hex of SHA-256(path + ranges + content).
pub(crate) fn hunk_id(
    display_path: &str,
    old_start: u64,
    old_lines: u64,
    new_start: u64,
    new_lines: u64,
    old_text: &str,
    new_text: &str,
) -> HunkId {
    let material = format!(
        "{display_path}|{old_start}|{old_lines}|{new_start}|{new_lines}|{old_text}|{new_text}"
    );
    HunkId::from(first16(&sha256_hex(material.as_bytes())))
}
