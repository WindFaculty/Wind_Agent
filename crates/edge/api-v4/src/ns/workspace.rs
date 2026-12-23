//! Workspaces: opening, storage, write access and the workspace event streams.

use windagent_api_macros::dto;

use crate::ns::change::{Change, ChangeNote, ChangeSource};
use crate::value::{ChangeNoteId, Empty, SafeU64, TurnId, Watermark, WorkspaceId};

crate::methods! {
    group A;
    /// Opens a workspace folder, or returns the open workspace for the same folder.
    command "workspace.open" WorkspaceOpen(WorkspaceOpenParams) -> Workspace, v3 ["workspace/open"];
    /// Closes the workspace and stops the sessions, tools and indexers bound to it.
    command "workspace.close" WorkspaceClose(WorkspaceIdParams) -> Workspace, v3 ["workspace/close"];
    /// Lists known workspaces, last opened first, with their activity counts.
    query "workspace.list" WorkspaceList(Empty) -> WorkspaceListResult, v3 ["workspace/list"];
    /// Changes where the workspace keeps its data.
    command "workspace.storage.set" WorkspaceStorageSet(WorkspaceStorageSetParams) -> Workspace, v3 ["workspace/set_storage"];
    /// Lets commands started in the workspace write to its folder.
    command "workspace.write.grant" WorkspaceWriteGrant(WorkspaceIdParams) -> Workspace, v3 ["workspace/grant_write"];
    /// Stops new commands from writing to the workspace folder.
    command "workspace.write.revoke" WorkspaceWriteRevoke(WorkspaceIdParams) -> WorkspaceWriteRevokeResult, v3 ["workspace/revoke_write"];
}

crate::topics! {
    /// Files, locks, reviews and the code graph of one workspace.
    keyed "workspace" WorkspaceTopic => WorkspaceEvent;
    /// Workspaces opened, closed or changed activity, in every workspace.
    single "workspaces" WorkspacesTopic => WorkspacesEvent;
}

#[dto]
pub enum StorageMode {
    /// Data stays in the host profile folder.
    AppData,
    /// Data lives in a folder inside the workspace.
    Workspace,
}

#[dto]
pub enum WriteGrant {
    Granted,
    Revoked,
    /// The sandbox mode does not need a write grant per workspace.
    NotApplicable,
}

#[dto]
pub struct Workspace {
    pub workspace_id: WorkspaceId,
    /// Absolute path of the folder.
    pub root: String,
    pub name: String,
    pub storage_mode: StorageMode,
    /// `true` while the workspace is open in the host.
    pub is_open: bool,
    pub write_grant: WriteGrant,
    pub session_count: u32,
    /// Background runs and orchestration workers working for this workspace now.
    pub running_worker_count: u32,
}

#[dto]
pub struct WorkspaceOpenParams {
    pub path: String,
}

#[dto]
pub struct WorkspaceIdParams {
    pub workspace_id: WorkspaceId,
}

#[dto]
pub struct WorkspaceStorageSetParams {
    pub workspace_id: WorkspaceId,
    pub mode: StorageMode,
}

#[dto]
pub struct WorkspaceListResult {
    pub items: Vec<Workspace>,
    /// Position in topic `workspaces`.
    pub watermark: Watermark,
}

#[dto]
pub struct WorkspaceWriteRevokeResult {
    pub workspace: Workspace,
    /// Commands already running in the workspace when writes were revoked.
    pub active_runs: u32,
}

#[dto]
pub struct WorkspaceLock {
    pub locked: bool,
    /// Turn that holds the edit lock.
    pub by_turn_id: Option<TurnId>,
}

#[dto]
pub struct WorkspaceFilesChanged {
    /// Paths relative to the workspace root that changed.
    pub paths: Vec<String>,
    pub source: ChangeSource,
    /// `true` when another program changed the files, not a session or the host.
    pub external: bool,
}

#[dto]
pub enum WorkspaceCodeGraphState {
    Idle,
    Indexing,
    Ready,
    Failed,
}

#[dto]
pub enum WorkspaceCodeGraphSemantic {
    Unavailable,
    Idle,
    Running,
    Ready,
    Stale,
    Failed,
}

/// The code graph was published again or changed state.
#[dto]
pub struct WorkspaceCodeGraph {
    /// Increases by one with every published graph; 0 when there is none yet.
    pub snapshot: SafeU64,
    pub state: WorkspaceCodeGraphState,
    pub semantic: WorkspaceCodeGraphSemantic,
    /// Files indexed by this snapshot; empty after a full scan.
    pub changed_files: Vec<String>,
}

/// Events on topic `workspace:<id>`.
#[dto(tag = "type", content = "data")]
pub enum WorkspaceEvent {
    /// Files on disk changed, by a session, the user or another program.
    #[serde(rename = "files.changed")]
    FilesChanged(WorkspaceFilesChanged),
    #[serde(rename = "lock.changed")]
    LockChanged(WorkspaceLock),
    /// A change set or one of its files changed review state, or was reverted.
    #[serde(rename = "review.changed")]
    ReviewChanged(Change),
    #[serde(rename = "note.added")]
    NoteAdded(ChangeNote),
    #[serde(rename = "note.updated")]
    NoteUpdated(ChangeNote),
    #[serde(rename = "note.deleted")]
    NoteDeleted { note_id: ChangeNoteId },
    #[serde(rename = "code_graph.changed")]
    CodeGraphChanged(WorkspaceCodeGraph),
}

/// Events on topic `workspaces`.
#[dto(tag = "type", content = "data")]
pub enum WorkspacesEvent {
    #[serde(rename = "workspace.created")]
    Created(Workspace),
    #[serde(rename = "workspace.updated")]
    Updated(Workspace),
}
