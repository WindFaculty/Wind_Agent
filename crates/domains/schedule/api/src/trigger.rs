use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_orchestration_api::OrchIsolation;
use windagent_types::{ModelRef, SafeU64, TriggerId, WorkspaceId, optional};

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

const fn default_true() -> bool {
    true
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
pub struct OrchTriggerRemoveResult {
    pub removed: bool,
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
