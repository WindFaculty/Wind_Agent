//! Change sets, review notes and checkpoints.

use windagent_api_macros::dto;

use crate::ns::session::{FileChange, FileChangeKind, RewindScope};
use crate::value::{
    BlobId, ChangeId, ChangeNoteId, CheckpointId, Cursor, Empty, FileVersion, HunkId, LineRange,
    ModelRef, SafeU64, SessionId, TextQuote, ToolCallId, TurnId, Watermark, WorkspaceId,
};

crate::methods! {
    group B;
    /// Lists change sets of a workspace, newest first.
    query "change.list" ChangeList(ChangeListParams) -> ChangeListResult, v3 ["changeset/list"];
    /// Reads one change set with its files and hunks; only one file when `path` is set.
    query "change.get" ChangeGet(ChangeGetParams) -> Change, v3 ["changeset/get"];
    /// Returns the unified diff of one file in a change set.
    query "change.diff.get" ChangeDiffGet(ChangeDiffGetParams) -> ChangeDiffGetResult, v3 [];
    /// Keeps or reverts files or hunks of a change set, or of every change set of a turn.
    command "change.review" ChangeReview(ChangeReviewParams) -> ChangeReviewResult, v3 ["changeset/review"];
    /// Lists the files a session created or changed, one entry per path with its latest change set.
    query "change.file.list" ChangeFileList(ChangeFileListParams) -> ChangeFileListResult, v3 [];
    /// Adds a note on a file, or on a change set when `change_id` is set.
    command "change.note.add" ChangeNoteAdd(ChangeNoteAddParams) -> ChangeNote, v3 ["review/note.add"];
    /// Changes the text or the anchor of a note.
    command "change.note.update" ChangeNoteUpdate(ChangeNoteUpdateParams) -> ChangeNote, v3 ["review/note.update"];
    /// Marks a note as resolved or open again.
    command "change.note.resolve" ChangeNoteResolve(ChangeNoteResolveParams) -> ChangeNote, v3 ["review/note.resolve"];
    /// Deletes a note.
    command "change.note.delete" ChangeNoteDelete(ChangeNoteDeleteParams) -> Empty, v3 ["review/note.delete"];
    /// Lists notes of a workspace, of one file or of one change set.
    query "change.note.list" ChangeNoteList(ChangeNoteListParams) -> ChangeNoteListResult, v3 ["review/note.list"];
    /// Lists checkpoints of a workspace, newest first.
    query "checkpoint.list" CheckpointList(CheckpointListParams) -> CheckpointListResult, v3 ["checkpoint/list"];
    /// Lists files that differ between a checkpoint and another checkpoint or the working tree.
    query "checkpoint.diff" CheckpointDiff(CheckpointDiffParams) -> CheckpointDiffResult, v3 ["checkpoint/diff"];
    /// Restores files, the conversation or both to a checkpoint.
    command "checkpoint.restore" CheckpointRestore(CheckpointRestoreParams) -> CheckpointRestoreResult, v3 ["checkpoint/restore"];
}

#[dto]
pub enum ChangeSource {
    Agent,
    Subagent,
    ExternalAgent,
    User,
    Revert,
}

#[dto]
pub enum ReviewState {
    Unreviewed,
    Kept,
    Reverted,
    /// Some files or hunks are kept and others reverted.
    Partial,
    Conflict,
}

#[dto]
pub struct ChangeSummary {
    pub change_id: ChangeId,
    pub workspace_id: WorkspaceId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub tool_call_id: Option<ToolCallId>,
    pub source: ChangeSource,
    pub review_state: ReviewState,
    pub files: Vec<FileChange>,
    pub added_lines: SafeU64,
    pub removed_lines: SafeU64,
    pub created_ms: SafeU64,
}

#[dto]
pub struct Change {
    pub change_id: ChangeId,
    pub workspace_id: WorkspaceId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub tool_call_id: Option<ToolCallId>,
    pub source: ChangeSource,
    pub review_state: ReviewState,
    pub created_ms: SafeU64,
    /// Model that made the change, when known.
    pub model_ref: Option<ModelRef>,
    pub files: Vec<ChangeFile>,
}

