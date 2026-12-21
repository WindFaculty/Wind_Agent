//! Trigger/CI-fix result attention items for the "Cần bạn" inbox.
//!
//! Additive protocol v3 DTOs: one persisted item per trigger-origin Run,
//! surfaced with `orch/attention.list` and dismissed with
//! `orch/attention.dismiss` (capability `orch`). Items only report the Run
//! result and ChangeSet/worktree identifiers; they never merge changes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
use crate::v3::orch::{OrchOutcome, OrchRunId};
use crate::v3::trigger::{TriggerId, TriggerKind};

pub const ORCH_ATTENTION_LIST: &str = "orch/attention.list";
pub const ORCH_ATTENTION_DISMISS: &str = "orch/attention.dismiss";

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchAttentionListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchAttentionListResult {
    pub items: Vec<OrchAttentionItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchAttentionDismissParams {
    pub item_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchAttentionDismissResult {
    pub item_id: String,
    pub dismissed_ms: SafeU64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attention_item_round_trips_and_rejects_unknown_fields() {
        let item = OrchAttentionItem {
            id: "attn_run_1".to_string(),
            kind: OrchAttentionKind::TriggerResult,
            run_id: OrchRunId::from("run_1"),
            workspace_id: WorkspaceId::from("ws_1"),
            trigger_id: TriggerId::from("gh-ci"),
            trigger_name: "GitHub CI".to_string(),
            trigger_kind: TriggerKind::GithubPoll,
            event_id: "check_failed:owner/repo:12345".to_string(),
            event_type: "check_failed".to_string(),
            repo: "owner/repo".to_string(),
            pr_number: None,
            check_id: Some("12345".to_string()),
            event_title: "CI run 12345: CI".to_string(),
            outcome: OrchOutcome::Succeeded,
            summary: "Đã sửa CI.".to_string(),
            changeset_id: Some(ChangeSetId::from("cs_1")),
            worktree_id: Some("wt_1".to_string()),
            created_ms: SafeU64::new(10),
            updated_ms: SafeU64::new(20),
            dismissed_ms: None,
        };
        let value = serde_json::to_value(&item).expect("serializes");
        let back: OrchAttentionItem = serde_json::from_value(value.clone()).expect("round-trip");
        assert_eq!(back, item);
        let mut extra = value;
        extra["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<OrchAttentionItem>(extra).is_err());
    }
}
