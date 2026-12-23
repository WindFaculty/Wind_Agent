//! Trigger protocol surface (DOC-AUTO-004 · TASK-ORCH-020): GitHub polling
//! and local loopback webhook triggers that create orchestration Runs.
//!
//! The definitions are additive: no existing orchestration DTO changes. The
//! webhook secret is write-only in `OrchTriggerUpsertParams` and is never part
//! of `OrchTrigger` (only `has_secret` is exposed).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
pub use windagent_schedule_api::{
    GithubPollConfig, GithubPollEvent, OrchTrigger, OrchTriggerInput, OrchTriggerState,
    TriggerKind, TriggerTemplate, WebhookConfig,
};

pub const ORCH_TRIGGER_LIST: &str = "orch/trigger.list";
pub const ORCH_TRIGGER_UPSERT: &str = "orch/trigger.upsert";
pub const ORCH_TRIGGER_REMOVE: &str = "orch/trigger.remove";
pub const ORCH_TRIGGER_POLL: &str = "orch/trigger.poll";

pub use windagent_types::TriggerId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerListResult {
    pub triggers: Vec<OrchTrigger>,
    pub states: Vec<OrchTriggerState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerUpsertParams {
    pub trigger: OrchTriggerInput,
    /// Write-only webhook secret (16..=256 printable ASCII); stored in the
    /// credential store, never persisted in SQLite/settings or returned.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub webhook_secret: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerUpsertResult {
    pub trigger: OrchTrigger,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub state: Option<OrchTriggerState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerRemoveParams {
    pub trigger_id: TriggerId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerRemoveResult {
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerPollParams {
    pub trigger_id: TriggerId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerPollResult {
    /// `polled`, `not_modified`, `disabled`, or `error`.
    pub status: String,
    #[serde(default)]
    pub events: u32,
    #[serde(default)]
    pub runs_created: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use crate::v3::*;
    use crate::v3::{ClientMethod, ORCH_TRIGGER_LIST, capability_for};
    use serde_json::json;

    fn sample_template() -> TriggerTemplate {
        TriggerTemplate {
            objective_template: "Xử lý {event_type} {repo}".to_string(),
            task_title_template: "Trigger {event_id}".to_string(),
            task_spec_template: "Làm việc:\n{untrusted_content}".to_string(),
            ..TriggerTemplate::default()
        }
    }

    #[test]
    fn trigger_dtos_round_trip_and_reject_unknown_fields() {
        let trigger = OrchTrigger {
            id: TriggerId::from("gh-ci"),
            name: "GitHub CI".to_string(),
            enabled: true,
            kind: TriggerKind::GithubPoll,
            workspace_id: WorkspaceId::from("ws_1"),
            github_poll: Some(GithubPollConfig {
                repo: "owner/repo".to_string(),
                events: vec![GithubPollEvent::CheckFailed, GithubPollEvent::PrOpened],
                branch: Some("main".to_string()),
                poll_interval_secs: SafeU64::new(60),
                mention_login: Some("me".to_string()),
            }),
            webhook: None,
            template: sample_template(),
            allowed_actors: vec!["alice".to_string()],
            has_secret: false,
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(2),
        };
        let value = serde_json::to_value(&trigger).unwrap();
        let back: OrchTrigger = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(back, trigger);
        let mut extra = value;
        extra["unexpected"] = json!(true);
        assert!(serde_json::from_value::<OrchTrigger>(extra).is_err());

        let params = OrchTriggerUpsertParams {
            trigger: OrchTriggerInput {
                id: Some(TriggerId::from("wh")),
                name: "Webhook".to_string(),
                enabled: true,
                kind: TriggerKind::Webhook,
                workspace_id: WorkspaceId::from("ws_1"),
                github_poll: None,
                webhook: Some(WebhookConfig {
                    event_filter: vec!["pull_request.opened".to_string()],
                    mention_login: None,
                }),
                template: sample_template(),
                allowed_actors: vec!["alice".to_string()],
            },
            webhook_secret: Some("secret".to_string()),
        };
        let value = serde_json::to_value(&params).unwrap();
        let back: OrchTriggerUpsertParams = serde_json::from_value(value).unwrap();
        assert_eq!(back, params);
        // Optional params: absent is fine, null is rejected.
        assert!(
            serde_json::from_value::<OrchTriggerUpsertParams>(json!({
                "trigger": params.trigger
            }))
            .is_ok()
        );
        assert!(
            serde_json::from_value::<OrchTriggerUpsertParams>(json!({
                "trigger": params.trigger,
                "webhook_secret": null
            }))
            .is_err()
        );

        let state = OrchTriggerState {
            trigger_id: TriggerId::from("gh-ci"),
            etag: Some("\"e1\"".to_string()),
            cursor: Some("2026-01-01T00:00:00Z".to_string()),
            last_poll_at_ms: Some(SafeU64::new(10)),
            next_poll_at_ms: Some(SafeU64::new(20)),
            runs_created: Some(SafeU64::new(3)),
            backoff_until_ms: None,
            consecutive_failures: 0,
            last_error: None,
            auth_required: false,
        };
        let value = serde_json::to_value(&state).unwrap();
        assert!(serde_json::from_value::<OrchTriggerState>(value).is_ok());

        let poll = OrchTriggerPollResult {
            status: "polled".to_string(),
            events: 1,
            runs_created: 1,
            error: None,
        };
        let value = serde_json::to_value(&poll).unwrap();
        assert!(serde_json::from_value::<OrchTriggerPollResult>(value).is_ok());
        let _ = (
            OrchTriggerListParams {},
            OrchTriggerRemoveParams {
                trigger_id: TriggerId::from("x"),
            },
        );
    }

    #[test]
    fn trigger_methods_use_the_orch_capability() {
        for (method, wire) in [
            (ClientMethod::OrchTriggerList, ORCH_TRIGGER_LIST),
            (ClientMethod::OrchTriggerUpsert, "orch/trigger.upsert"),
            (ClientMethod::OrchTriggerRemove, "orch/trigger.remove"),
            (ClientMethod::OrchTriggerPoll, "orch/trigger.poll"),
        ] {
            assert_eq!(method.as_str(), wire);
            assert_eq!(capability_for(method), "orch");
            assert_eq!(serde_json::to_value(method).unwrap(), json!(wire));
        }
    }

    #[test]
    fn default_template_matches_contract() {
        let template = TriggerTemplate::default();
        assert_eq!(template.agent, "internal");
        assert_eq!(template.isolation, OrchIsolation::Worktree);
        assert_eq!(template.max_runs_per_hour.get(), 10);
        assert_eq!(template.cooldown_secs.get(), 30);
    }
}
