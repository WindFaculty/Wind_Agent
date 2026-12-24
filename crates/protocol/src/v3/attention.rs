//! Trigger/CI-fix result attention items for the "Cần bạn" inbox.
//!
//! Additive protocol v3 DTOs: one persisted item per trigger-origin Run,
//! surfaced with `orch/attention.list` and dismissed with
//! `orch/attention.dismiss` (capability `orch`). Items only report the Run
//! result and ChangeSet/worktree identifiers; they never merge changes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
pub use windagent_schedule_api::{OrchAttentionItem, OrchAttentionKind};

pub const ORCH_ATTENTION_LIST: &str = "orch/attention.list";
pub const ORCH_ATTENTION_DISMISS: &str = "orch/attention.dismiss";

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
    use crate::v3::*;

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
