//! Trigger protocol surface (DOC-AUTO-004 · TASK-ORCH-020): GitHub polling
//! and local loopback webhook triggers that create orchestration Runs.
//!
//! The definitions are additive: no existing orchestration DTO changes. The
//! webhook secret is write-only in `OrchTriggerUpsertParams` and is never part
//! of `OrchTrigger` (only `has_secret` is exposed).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
use crate::v3::orch::OrchIsolation;

pub const ORCH_TRIGGER_LIST: &str = "orch/trigger.list";
pub const ORCH_TRIGGER_UPSERT: &str = "orch/trigger.upsert";
pub const ORCH_TRIGGER_REMOVE: &str = "orch/trigger.remove";
pub const ORCH_TRIGGER_POLL: &str = "orch/trigger.poll";

/// Trigger id slug: `[a-z0-9][a-z0-9_-]{0,47}`.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct TriggerId(pub String);

impl TriggerId {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for TriggerId {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for TriggerId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl std::fmt::Display for TriggerId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    GithubPoll,
    Webhook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GithubPollEvent {
    PrOpened,
    CheckFailed,
    Mention,
}

const fn default_zero_u64() -> SafeU64 {
    SafeU64::new(0)
}

fn default_trigger_agent_name() -> String {
    "internal".to_string()
}

const fn default_trigger_isolation() -> OrchIsolation {
    OrchIsolation::Worktree
}

const fn default_trigger_max_runs_per_hour() -> SafeU64 {
    SafeU64::new(10)
}

const fn default_trigger_cooldown_secs() -> SafeU64 {
    SafeU64::new(30)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GithubPollConfig {
    /// Repository slug `owner/name`.
    pub repo: String,
    /// Events to poll; must not be empty (validated at upsert).
    #[serde(default)]
    pub events: Vec<GithubPollEvent>,
    /// Optional branch filter for check failures (PRs match `base.ref`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub branch: Option<String>,
    /// Poll interval; 0 = global default.
    #[serde(default = "default_zero_u64")]
    pub poll_interval_secs: SafeU64,
    /// Login mentioned in comments; absent = resolve `gh api user`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mention_login: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookConfig {
    /// GitHub event keys such as `pull_request.opened`; empty = all supported.
    #[serde(default)]
    pub event_filter: Vec<String>,
    /// Login mentioned in comments; absent = any `@login` mention counts.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mention_login: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TriggerTemplate {
    pub objective_template: String,
    pub task_title_template: String,
    /// Must contain `{untrusted_content}`; event content is wrapped there.
    pub task_spec_template: String,
    /// Only `"internal"` is supported until PH13 lands.
    #[serde(default = "default_trigger_agent_name")]
    pub agent: String,
    #[serde(default = "default_trigger_isolation")]
    pub isolation: OrchIsolation,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    #[serde(default = "default_trigger_max_runs_per_hour")]
    pub max_runs_per_hour: SafeU64,
    #[serde(default = "default_trigger_cooldown_secs")]
    pub cooldown_secs: SafeU64,
}

impl Default for TriggerTemplate {
    fn default() -> Self {
        Self {
            objective_template: String::new(),
            task_title_template: String::new(),
            task_spec_template: String::new(),
            agent: default_trigger_agent_name(),
            isolation: default_trigger_isolation(),
            model_ref: None,
            max_runs_per_hour: default_trigger_max_runs_per_hour(),
            cooldown_secs: default_trigger_cooldown_secs(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTrigger {
    pub id: TriggerId,
    pub name: String,
    pub enabled: bool,
    pub kind: TriggerKind,
    pub workspace_id: WorkspaceId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub github_poll: Option<GithubPollConfig>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub webhook: Option<WebhookConfig>,
    pub template: TriggerTemplate,
    pub allowed_actors: Vec<String>,
    #[serde(default)]
    pub has_secret: bool,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerInput {
    /// Absent = generate a new slug id.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub id: Option<TriggerId>,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub kind: TriggerKind,
    pub workspace_id: WorkspaceId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub github_poll: Option<GithubPollConfig>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub webhook: Option<WebhookConfig>,
    pub template: TriggerTemplate,
    pub allowed_actors: Vec<String>,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTriggerState {
    pub trigger_id: TriggerId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub etag: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub cursor: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_poll_at_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub next_poll_at_ms: Option<SafeU64>,
    // Total orchestration Runs created by this trigger; filled by
    // `orch/trigger.list` and omitted from other responses.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub runs_created: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub backoff_until_ms: Option<SafeU64>,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_error: Option<String>,
    #[serde(default)]
    pub auth_required: bool,
}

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
    use super::*;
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
