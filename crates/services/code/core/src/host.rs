//! What the code service needs around it.
//!
//! Inside the host's process the host implements these traits itself; in a
//! process of its own the service asks the host through
//! [`HostFiles`](windagent_code_api::HostFiles).

use std::path::PathBuf;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::broadcast;
pub use windagent_code_api::{CodeEvent, WorkspaceChange, WorkspaceRef};

/// Profile path and batched file queries.
pub trait WorkspaceHost: Send + Sync {
    /// Profile folder (graph caches, installed language servers).
    fn profile_root(&self) -> PathBuf;
    /// All workspace files in one batch, already filtered by ignore rules and
    /// secret-file rules, with `/` separators relative to the root. Blocks.
    fn list_files(&self, workspace: &WorkspaceRef) -> Result<Vec<String>, String>;
    /// Uncommitted workspace-relative paths in one batch.
    fn uncommitted_files<'a>(&'a self, workspace: &'a WorkspaceRef) -> BoxFuture<'a, Vec<String>>;
}

/// Watcher subscription and start for the code graph index.
pub trait WorkspaceWatch: Send + Sync {
    /// Every change that a later `list_files` may miss is reported.
    fn subscribe(&self, workspace: &WorkspaceRef) -> broadcast::Receiver<WorkspaceChange>;
    /// Sends [`WorkspaceChange::Mark`] to the subscribers of the workspace,
    /// behind every change so far. `false` when nobody would get it. Changes
    /// travel on their own, so a query uses this to not overtake them.
    fn mark<'a>(&'a self, workspace: &'a WorkspaceRef, mark: u64) -> BoxFuture<'a, bool>;
    /// Blocks while the watcher walks the tree.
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
