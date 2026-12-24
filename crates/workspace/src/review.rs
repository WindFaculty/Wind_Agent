//! Review, keep and revert (DES-G3-042).
//!
//! Every committed ChangeSet starts unreviewed. Reverting builds an inverse
//! ChangeSet (source `revert`) from the CURRENT file: a file-level revert only
//! applies when the current hash equals the ChangeSet's post-image hash, and
//! otherwise falls back to hunk-level. A hunk applies only when its context
//! still matches; otherwise it is reported as a conflict and nothing is
//! written for it. Reverts go through the normal commit path.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use windagent_types::{ChangeSetId, HunkId, SafeU64, SessionId, ToolCallId, TurnId, WorkspaceId};
use windagent_workspace_api::{
    ChangeSource, FileChangeStatus, ReviewAction, ReviewConflict, ReviewScope, VersionToken,
};

use crate::changeset::{ChangeSet, ChangeSetHunk, ChangeSetOp, OpKind};
use crate::error::WorkspaceError;
use crate::paths::path_string;
use crate::read::Document;

/// Review state of a file, hunk or ChangeSet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    Unreviewed,
    Kept,
    Reverted,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkReview {
    pub hunk_id: HunkId,
    pub state: ReviewState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReview {
    /// Current path: the destination for a rename.
    pub path: PathBuf,
    /// Previous path when this file was renamed.
    pub old_path: Option<PathBuf>,
    pub status: FileChangeStatus,
    pub state: ReviewState,
    pub hunks: Vec<HunkReview>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChangeSet {
    pub changeset: ChangeSet,
    pub files: Vec<FileReview>,
    pub state: ReviewState,
}

/// In-memory review registry for one workspace. F4 persists the same states in
/// the SQLite index and the event log.
#[derive(Default)]
pub struct ReviewStore {
    changesets: BTreeMap<ChangeSetId, StoredChangeSet>,
    order: Vec<ChangeSetId>,
}

impl ReviewStore {
    pub fn insert(&mut self, value: StoredChangeSet) {
        let id = value.changeset.id.clone();
        if self.changesets.insert(id.clone(), value).is_none() {
            self.order.push(id);
        }
    }

    pub fn get(&self, id: &ChangeSetId) -> Option<&StoredChangeSet> {
        self.changesets.get(id)
    }

    pub(crate) fn get_mut(&mut self, id: &ChangeSetId) -> Option<&mut StoredChangeSet> {
        self.changesets.get_mut(id)
    }

    pub fn list(&self) -> Vec<&StoredChangeSet> {
        self.order
            .iter()
            .filter_map(|id| self.changesets.get(id))
            .collect()
    }

    /// ChangeSets of one turn in reverse apply order (for turn-level revert).
    pub fn for_turn(&self, turn_id: &TurnId) -> Vec<&StoredChangeSet> {
        let mut matches: Vec<&StoredChangeSet> = self
            .order
            .iter()
            .filter_map(|id| self.changesets.get(id))
            .filter(|stored| stored.changeset.turn_id.as_ref() == Some(turn_id))
            .collect();
        matches.reverse();
        matches
    }
}

/// Review request, mirroring `changeset/review`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRequest {
    pub changeset_id: Option<ChangeSetId>,
    pub turn_id: Option<TurnId>,
    pub scope: ReviewScope,
    pub targets: Vec<String>,
    pub action: ReviewAction,
}

pub(crate) fn op_display_path(op: &ChangeSetOp) -> PathBuf {
    op.to.clone().unwrap_or_else(|| op.path.clone())
}

pub(crate) struct StateUpdate {
    pub(crate) changeset: ChangeSetId,
    pub(crate) path: PathBuf,
    pub(crate) hunk_id: Option<HunkId>,
    pub(crate) state: ReviewState,
}

pub(crate) struct OpOutcome {
    pub(crate) ops: Vec<ChangeSetOp>,
    pub(crate) reverted: Vec<String>,
    pub(crate) conflicts: Vec<ReviewConflict>,
    pub(crate) updates: Vec<StateUpdate>,
}

/// One file record needed to rebuild a ChangeSet after a restart (F4c).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredFile {
    /// New path for a rename, otherwise the changed path.
    pub path: String,
    pub old_path: Option<String>,
    pub op: String,
    pub pre_hash: Option<String>,
    pub post_hash: Option<String>,
    pub added: u64,
    pub removed: u64,
    pub review_state: String,
}

