use crate::WorktreeState;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{
    ChangeSetId, OrchDispatchId, OrchRunId, OrchTaskId, RunId, SafeU64, WorkspaceId, optional,
};

/// Git facts of one existing worktree directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeGitState {
    pub head_sha: String,
    /// Current branch; absent when HEAD is detached (PH08/PH16 worktrees).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub branch: Option<String>,
    pub dirty: bool,
    pub changed_files: SafeU64,
    pub untracked_files: SafeU64,
    /// Commits reachable from the worktree HEAD but not from the main checkout HEAD.
    pub unmerged_commits: SafeU64,
    #[serde(default)]
    pub unmerged_subjects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeListEntry {
    pub worktree_id: String,
    pub path: String,
    pub state: WorktreeState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    /// Background run that owns the worktree, when any.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub run_id: Option<RunId>,
    /// Orchestration source (latest dispatch whose worker used this worktree).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub orch_run_id: Option<OrchRunId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub orch_dispatch_id: Option<OrchDispatchId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub orch_task_id: Option<OrchTaskId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub changeset_id: Option<ChangeSetId>,
    pub created_at_ms: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub finished_at_ms: Option<SafeU64>,
    /// Age from the registry `created_at_ms`.
    pub age_ms: SafeU64,
    pub exists: bool,
    pub size_bytes: SafeU64,
    /// True when the size walk hit its entry/time cap.
    pub size_partial: bool,
    /// True when the top-level `target/` directory was excluded from the size.
    pub target_skipped: bool,
    /// A background run or orchestration worker still uses this worktree.
    pub in_use: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub git: Option<WorktreeGitState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCleanupRules {
    pub older_than_days: u32,
    pub states: Vec<WorktreeState>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    pub include_dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCleanupEntry {
    pub worktree_id: String,
    pub path: String,
    pub state: WorktreeState,
    pub age_ms: SafeU64,
    pub size_bytes: SafeU64,
    pub size_partial: bool,
    pub target_skipped: bool,
    pub exists: bool,
    pub in_use: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub run_id: Option<RunId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub orch_run_id: Option<OrchRunId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub orch_dispatch_id: Option<OrchDispatchId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub orch_task_id: Option<OrchTaskId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub git: Option<WorktreeGitState>,
    pub eligible: bool,
    /// Why a rule-matched worktree is kept: `in_use`, `active_state`,
    /// `unmerged_commits`, `dirty` or `git_unknown`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub keep_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeKeptEntry {
    pub worktree_id: String,
    /// `unmerged_commits`, `dirty`, `in_use`, `active_state`, `git_unknown` or `not_found`.
    pub reason: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub detail: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub branch: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub head_sha: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub unmerged_commits: Option<SafeU64>,
    #[serde(default)]
    pub unmerged_subjects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeFailedEntry {
    pub worktree_id: String,
    pub error: String,
}
