use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{ChangeSetId, RunId, SafeU64, WorkspaceId, optional};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeState {
    Creating,
    Ready,
    Merging,
    Discarded,
    Leftover,
}

/// One durable worktree-registry row (DES-G5-307).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRegistryEntry {
    pub worktree_id: String,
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
    pub workspace_id: Option<WorkspaceId>,
    pub path: String,
    pub base_head_sha: String,
    pub state: WorktreeState,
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
}
