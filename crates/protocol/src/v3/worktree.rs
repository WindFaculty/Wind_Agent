//! Worktree registry listing and guarded cleanup (DOC-AUTO-004 · PH17,
//! TASK-ORCH-017): list worktrees with age/size/Git state/source, preview a
//! cleanup rule, then apply exactly the previewed ids with the one-shot token.

pub use windagent_scm_api::{
    WorktreeCleanupApplyParams, WorktreeCleanupApplyResult, WorktreeCleanupEntry,
    WorktreeCleanupPreviewParams, WorktreeCleanupPreviewResult, WorktreeCleanupRules,
    WorktreeFailedEntry, WorktreeGitState, WorktreeKeptEntry, WorktreeListEntry,
    WorktreeListParams, WorktreeListResult,
};

pub const WORKTREE_LIST: &str = "worktree/list";
pub const WORKTREE_CLEANUP_PREVIEW: &str = "worktree/cleanup_preview";
pub const WORKTREE_CLEANUP_APPLY: &str = "worktree/cleanup_apply";
