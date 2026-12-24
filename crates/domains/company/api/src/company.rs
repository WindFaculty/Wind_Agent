use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use windagent_gateway_api::BudgetStatus;
use windagent_run_api::RunState;
use windagent_types::{
    ChangeSetId, CompanyTaskId, DepartmentId, EmployeeId, GoalId, ModelRef, ProjectId, RunId,
    SafeU64, WorkspaceId, optional,
};
use windagent_vm_api::{SessionExecution, VmSettings};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Department {
    pub id: DepartmentId,
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub parent_id: Option<DepartmentId>,
    pub path: String,
    pub enabled: bool,
}

/// How an employee's runs execute: the native host agent, or an external
/// ACP agent (`agent_id` is the ACP registry/agent id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EmployeeHarness {
    Native,
    Acp { agent_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelPolicy {
    pub free_first: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub default_model: Option<ModelRef>,
    pub light: Vec<ModelRef>,
    pub standard: Vec<ModelRef>,
    pub strong: Vec<ModelRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyLevel {
    AskAlways,
    AutoInsidePolicy,
    Unsupervised,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmployeeProfile {
    pub id: EmployeeId,
    pub name: String,
    pub title: String,
    pub department_id: DepartmentId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub reports_to: Option<EmployeeId>,
    pub role_template: String,
    pub harness: EmployeeHarness,
    pub model_policy: ModelPolicy,
    pub skills: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub acp_agents: Vec<String>,
    pub connector_accounts: Vec<String>,
    pub execution: SessionExecution,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub vm: Option<VmSettings>,
    pub max_parallel_runs: SafeU64,
    pub autonomy: AutonomyLevel,
    pub enabled: bool,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

/// One named connector credential account (Phase 8). The secret itself
/// stays in Windows Credential Manager; this row only stores the account
/// metadata and the credential target the employee may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConnectorAccount {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub credential_target: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub owner_employee: Option<EmployeeId>,
    pub enabled: bool,
}

/// One local catalog team package (`<catalog>/teams/<key>/TEAM.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamInfo {
    pub key: String,
    pub version: String,
    pub name: String,
    pub description: String,
    /// Pinned `"key@version"` dependencies resolved recursively on install.
    pub includes: Vec<String>,
}

/// Read-side company overview (`company/summary`). State keys are the
/// snake_case `TaskState`/`RunState` wire names; only present states are
/// listed, matching `manager/summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanySummary {
    #[serde(default)]
    pub tasks_by_state: BTreeMap<String, SafeU64>,
    #[serde(default)]
    pub runs_by_state: BTreeMap<String, SafeU64>,
    pub employees_total: SafeU64,
    pub employees_enabled: SafeU64,
    #[serde(default)]
    pub budgets: Vec<BudgetStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GoalState {
    Active,
    Paused,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Goal {
    pub id: GoalId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub parent_id: Option<GoalId>,
    pub title: String,
    pub statement: String,
    pub done_criteria: Vec<String>,
    pub owner: String,
    pub state: GoalState,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectState {
    Active,
    Paused,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: ProjectId,
    pub goal_id: GoalId,
    pub name: String,
    pub instructions_path: String,
    pub state: ProjectState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Work,
    Review,
    Synthesis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Backlog,
    Ready,
    Blocked,
    Claimed,
    InProgress,
    Review,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskCheckout {
    pub run_id: RunId,
    pub employee_id: EmployeeId,
    pub claim_token: String,
    pub lease_expires_at_ms: SafeU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Approved,
    ChangesRequested,
    Escalated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewedCriterion {
    pub criterion: String,
    pub met: bool,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskReview {
    pub reviewer: EmployeeId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub reviewer_model: Option<ModelRef>,
    pub verdict: ReviewVerdict,
    pub criteria: Vec<ReviewedCriterion>,
    pub blocking: Vec<String>,
    pub non_blocking: Vec<String>,
    pub decided_ms: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTask {
    pub id: CompanyTaskId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub project_id: Option<ProjectId>,
    pub goal_id: GoalId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub parent_id: Option<CompanyTaskId>,
    pub kind: TaskKind,
    pub title: String,
    pub brief: String,
    pub acceptance: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub assignee: Option<EmployeeId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub department_id: Option<DepartmentId>,
    pub state: TaskState,
    pub depends_on: Vec<CompanyTaskId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub checkout: Option<TaskCheckout>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub review_of: Option<CompanyTaskId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub worktree_id: Option<String>,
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
    pub review: Option<TaskReview>,
    pub attempt: SafeU64,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EmployeeDocKind {
    Soul,
    Memory,
}

/// Deterministic expectations for one eval case. `rubric` is kept for a
/// later phase and never affects this phase's pass/fail score.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvalExpectation {
    #[serde(default)]
    pub must_pass_tests: Vec<String>,
    #[serde(default)]
    pub must_touch: Vec<String>,
    #[serde(default)]
    pub forbidden_tools: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub rubric: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvalCase {
    pub id: String,
    pub prompt: String,
    /// Fixture directory relative to the suite workspace.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub fixture: Option<String>,
    #[serde(default)]
    pub expect: EvalExpectation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvalSuite {
    pub id: String,
    pub name: String,
    pub workspace_id: WorkspaceId,
    #[serde(default)]
    pub cases: Vec<EvalCase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvalResult {
    pub case_id: String,
    pub passed: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub score: Option<SafeU64>,
    #[serde(default)]
    pub notes: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub changeset_id: Option<ChangeSetId>,
}

/// One persisted eval run. `state` reuses the scheduler's run states:
/// `running` while cases execute, `done` when the suite finished, `failed`
/// on a hard failure/budget denial, `needs_approval` when parked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvalRun {
    pub id: String,
    pub suite_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub skill_version: Option<String>,
    pub employee_id: EmployeeId,
    pub model_ref: ModelRef,
    pub state: RunState,
    /// Case ids snapshotted from the suite when the run started; the
    /// promotion gate requires results to cover exactly this set.
    #[serde(default)]
    pub case_ids: Vec<String>,
    #[serde(default)]
    pub results: Vec<EvalResult>,
    pub spent_usd: String,
    /// Run-level note (e.g. why the host failed the run at startup).
    #[serde(default)]
    pub notes: String,
    pub created_ms: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyStartParams {
    pub goal_title: String,
    pub goal_statement: String,
}