/// Persisted metadata used by the host to repopulate [`ReviewStore`] at
/// workspace open. Hunk bodies are recomputed from the CAS pre/post images.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredChangeSet {
    pub changeset_id: ChangeSetId,
    pub workspace_id: WorkspaceId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub tool_call_id: Option<ToolCallId>,
    pub source: ChangeSource,
    pub created_ms: u64,
    pub files: Vec<RestoredFile>,
}

pub(crate) fn parse_op_kind(value: &str) -> Option<OpKind> {
    match value {
        "create" => Some(OpKind::Create),
        "update" => Some(OpKind::Update),
        "delete" => Some(OpKind::Delete),
        "rename" => Some(OpKind::Rename),
        _ => None,
    }
}

pub(crate) fn select_ops(
    stored: &StoredChangeSet,
    request: &ReviewRequest,
) -> Result<Vec<ChangeSetOp>, WorkspaceError> {
    match request.scope {
        ReviewScope::All => Ok(stored.changeset.ops.clone()),
        ReviewScope::File => {
            if request.targets.is_empty() {
                return Err(WorkspaceError::InvalidParams(
                    "file review needs targets".to_string(),
                ));
            }
            Ok(stored
                .changeset
                .ops
                .iter()
                .filter(|op| {
                    request.targets.iter().any(|target| {
                        same_path(target, &op.path) || same_path(target, &op_display_path(op))
                    })
                })
                .cloned()
                .collect())
        }
        ReviewScope::Hunk => {
            if request.targets.is_empty() {
                return Err(WorkspaceError::InvalidParams(
                    "hunk review needs targets".to_string(),
                ));
            }
            let ops: Vec<ChangeSetOp> = stored
                .changeset
                .ops
                .iter()
                .filter(|op| {
                    op.hunks.iter().any(|hunk| {
                        request
                            .targets
                            .iter()
                            .any(|target| target == hunk.hunk_id.as_str())
                    })
                })
                .cloned()
                .collect();
            if ops.is_empty() {
                return Ok(Vec::new());
            }
            Ok(ops)
        }
    }
}

pub(crate) fn hunk_targets(request: &ReviewRequest, op: &ChangeSetOp) -> HashSet<HunkId> {
    if request.scope == ReviewScope::Hunk {
        op.hunks
            .iter()
            .filter(|hunk| {
                request
                    .targets
                    .iter()
                    .any(|target| target == hunk.hunk_id.as_str())
            })
            .map(|hunk| hunk.hunk_id.clone())
            .collect()
    } else {
        op.hunks.iter().map(|hunk| hunk.hunk_id.clone()).collect()
    }
}

pub(crate) fn selected_hunks<'a>(
    op: &'a ChangeSetOp,
    targets: &HashSet<HunkId>,
) -> Vec<&'a ChangeSetHunk> {
    op.hunks
        .iter()
        .filter(|hunk| targets.contains(&hunk.hunk_id))
        .collect()
}

pub(crate) fn same_path(target: &str, path: &Path) -> bool {
    let expected = path_string(path);
    expected.eq_ignore_ascii_case(&target.replace('\\', "/"))
        || expected
            .trim_start_matches("./")
            .eq_ignore_ascii_case(target.trim_start_matches("./"))
}

pub(crate) fn recalc_file(file: &mut FileReview) {
    if file
        .hunks
        .iter()
        .any(|hunk| hunk.state == ReviewState::Conflict)
    {
        file.state = ReviewState::Conflict;
        return;
    }
    if !file.hunks.is_empty()
        && file
            .hunks
            .iter()
            .all(|hunk| hunk.state == ReviewState::Reverted)
    {
        file.state = ReviewState::Reverted;
        return;
    }
    if !file.hunks.is_empty()
        && file
            .hunks
            .iter()
            .all(|hunk| hunk.state == ReviewState::Kept)
    {
        file.state = ReviewState::Kept;
        return;
    }
    if file.state != ReviewState::Reverted {
        file.state = ReviewState::Unreviewed;
    }
}

pub(crate) fn recalc_changeset(stored: &mut StoredChangeSet) {
    if stored
        .files
        .iter()
        .any(|file| file.state == ReviewState::Conflict)
    {
        stored.state = ReviewState::Conflict;
        return;
    }
    if stored
        .files
        .iter()
        .all(|file| file.state == ReviewState::Reverted)
    {
        stored.state = ReviewState::Reverted;
        return;
    }
    if stored
        .files
        .iter()
        .all(|file| file.state == ReviewState::Kept)
    {
        stored.state = ReviewState::Kept;
        return;
    }
    stored.state = ReviewState::Unreviewed;
}

