//! The workspace contract over the engine.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use windagent_audit::AuditLog;
use windagent_disk::{ObjectStore, ProfileRoot};
use windagent_types::{ChangeSetId, HunkId, WorkspaceId};
use windagent_workspace_api::{self as api, CommandRun};

use crate::changeset::ChangeSetDraft;
use crate::{
    ChangeSet, ChangeSetMeta, CommittedChangeSet, FileEdit, GrepOptions, GrepResult,
    OutsideApproval, PathError, ReadResult, RepoMap, RepoMapOptions, ResolvedPath, TreeEntry,
    Workspace, WorkspaceError, paths, read, repomap, search,
};

impl api::Workspace for Workspace {
    fn id(&self) -> &WorkspaceId {
        self.id()
    }

    fn name(&self) -> &str {
        self.name()
    }

    fn root(&self) -> &Path {
        self.root()
    }

    fn display_root(&self) -> &Path {
        self.display_root()
    }

    fn profile(&self) -> &ProfileRoot {
        self.profile()
    }

    fn objects(&self) -> &ObjectStore {
        self.objects()
    }

    fn audit(&self) -> Option<&Arc<AuditLog>> {
        self.audit()
    }

    fn resolve(
        &self,
        input: &str,
        approval: Option<&OutsideApproval>,
    ) -> Result<ResolvedPath, PathError> {
        paths::resolve(self, input, approval)
    }

    fn approve_outside(&self, path: &Path) -> Result<OutsideApproval, PathError> {
        paths::approve_outside(path)
    }

    fn read_text_range(
        &self,
        path: &ResolvedPath,
        from: Option<u64>,
        lines: Option<u64>,
    ) -> Result<ReadResult, WorkspaceError> {
        read::read_text_range(self, path, from, lines)
    }

    fn list_tree(
        &self,
        dir: &ResolvedPath,
        depth: u32,
        include_ignored: bool,
    ) -> Result<Vec<TreeEntry>, WorkspaceError> {
        search::list_tree(self, dir, depth, include_ignored)
    }

    fn grep(&self, options: &GrepOptions<'_>) -> Result<GrepResult, WorkspaceError> {
        search::grep(self, options)
    }

    fn glob(&self, pattern: &str) -> Result<Vec<String>, WorkspaceError> {
        search::glob(self, pattern)
    }

    fn repo_map(&self, options: &RepoMapOptions<'_>) -> Result<RepoMap, WorkspaceError> {
        repomap::build_repo_map(self, options)
    }

    fn draft(
        &self,
        meta: ChangeSetMeta,
        edits: Vec<FileEdit>,
    ) -> Result<ChangeSet, WorkspaceError> {
        let mut draft = ChangeSetDraft::new(self).meta(meta);
        for edit in edits {
            draft = draft.edit(edit)?;
        }
        draft.build()
    }

    fn commit(
        &self,
        changeset: ChangeSet,
    ) -> BoxFuture<'_, Result<CommittedChangeSet, WorkspaceError>> {
        Box::pin(self.commit(changeset))
    }

    fn apply_review_state(
        &self,
        id: &ChangeSetId,
        path: Option<&str>,
        hunk: Option<&HunkId>,
        state: &str,
    ) -> bool {
        self.apply_review_state(id, path, hunk, state)
    }

    fn enter_command_run(&self) -> CommandRun<'_> {
        self.enter_command_run()
    }
}
