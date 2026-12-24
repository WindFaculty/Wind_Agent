//! Worktree registry listing and guarded cleanup (DOC-AUTO-004 · PH17,
//! TASK-ORCH-017): list worktrees with age/size/Git state/source, preview a
//! cleanup rule, then apply exactly the previewed ids with the one-shot token.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
use crate::v3::manager::WorktreeState;
pub use windagent_scm_api::{
    WorktreeCleanupEntry, WorktreeCleanupRules, WorktreeFailedEntry, WorktreeGitState,
    WorktreeKeptEntry, WorktreeListEntry,
};

pub const WORKTREE_LIST: &str = "worktree/list";
pub const WORKTREE_CLEANUP_PREVIEW: &str = "worktree/cleanup_preview";
pub const WORKTREE_CLEANUP_APPLY: &str = "worktree/cleanup_apply";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeListParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeListResult {
    pub worktrees: Vec<WorktreeListEntry>,
    pub generated_at_ms: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCleanupPreviewParams {
    /// Only worktrees older than this many days (`0` = no age filter).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub older_than_days: Option<u32>,
    /// Registry states to consider; defaults to `["leftover", "discarded"]`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub states: Option<Vec<WorktreeState>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    /// Dirty worktrees are kept unless this is explicitly `true` (default false).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub include_dirty: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCleanupPreviewResult {
    pub preview_token: String,
    pub generated_at_ms: SafeU64,
    pub rules: WorktreeCleanupRules,
    pub entries: Vec<WorktreeCleanupEntry>,
    pub eligible_ids: Vec<String>,
    pub total_eligible_bytes: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCleanupApplyParams {
    pub preview_token: String,
    /// Must be a non-empty subset of the preview's `eligible_ids`.
    pub worktree_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCleanupApplyResult {
    pub applied_at_ms: SafeU64,
    pub deleted: Vec<String>,
    pub kept: Vec<WorktreeKeptEntry>,
    pub failed: Vec<WorktreeFailedEntry>,
}
