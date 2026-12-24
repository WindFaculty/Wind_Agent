//! Edits, and the change sets they become.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windagent_types::{ChangeSetId, HunkId, SessionId, ToolCallId, TurnId, WorkspaceId};

use crate::{ChangeSource, FileChangeStatus, VersionToken};

/// One edit applied to an existing file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Replace the whole file content (line endings are normalised).
    Text(String),
    /// Apply a Codex-style `*** Begin Patch` envelope.
    ApplyPatch(String),
    /// Replace an exact string; without `replace_all` it must occur once.
    StrReplace {
        old: String,
        new: String,
        replace_all: bool,
    },
}

/// One file operation of a draft. Later ones see the files as they are on
/// disk, not what earlier ones would make of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileEdit {
    /// The file must not exist.
    Create { path: String, text: String },
    /// `base` is the version that was last read.
    Update {
        path: String,
        base: VersionToken,
        edit: Edit,
    },
    /// A Codex patch envelope over any number of files. Those in `known` must
    /// still have the version that was read; for the others the context of
    /// each hunk decides.
    Patch {
        text: String,
        known: HashMap<String, VersionToken>,
    },
}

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
