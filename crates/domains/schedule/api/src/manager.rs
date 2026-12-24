use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_company_api::TaskKind;
use windagent_run_api::{RunIsolation, RunState};
use windagent_session_api::SessionMode;
use windagent_types::{EmployeeId, Event, ModelRef, SafeU64, ScheduleId, WorkspaceId, optional};

const fn zero_safe() -> SafeU64 {
    SafeU64::new(0)
}

fn default_task_kinds() -> Vec<TaskKind> {
    vec![TaskKind::Work]
}

/// Bounds for heartbeat/routine schedules (Phase 4): a daily run cap,
/// a cooldown after the last materialized run, and an expiry after
/// which the schedule disables itself. Host-enforced at materialize
/// time; every bound unset means unbounded (today's behaviour).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchedulePolicy {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_runs_per_day: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub cooldown_secs: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub expires_at_ms: Option<SafeU64>,
}

/// Whether a schedule's runs may reuse one session across occurrences.
/// The field is persisted now; the executor honours `Fresh` (today's
/// behaviour) for every value until a per-schedule session mechanism
/// exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionReuse {
    #[default]
    Fresh,
    Pinned,
    Thread,
}

/// Schedule trigger (DES-G5-302): `at` once, `every` interval or 5-field cron.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleTrigger {
    At {
        at_ms: SafeU64,
    },
    Every {
        every_seconds: SafeU64,
    },
    Cron {
        expr: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        timezone: Option<String>,
    },
}

/// One schedule row (DES-G5-302). Used for both `schedule/upsert` input
/// (absent `id` creates) and list/upsert results; host-derived counters and
/// timestamps default so a composer payload may omit them, and `warnings`
/// is computed server-side from the prompt (SEC-G5-109).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub id: Option<ScheduleId>,
    pub name: String,
    pub enabled: bool,
    pub paused: bool,
    pub trigger: ScheduleTrigger,
    pub workspace_id: WorkspaceId,
    pub prompt: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    #[serde(default)]
    pub mode: SessionMode,
    #[serde(default)]
    pub isolation: RunIsolation,
    #[serde(default)]
    pub delegate_agents: Vec<String>,
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub per_run_max_turns: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub per_run_max_tokens: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub per_run_timeout_secs: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub next_run_at_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_run_at_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_outcome: Option<RunState>,
    #[serde(default = "zero_safe")]
    pub run_count: SafeU64,
    #[serde(default = "zero_safe")]
    pub skipped_count: SafeU64,
    #[serde(default = "zero_safe")]
    pub created_at_ms: SafeU64,
    #[serde(default = "zero_safe")]
    pub updated_at_ms: SafeU64,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Company employee this schedule runs for (Phase 4); unset for
    /// plain schedules. Legacy marker-linked schedules resolve through
    /// the prompt marker fallback in the executor.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub employee_id: Option<EmployeeId>,
    /// Task kinds this employee may claim (default `[Work]`). Only
    /// applied when `employee_id` is set.
    #[serde(default = "default_task_kinds")]
    pub task_kinds: Vec<TaskKind>,
    #[serde(default)]
    pub policy: SchedulePolicy,
    #[serde(default)]
    pub session_reuse: SessionReuse,
}

/// Host-to-UI notification: a schedule was created/edited/removed/paused
/// or its next due time changed (DES-G5-314). Refresh via `schedule/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchedulesChangedNotification {
    pub schedule_id: ScheduleId,
}

impl Event for SchedulesChangedNotification {}