/// Parses the string stored in `changeset_review` events.
pub(crate) fn parse_review_state(value: &str) -> Option<ReviewState> {
    match value {
        "unreviewed" => Some(ReviewState::Unreviewed),
        "kept" => Some(ReviewState::Kept),
        "reverted" => Some(ReviewState::Reverted),
        "conflict" => Some(ReviewState::Conflict),
        _ => None,
    }
}

pub(crate) fn expected_token(op: &ChangeSetOp) -> VersionToken {
    VersionToken {
        sha256: op.post_hash.clone().unwrap_or_else(|| "0".repeat(64)),
        size: SafeU64::saturating(
            op.new_bytes
                .as_ref()
                .map(|bytes| bytes.len() as u64)
                .unwrap_or(0),
        ),
        mtime_ms: SafeU64::new(0),
    }
}

pub(crate) fn zero_token() -> VersionToken {
    VersionToken {
        sha256: "0".repeat(64),
        size: SafeU64::new(0),
        mtime_ms: SafeU64::new(0),
    }
}

pub(crate) fn decode_for_diff(path: &Path, bytes: &[u8]) -> String {
    Document::load(path, bytes)
        .map(|document| document.lf_text())
        .unwrap_or_default()
}

/// Applies the inverse of `hunk` to LF-normalised `text` when its context still
/// matches exactly once.
pub(crate) fn apply_inverse_hunk(text: &str, hunk: &ChangeSetHunk) -> Option<String> {
    let needle = format!("{}{}{}", hunk.match_before, hunk.new_text, hunk.match_after);
    let replacement = format!("{}{}{}", hunk.match_before, hunk.old_text, hunk.match_after);
    if needle.is_empty() {
        return (text == hunk.new_text).then(|| hunk.old_text.clone());
    }
    let positions: Vec<usize> = text
        .match_indices(&needle)
        .map(|(index, _)| index)
        .collect();
    let position = match positions.len() {
        0 => return None,
        1 => positions[0],
        _ => {
            let hint = byte_offset_of_line(text, hunk.new_start as usize);
            if positions.contains(&hint) {
                hint
            } else {
                return None;
            }
        }
    };
    let mut result = String::with_capacity(text.len() + replacement.len());
    result.push_str(&text[..position]);
    result.push_str(&replacement);
    result.push_str(&text[position + needle.len()..]);
    Some(result)
}

fn byte_offset_of_line(text: &str, line: usize) -> usize {
    if line <= 1 {
        return 0;
    }
    text.split_inclusive('\n')
        .take(line - 1)
        .map(str::len)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changeset::compile::{join_lf, split_lf};

    fn hunk(old: &str, new: &str, before: &str, after: &str) -> ChangeSetHunk {
        ChangeSetHunk {
            hunk_id: HunkId::from("h"),
            old_start: 2,
            old_lines: 1,
            new_start: 2,
            new_lines: 1,
            old_text: old.to_string(),
            new_text: new.to_string(),
            match_before: before.to_string(),
            match_after: after.to_string(),
            preview: String::new(),
        }
    }

    #[test]
    fn inverse_hunks_apply_when_context_matches() {
        let hunk = hunk("two\n", "TWO\n", "one\n", "three\n");
        assert_eq!(
            apply_inverse_hunk("one\nTWO\nthree\n", &hunk).as_deref(),
            Some("one\ntwo\nthree\n")
        );
        assert_eq!(apply_inverse_hunk("one\nother\nthree\n", &hunk), None);
    }

    #[test]
    fn inverse_whole_file_hunks_rebuild_an_empty_post_image() {
        let hunk = hunk("a\nb\n", "", "", "");
        assert_eq!(apply_inverse_hunk("", &hunk).as_deref(), Some("a\nb\n"));
    }

    #[test]
    fn split_and_join_lf_round_trip() {
        let (lines, trailing) = split_lf("a\nb\n");
        assert_eq!(join_lf(&lines, trailing), "a\nb\n");
        let (lines, trailing) = split_lf("");
        assert_eq!(join_lf(&lines, trailing), "");
    }
}
