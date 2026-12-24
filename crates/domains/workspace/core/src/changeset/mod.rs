//! ChangeSets: ordered file operations compiled from agent edits and applied
//! atomically (DES-G3-041).
//!
//! A ChangeSet is the only write path. Ops are validated before anything is
//! written, pre-images go into the content-addressed store, a journal is
//! fsynced once, then each target is replaced. Any failure rolls every target
//! back by comparing hashes, never by trusting journal progress flags.

pub(crate) mod commit;
pub(crate) mod compile;
pub(crate) mod journal;
pub(crate) mod recover;

pub use commit::CommitStage;
pub use compile::ChangeSetDraft;
pub use recover::{RecoveryReport, cleanup_terminal_journals, recover_all, remove_orphan_temps};

use windagent_types::{HunkId, WorkspaceId};
pub use windagent_workspace_api::{
    ChangeSet, ChangeSetHunk, ChangeSetMeta, ChangeSetOp, CommittedChangeSet, CommittedFile, Edit,
    FileEdit, OpKind,
};

use crate::util::first16;
use crate::util::sha256_hex;

/// Gives an ordered list of operations an id and a time.
#[must_use]
pub fn new_changeset(
    workspace_id: WorkspaceId,
    meta: ChangeSetMeta,
    ops: Vec<ChangeSetOp>,
) -> ChangeSet {
    ChangeSet {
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
