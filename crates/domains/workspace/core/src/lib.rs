//! MOD-WS-001 · Workspace Engine.
//!
//! This crate is the only path for agent and user file access in a workspace
//! (DES-G3-040..042, ADR-G3-006):
//!
//! - [`WorkspaceRegistry`] canonicalises roots and supports several open
//!   workspaces; the id is the first 16 hex of SHA-256 of the lowercased root.
//! - [`paths::resolve`] contains every request path to the root, refuses
//!   `..` escapes, alternate data streams, device names and junctions that
//!   resolve outside the root, and flags secret files (SEC-G3-004).
//! - [`read`] decodes UTF-8/UTF-16/legacy files, reports EOL style and returns
//!   a content version token; binary files return metadata only.
//! - [`changeset`] compiles create/update/delete/rename and Codex-style
//!   `apply_patch` edits, commits them atomically with a journal and a
//!   hash-based rollback, and recovers unfinished commits at startup.
//! - [`review`] keeps or reverts ChangeSets per hunk, file, ChangeSet or turn.
//! - [`snapshot`] detects external-agent changes and records them for review.
//! - [`watcher`] emits debounced external file change events.
//!
//! Policy decisions are not made here: [`WorkspaceError::OutsideWorkspace`] and
//! [`WorkspaceError::SecretFile`] are returned as typed outcomes so the caller
//! can turn them into approval prompts.

#![forbid(unsafe_code)]

pub mod changeset;
pub mod error;
pub mod paths;
pub mod read;
pub mod registry;
pub mod repomap;
pub mod review;
pub mod review_notes;
pub mod search;
pub mod snapshot;
pub mod watcher;

mod service;
mod util;

pub use changeset::{
    ChangeSet, ChangeSetDraft, ChangeSetHunk, ChangeSetMeta, ChangeSetOp, CommitStage,
    CommittedChangeSet, CommittedFile, Edit, FileEdit, OpKind, RecoveryReport,
    cleanup_terminal_journals, recover_all, remove_orphan_temps,
};
pub use error::{WorkspaceError, slash_path};
pub use paths::{
    OutsideApproval, PathError, ResolvedPath, SECRET_DIRS, approve_outside, is_secret_file, resolve,
};
pub use read::{
    BinaryRead, Eol, READ_CACHE_CAPACITY, ReadResult, TextEncoding, TextRead, read_text,
    read_text_range,
};
pub use registry::{
    Workspace, WorkspaceGuard, WorkspaceLockState, WorkspaceRegistry, recover_workspace,
    recover_workspace_journals, workspace_id_for,
};
pub use repomap::{REPO_MAP_HEADER, RepoMap, RepoMapOptions, build_repo_map};
pub use review::{
    FileReview, HunkReview, RestoredChangeSet, RestoredFile, ReviewRequest, ReviewState,
    ReviewStore, StoredChangeSet,
};
pub use search::{
    GREP_FILE_LIMIT, GrepMatch, GrepOptions, GrepResult, MAX_TREE_DEPTH, TreeEntry, glob, grep,
    list_tree,
};
pub use snapshot::{
    FileChange, FileChangeKind, FileFingerprint, Snapshot, diff, record_external_changes, snapshot,
    snapshot_with,
};
pub use watcher::{DEBOUNCE, EventSource, WRITE_ECHO_WINDOW, WorkspaceEvent};
