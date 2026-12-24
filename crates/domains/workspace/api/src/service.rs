//! An open workspace, as other domains see it.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::future::BoxFuture;
use windagent_audit::AuditLog;
use windagent_disk::{ObjectStore, ProfileRoot};
use windagent_types::{ChangeSetId, HunkId, WorkspaceId};

use crate::{
    ChangeSet, ChangeSetMeta, CommittedChangeSet, FileEdit, GrepOptions, GrepResult,
    OutsideApproval, PathError, ReadResult, RepoMap, RepoMapOptions, ResolvedPath, TreeEntry,
    WorkspaceError,
};

/// A command that may write to the workspace is running while this lives.
pub struct CommandRun<'a> {
    running: &'a AtomicU64,
}

impl<'a> CommandRun<'a> {
    #[must_use]
    pub fn start(running: &'a AtomicU64) -> Self {
        running.fetch_add(1, Ordering::SeqCst);
        Self { running }
    }
}

impl Drop for CommandRun<'_> {
    fn drop(&mut self) {
        self.running.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The only way to the files of a project. Every path goes through
/// [`Self::resolve`], and every write is a change set.
pub trait Workspace: Send + Sync {
    fn id(&self) -> &WorkspaceId;
    fn name(&self) -> &str;
    /// Canonical root.
    fn root(&self) -> &Path;
    /// Root without the verbatim prefix of Windows.
    fn display_root(&self) -> &Path;
    fn profile(&self) -> &ProfileRoot;
    fn objects(&self) -> &ObjectStore;
    fn audit(&self) -> Option<&Arc<AuditLog>>;

    /// Keeps `input` inside the root, except for the exact path of `approval`.
    fn resolve(
        &self,
        input: &str,
        approval: Option<&OutsideApproval>,
    ) -> Result<ResolvedPath, PathError>;
    /// Binds an approval of the user to the place `path` leads to now.
    fn approve_outside(&self, path: &Path) -> Result<OutsideApproval, PathError>;

    /// Reads `lines` lines from the 1-based line `from`; all without them.
    fn read_text_range(
        &self,
        path: &ResolvedPath,
        from: Option<u64>,
        lines: Option<u64>,
    ) -> Result<ReadResult, WorkspaceError>;
    fn read_text(&self, path: &ResolvedPath) -> Result<ReadResult, WorkspaceError> {
        self.read_text_range(path, None, None)
    }
    fn list_tree(
        &self,
        dir: &ResolvedPath,
        depth: u32,
        include_ignored: bool,
    ) -> Result<Vec<TreeEntry>, WorkspaceError>;
    fn grep(&self, options: &GrepOptions<'_>) -> Result<GrepResult, WorkspaceError>;
    /// Ignored and secret files are left out.
    fn glob(&self, pattern: &str) -> Result<Vec<String>, WorkspaceError>;
    fn repo_map(&self, options: &RepoMapOptions<'_>) -> Result<RepoMap, WorkspaceError>;

    /// Works out what `edits` change; nothing is written.
    fn draft(&self, meta: ChangeSetMeta, edits: Vec<FileEdit>)
    -> Result<ChangeSet, WorkspaceError>;
    /// Writes a change set whole or not at all.
    fn commit(
        &self,
        changeset: ChangeSet,
    ) -> BoxFuture<'_, Result<CommittedChangeSet, WorkspaceError>>;
    /// Replays a review that was recorded earlier; false when nothing matches.
    fn apply_review_state(
        &self,
        id: &ChangeSetId,
        path: Option<&str>,
        hunk: Option<&HunkId>,
        state: &str,
    ) -> bool;

    fn enter_command_run(&self) -> CommandRun<'_>;
}
