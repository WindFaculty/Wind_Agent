//! Files that differ between the guest and the workspace.

use windagent_api_macros::dto;

use crate::ns::vm::{VmIdParams, VmStatus};
use crate::value::{BlobId, Cursor, SafeU64, Watermark, VmId};

crate::methods! {
    group D;
    /// Files changed in the guest that the workspace does not have, by path.
    query "vm.sync.changes" VmSyncChanges(VmIdParams) -> VmSyncChangesResult, v3 ["vm/changes"];
    /// Both sides of one changed file.
    query "vm.sync.diff" VmSyncDiff(VmSyncDiffParams) -> VmSyncDiffResult, v3 ["vm/diff"];
    /// What was synchronised, newest first.
    query "vm.sync.log" VmSyncLog(VmSyncLogParams) -> VmSyncLogResult, v3 ["vm/sync_log"];
    /// Keeps one side of a conflicting file.
    command "vm.sync.resolve" VmSyncResolve(VmSyncResolveParams) -> VmStatus, v3 ["vm/resolve_conflict"];
}

#[dto]
pub enum VmFileChangeKind {
    Added,
    Modified,
    Deleted,
}

#[dto]
pub struct VmFileChange {
    pub path: String,
    pub change: VmFileChangeKind,
    /// Changed differently on both sides.
    pub conflict: bool,
    pub guest_size: Option<SafeU64>,
}

#[dto]
pub struct VmSyncChangesResult {
    pub items: Vec<VmFileChange>,
    pub computed_ms: SafeU64,
}

#[dto]
pub struct VmSyncDiffParams {
    pub vm_id: VmId,
    pub path: String,
}

#[dto]
pub struct VmSyncDiffResult {
    pub path: String,
    /// Omitted when the file is not in the workspace, or is not shown.
    pub host: Option<BlobId>,
    /// Omitted when the guest deleted the file, or it is not shown.
    pub guest: Option<BlobId>,
    pub binary: bool,
    /// Over 1 MiB.
    pub too_large: bool,
}

#[dto]
pub enum VmSyncDirection {
    HostToVm,
    VmToWork,
    Import,
    Export,
    Resolve,
}

#[dto]
pub enum VmSyncTrigger {
    Exec,
    TurnStart,
    TurnEnd,
    User,
}

#[dto]
pub struct VmSyncEntry {
    pub at_ms: SafeU64,
    pub direction: VmSyncDirection,
    pub trigger: VmSyncTrigger,
    pub files_changed: u32,
    pub files_deleted: u32,
    pub conflicts: Vec<String>,
    pub duration_ms: SafeU64,
    /// In Vietnamese.
    pub error: Option<String>,
}

#[dto]
pub struct VmSyncLogParams {
    pub vm_id: VmId,
    pub cursor: Option<Cursor>,
    /// 100 when omitted, at most 500.
    pub limit: Option<u32>,
}

#[dto]
pub struct VmSyncLogResult {
    pub items: Vec<VmSyncEntry>,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `vm:<vm_id>`.
    pub watermark: Watermark,
}

#[dto]
pub enum VmConflictSide {
    /// Keep the workspace file.
    Host,
    /// Bring the guest file into the workspace.
    Guest,
}

#[dto]
pub struct VmSyncResolveParams {
    pub vm_id: VmId,
    /// Relative, with `/`.
    pub path: String,
    pub keep: VmConflictSide,
}
