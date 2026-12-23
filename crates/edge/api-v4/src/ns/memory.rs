//! Memory entries and their maintenance.

use windagent_api_macros::dto;

use crate::value::{
    Cursor, Empty, JobAccepted, MemoryBatchId, MemoryId, MemoryUpkeepId, ModelRef, SafeU64,
    WorkspaceId,
};

crate::methods! {
    group C;
    /// Lists the memory entries of the profile and one workspace.
    query "memory.list" MemoryList(MemoryListParams) -> MemoryListResult, v3 ["memory/list"];
    /// Adds an entry, or changes the text of one; `memory_id` absent adds.
    command "memory.update" MemoryUpdate(MemoryUpdateParams) -> MemoryEntry, v3 ["memory/update"];
    /// Deletes one entry.
    command "memory.delete" MemoryDelete(MemoryDeleteParams) -> Empty, v3 ["memory/delete"];
    /// Reverts the entries one upkeep batch changed; entries edited since are reported as conflicts.
    command "memory.undo" MemoryUndo(MemoryUndoParams) -> MemoryUndoResult, v3 ["memory/undo"];
    /// Runs memory upkeep now; `Job.result` is the new `MemoryUpkeepReport`.
    job "memory.upkeep.run" MemoryUpkeepRun(MemoryUpkeepRunParams) -> JobAccepted => MemoryUpkeepReport, v3 ["memory/upkeep/run"];
    /// Lists upkeep reports, newest first, optionally of one scope or workspace.
    query "memory.upkeep.list" MemoryUpkeepList(MemoryUpkeepListParams) -> MemoryUpkeepListResult, v3 ["memory/upkeep/list"];
}

#[dto]
pub enum MemoryScope {
    User,
    Workspace,
}

#[dto]
pub enum MemorySource {
    Tool,
    Extraction,
    User,
}

#[dto]
pub struct MemoryEntry {
    pub memory_id: MemoryId,
    pub scope: MemoryScope,
    pub text: String,
    /// What supports the entry, such as the message it came from.
    pub evidence: Option<String>,
    pub source: MemorySource,
    /// Not yet seen by the owner; cleared by `memory.list` with `mark_seen`.
    pub is_new: bool,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
    pub revision: SafeU64,
}

#[dto]
pub struct MemoryListParams {
    pub workspace_id: WorkspaceId,
    /// Marks the returned entries as seen.
    pub mark_seen: Option<bool>,
}

#[dto]
pub struct MemoryListResult {
    pub items: Vec<MemoryEntry>,
}

#[dto]
pub struct MemoryUpdateParams {
    pub scope: MemoryScope,
    /// Required when `scope` is `workspace`.
    pub workspace_id: Option<WorkspaceId>,
    /// Entry to edit; absent adds a new entry.
    pub memory_id: Option<MemoryId>,
    pub text: String,
    /// Required when `memory_id` is set.
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct MemoryDeleteParams {
    pub scope: MemoryScope,
    /// Required when `scope` is `workspace`.
    pub workspace_id: Option<WorkspaceId>,
    pub memory_id: MemoryId,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct MemoryUndoParams {
    pub scope: MemoryScope,
    /// Required when `scope` is `workspace`.
    pub workspace_id: Option<WorkspaceId>,
    pub batch_id: MemoryBatchId,
}

#[dto]
pub struct MemoryUndoResult {
    /// `false` when the batch was already undone or every entry conflicted.
    pub undone: bool,
    /// Entries changed since the batch; they were left as they are.
    pub conflicts: Vec<MemoryId>,
}

#[dto]
pub struct MemoryUpkeepRunParams {
    pub scope: MemoryScope,
    /// Required when `scope` is `workspace`.
    pub workspace_id: Option<WorkspaceId>,
}

#[dto]
pub enum MemoryUpkeepStatus {
    Applied,
    NoChanges,
    Skipped,
    InvalidOutput,
    Failed,
}

#[dto]
pub enum MemoryDiffKind {
    Retired,
    Merged,
}

#[dto]
pub struct MemoryDiffItem {
    pub memory_id: MemoryId,
    pub kind: MemoryDiffKind,
    pub before: String,
    /// Text after a merge; absent for a retired entry.
    pub after: Option<String>,
    /// Why the entry changed, in Vietnamese.
    pub reason: Option<String>,
}

#[dto]
pub struct MemoryUpkeepReport {
    pub upkeep_id: MemoryUpkeepId,
    pub created_ms: SafeU64,
    pub scope: MemoryScope,
    pub workspace_id: Option<WorkspaceId>,
    pub model_ref: Option<ModelRef>,
    pub status: MemoryUpkeepStatus,
    /// Short summary, in Vietnamese.
    pub summary: String,
    /// Batch the upkeep applied; pass to `memory.undo`.
    pub batch_id: Option<MemoryBatchId>,
    pub diff: Vec<MemoryDiffItem>,
    /// Operations that were rejected, with why, in Vietnamese.
    pub skipped: Vec<String>,
    /// The applied batch was undone.
    pub undone: bool,
}

#[dto]
pub struct MemoryUpkeepListParams {
    pub scope: Option<MemoryScope>,
    pub workspace_id: Option<WorkspaceId>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct MemoryUpkeepListResult {
    pub items: Vec<MemoryUpkeepReport>,
    pub next_cursor: Option<Cursor>,
}
