use crate::TriggerKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_orchestration_api::OrchOutcome;
use windagent_types::{ChangeSetId, OrchRunId, SafeU64, TriggerId, WorkspaceId, optional};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchAttentionKind {
    TriggerResult,
}

/// One attention item produced when a trigger/CI-fix Run reaches its terminal
/// dispatch. `id` is stable for the Run (`attn_<run_id>`); `dismissed_ms`
/// marks the item as dismissed without deleting the dedup row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchAttentionItem {
    pub id: String,
    pub kind: OrchAttentionKind,
    pub run_id: OrchRunId,
    pub workspace_id: WorkspaceId,
    pub trigger_id: TriggerId,
    pub trigger_name: String,
    pub trigger_kind: TriggerKind,
    pub event_id: String,
    /// `pr_opened`, `check_failed`, `mention`, ...
    pub event_type: String,
    pub repo: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub pr_number: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub check_id: Option<String>,
    pub event_title: String,
    pub outcome: OrchOutcome,
    pub summary: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub changeset_id: Option<ChangeSetId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub worktree_id: Option<String>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub dismissed_ms: Option<SafeU64>,
}
