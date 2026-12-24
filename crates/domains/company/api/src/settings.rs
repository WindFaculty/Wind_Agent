use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{SafeU64, optional};

const fn default_true() -> bool {
    true
}

const fn default_zero_u64() -> SafeU64 {
    SafeU64::new(0)
}

/// Company tier gate (Phase 2). Absent in `HostSettings` = company
/// tier off; `enabled` defaults to false so old settings files load
/// unchanged. `require_background_budget` defaults to true when the
/// struct is present (Phase-1 start required a Background budget).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanySettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_parallel_department_runs: Option<SafeU64>,
    #[serde(default)]
    pub review_required: bool,
    #[serde(default = "default_zero_u64")]
    pub review_rounds_before_escalation: SafeU64,
    #[serde(default)]
    pub require_independent_reviewer: bool,
    /// Allows a reviewer whose model equals the author's model. Only
    /// consulted when `require_independent_reviewer` is true.
    #[serde(default)]
    pub allow_same_model_review: bool,
    #[serde(default = "default_true")]
    pub require_background_budget: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub default_task_budget_usd: Option<String>,
    /// PH22: run company tasks on the orchestration core (one-way migration
    /// with backup when enabled). Default false keeps the legacy path.
    #[serde(default)]
    pub orchestration_core: bool,
}

impl Default for CompanySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_parallel_department_runs: None,
            review_required: false,
            review_rounds_before_escalation: SafeU64::new(0),
            require_independent_reviewer: false,
            allow_same_model_review: false,
            require_background_budget: true,
            default_task_budget_usd: None,
            orchestration_core: false,
        }
    }
}