#[dto]
pub struct ChangeFile {
    pub path: String,
    pub kind: FileChangeKind,
    /// Previous path of a renamed file.
    pub old_path: Option<String>,
    pub review_state: ReviewState,
    pub added_lines: SafeU64,
    pub removed_lines: SafeU64,
    pub hunks: Vec<ChangeHunk>,
    /// `true` for binary files; `hunks` is empty then.
    pub binary: bool,
    /// Content before the change, for whole-file views.
    pub before: Option<BlobId>,
    /// Content after the change, for whole-file views.
    pub after: Option<BlobId>,
}

#[dto]
pub struct ChangeHunk {
    pub hunk_id: HunkId,
    /// 1-based first line in the old file.
    pub old_start: SafeU64,
    pub old_lines: SafeU64,
    /// 1-based first line in the new file.
    pub new_start: SafeU64,
    pub new_lines: SafeU64,
    /// First lines of the diff text.
    pub preview: String,
    pub review_state: ReviewState,
}

#[dto]
pub struct ChangeListParams {
    pub workspace_id: WorkspaceId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub review_state: Option<ReviewState>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct ChangeListResult {
    pub items: Vec<ChangeSummary>,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `workspace:<id>`.
    pub watermark: Watermark,
}

#[dto]
pub struct ChangeGetParams {
    pub change_id: ChangeId,
    /// Returns only this file when set.
    pub path: Option<String>,
}

#[dto]
pub struct ChangeDiffGetParams {
    pub change_id: ChangeId,
    pub path: String,
}

#[dto]
pub struct ChangeDiffGetResult {
    /// Unified diff text; read large diffs in parts with `blob.read`.
    pub diff: BlobId,
    /// `true` for binary files; `diff` is empty then.
    pub binary: bool,
}

#[dto]
pub enum ReviewAction {
    Keep,
    Revert,
}

#[dto(tag = "kind")]
pub enum ReviewTarget {
    /// Every file and hunk.
    All,
    /// Whole files, by path relative to the workspace root.
    Files { paths: Vec<String> },
    /// Single hunks, by id.
    Hunks { hunk_ids: Vec<HunkId> },
}

#[dto]
pub struct ChangeReviewParams {
    /// Change set to review; omit to review every change set of `turn_id`.
    pub change_id: Option<ChangeId>,
    pub turn_id: Option<TurnId>,
    pub action: ReviewAction,
    pub target: ReviewTarget,
}

#[dto]
pub struct ReviewConflict {
    pub path: String,
    pub expected: Option<FileVersion>,
    pub actual: Option<FileVersion>,
    pub hunk_id: Option<HunkId>,
    /// Why the review could not be applied, in Vietnamese.
    pub reason: String,
}

#[dto]
pub struct ChangeReviewResult {
    /// Paths whose changes were reverted on disk.
    pub reverted: Vec<String>,
    pub conflicts: Vec<ReviewConflict>,
    /// Change sets after the review.
    pub changes: Vec<Change>,
}

#[dto]
pub struct ChangeFileListParams {
    pub session_id: SessionId,
}

#[dto]
pub struct SessionFileChange {
    pub path: String,
    pub kind: FileChangeKind,
    /// Previous path when the file was renamed.
    pub old_path: Option<String>,
    /// Change set that last touched the file.
    pub change_id: ChangeId,
    /// When that change set was made.
    pub changed_ms: SafeU64,
}

#[dto]
pub struct ChangeFileListResult {
    pub items: Vec<SessionFileChange>,
    /// Position in topic `session:<id>`.
    pub watermark: Watermark,
}

/// Where a note points in a file; the host keeps enough context to find it again after edits.
#[dto(tag = "kind")]
pub enum NoteAnchor {
    /// A line or a range of lines in the file, 1-based with both ends included.
    Line { range: LineRange },
    /// A passage of text, such as the text the user selected. A quote with a
    /// `selector` (text picked on an HTML preview page) is not moved by the
    /// host: the page finds it again itself.
    Quote { quote: TextQuote },
}

#[dto]
pub struct ChangeNote {
    pub note_id: ChangeNoteId,
    pub workspace_id: WorkspaceId,
    /// Change set the note was written on, when it is about a diff.
    pub change_id: Option<ChangeId>,
    pub path: String,
    pub anchor: NoteAnchor,
    pub body: String,
    pub resolved: bool,
    /// `true` when the anchored lines or text can no longer be found; the note is kept.
    pub outdated: bool,
    pub revision: SafeU64,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[dto]
pub struct ChangeNoteAddParams {
    pub workspace_id: WorkspaceId,
    /// Change set the note belongs to; omitted for notes on the file as it is now.
    pub change_id: Option<ChangeId>,
    pub path: String,
    pub anchor: NoteAnchor,
    pub body: String,
}

#[dto]
pub struct ChangeNoteUpdateParams {
    pub note_id: ChangeNoteId,
    /// Current revision; omitted to save without checking.
    pub expected_revision: Option<SafeU64>,
    pub body: Option<String>,
    pub anchor: Option<NoteAnchor>,
}

#[dto]
pub struct ChangeNoteResolveParams {
    pub note_id: ChangeNoteId,
    /// Current revision; omitted to save without checking.
    pub expected_revision: Option<SafeU64>,
    pub resolved: bool,
}

#[dto]
pub struct ChangeNoteDeleteParams {
    pub note_id: ChangeNoteId,
    /// Current revision; omitted to delete without checking.
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct ChangeNoteListParams {
    pub workspace_id: WorkspaceId,
    /// Only notes on this file.
    pub path: Option<String>,
    /// Only notes of this change set.
    pub change_id: Option<ChangeId>,
}

#[dto]
pub struct ChangeNoteListResult {
    pub items: Vec<ChangeNote>,
    /// Position in topic `workspace:<id>`.
    pub watermark: Watermark,
}

#[dto]
pub enum CheckpointKind {
    TurnStart,
    TurnEnd,
    Rescue,
}

#[dto]
pub struct Checkpoint {
    pub checkpoint_id: CheckpointId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub kind: CheckpointKind,
    pub created_ms: SafeU64,
    /// Files the checkpoint holds.
    pub files_changed: u32,
    /// Files skipped because they are ignored.
    pub ignored_skipped: u32,
}

#[dto]
pub struct CheckpointListParams {
    pub workspace_id: WorkspaceId,
}

#[dto]
pub struct CheckpointListResult {
    pub items: Vec<Checkpoint>,
}

#[dto(tag = "kind")]
pub enum CheckpointBaseline {
    /// Another checkpoint of the same workspace.
    Checkpoint { checkpoint_id: CheckpointId },
    /// Files as they are on disk now.
    WorkingTree,
}

#[dto]
pub struct CheckpointDiffParams {
    pub workspace_id: WorkspaceId,
    pub checkpoint_id: CheckpointId,
    /// Base to compare against; omitted compares a turn-end checkpoint with the start of its turn, and any other checkpoint with the working tree.
    pub against: Option<CheckpointBaseline>,
}

#[dto]
pub struct CheckpointDiffResult {
    pub files: Vec<FileChange>,
}

#[dto]
pub struct CheckpointRestoreParams {
    pub workspace_id: WorkspaceId,
    pub checkpoint_id: CheckpointId,
    pub scope: RewindScope,
    /// Session whose conversation is rewound; required for `conversation` and `both`.
    pub session_id: Option<SessionId>,
    /// Files to restore; only with scope `files`, all files when omitted.
    pub files: Option<Vec<String>>,
}

#[dto]
pub struct CheckpointRestoreResult {
    /// Checkpoint that holds what the restore replaced; restore it to undo.
    pub rescue_checkpoint_id: CheckpointId,
    /// Conversation position kept after the rewind; omitted for file-only restores.
    pub cutoff_seq: Option<SafeU64>,
}
