//! Narrow host interface used by the code service.
//!
//! The host process implements every trait in `runtime-host/src/ports/code.rs`.
//! Arguments and return values are owned data (`WorkspaceRef`, `PathBuf`, ids,
//! strings) so the service can later run in a separate process.

use std::path::PathBuf;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::broadcast;
use windagent_code_api::{GraphSemanticState, GraphState, LspLanguage, LspServerState};
use windagent_types::WorkspaceId;

/// Data snapshot of one open workspace. The core never keeps this across
/// requests, except for the running index and LSP servers (keyed by id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRef {
    pub id: WorkspaceId,
    pub root: PathBuf,
    pub display_root: PathBuf,
    pub name: String,
    /// Identity of this opening of the workspace (host `Arc::as_ptr` address).
    /// The host bridge keeps the `Arc` alive for indexes; core compares this
    /// to distinguish a close-and-reopen of the same folder from the same open.
    pub opening: usize,
}

/// File changes delivered to the index. Paths are relative to the workspace
/// root with `/` separators and may name secret or ignored files: the index
/// reads a file it does not know only after `list_files` returned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceChange {
    FilesChanged { paths: Vec<String> },
    RescanNeeded,
}

/// Host-facing events. Notification payloads stay protocol DTOs in the host;
/// the host maps these fields unchanged to `LspStatusNotification` and
/// `WorkspaceUpdate::CodegraphChanged`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeEvent {
    LspStatus {
        workspace_id: WorkspaceId,
        language: LspLanguage,
        state: LspServerState,
        server_path: Option<String>,
        version: Option<String>,
        error: Option<String>,
    },
    CodegraphChanged {
        workspace_id: WorkspaceId,
        snapshot: u64,
        state: GraphState,
        semantic: GraphSemanticState,
        changed_files: Vec<String>,
    },
}

/// Workspace lookup, profile path and batched file/change queries.
pub trait WorkspaceHost: Send + Sync {
    /// Profile folder (graph caches, installed language servers).
    fn profile_root(&self) -> PathBuf;
    /// An open workspace by id.
    fn workspace(&self, id: &WorkspaceId) -> Option<WorkspaceRef>;
    /// All open workspaces.
    fn workspaces(&self) -> Vec<WorkspaceRef>;
    /// Opens the workspace actor if the host has a record for it.
    fn ensure_workspace<'a>(&'a self, id: &'a WorkspaceId) -> BoxFuture<'a, Option<WorkspaceRef>>;
    /// All workspace files in one batch, already filtered by ignore rules and
    /// secret-file rules, with `/` separators relative to the root.
    fn list_files(&self, workspace: &WorkspaceRef) -> Result<Vec<String>, String>;
    /// Uncommitted workspace-relative paths in one batch.
    fn uncommitted_files<'a>(&'a self, workspace: &'a WorkspaceRef) -> BoxFuture<'a, Vec<String>>;
}

/// Watcher subscription and start for the code graph index.
pub trait WorkspaceWatch: Send + Sync {
    fn subscribe(&self, workspace: &WorkspaceRef) -> broadcast::Receiver<WorkspaceChange>;
    fn start_watcher(&self, workspace: &WorkspaceRef) -> Result<(), String>;
}

/// Audit sink for process-level records (`AuditKind::Process` in the host).
pub trait AuditHost: Send + Sync {
    fn record_process(&self, data: Value);
}

/// Event sink.
///
/// `publish` MUST NOT block and MUST NOT call back into `windagent-code`
/// (including through these host traits). The core calls it only after
/// releasing every internal lock; implementations enqueue or spawn the work.
pub trait EventHost: Send + Sync {
    fn publish(&self, event: CodeEvent);
}

/// Convenience supertrait implemented by the host's single connector.
pub trait CodeHost: WorkspaceHost + WorkspaceWatch + AuditHost + EventHost {}
impl<T: WorkspaceHost + WorkspaceWatch + AuditHost + EventHost> CodeHost for T {}
