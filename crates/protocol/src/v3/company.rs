//! Company tier: departments, employee profiles, goals and company tasks
//! with checkout/review. Phase 1 registers the protocol surface only; the
//! store and handlers land in later sub-steps.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::budgets::BudgetStatus;
use crate::v3::common::*;
use crate::v3::manager::RunState;
use crate::v3::vm::{SessionExecution, VmSettings};

pub const COMPANY_START: &str = "company/start";
pub const COMPANY_ORG_GET: &str = "company/org/get";
pub const COMPANY_TASK_LIST: &str = "company/task/list";
pub const COMPANY_PAUSE: &str = "company/pause";
pub const COMPANY_ORG_UPSERT: &str = "company/org/upsert";
pub const COMPANY_EMPLOYEE_UPSERT: &str = "company/employee/upsert";
pub const COMPANY_EMPLOYEE_SET_ENABLED: &str = "company/employee/set_enabled";
pub const COMPANY_PROJECT_UPSERT: &str = "company/project/upsert";
pub const COMPANY_PROJECT_LIST: &str = "company/project/list";
pub const COMPANY_EVAL_SUITE_UPSERT: &str = "company/eval/suite/upsert";
pub const COMPANY_EVAL_RUN: &str = "company/eval/run";
pub const COMPANY_EVAL_GET: &str = "company/eval/get";
pub const COMPANY_TEAM_LIST: &str = "company/team/list";
pub const COMPANY_TEAM_INSTALL: &str = "company/team/install";
pub const COMPANY_TEAM_UNINSTALL: &str = "company/team/uninstall";
pub const COMPANY_CONNECTOR_UPSERT: &str = "company/connector/upsert";
pub const COMPANY_CONNECTOR_LIST: &str = "company/connector/list";
pub const COMPANY_SUMMARY: &str = "company/summary";
pub const COMPANY_EMPLOYEE_DOC_GET: &str = "company/employee/doc/get";
pub const COMPANY_EMPLOYEE_DOC_UPDATE: &str = "company/employee/doc/update";
pub const COMPANY_ORCHESTRATION_CORE_ROLLBACK: &str = "company/orchestration_core.rollback";

// Mirrors `string_id!` in `common.rs` (that macro is not exported); keep the
// expansion identical so company ids behave like every other v3 id.
macro_rules! company_string_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

company_string_id!(DepartmentId);
company_string_id!(EmployeeId);
company_string_id!(GoalId);
company_string_id!(ProjectId);
company_string_id!(CompanyTaskId);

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyStartParams {
    pub goal_title: String,
    pub goal_statement: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyStartResult {
    pub goal_id: GoalId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyOrgGetParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyOrgGetResult {
    pub departments: Vec<Department>,
    pub employees: Vec<EmployeeProfile>,
    pub goals: Vec<Goal>,
    pub projects: Vec<Project>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTaskListParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub goal_id: Option<GoalId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub state: Option<TaskState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTaskListResult {
    pub tasks: Vec<CompanyTask>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyPauseParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyPauseResult {
    pub cancelled_runs: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTeamListParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTeamListResult {
    pub teams: Vec<TeamInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTeamInstallParams {
    pub key: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTeamInstallResult {
    pub installed_employees: SafeU64,
    pub departments: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTeamUninstallParams {
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyTeamUninstallResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyConnectorUpsertParams {
    pub account: ConnectorAccount,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyConnectorUpsertResult {
    pub account: ConnectorAccount,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyConnectorListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyConnectorListResult {
    pub accounts: Vec<ConnectorAccount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanySummaryParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanySummaryResult {
    pub summary: CompanySummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyOrgUpsertParams {
    pub department: Department,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyOrgUpsertResult {
    pub department: Department,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEmployeeUpsertParams {
    pub employee: EmployeeProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEmployeeUpsertResult {
    pub employee: EmployeeProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEmployeeSetEnabledParams {
    pub employee_id: EmployeeId,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEmployeeSetEnabledResult {
    pub employee: EmployeeProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EmployeeDocKind {
    Soul,
    Memory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEmployeeDocGetParams {
    pub employee_id: EmployeeId,
    pub kind: EmployeeDocKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEmployeeDocGetResult {
    pub employee_id: EmployeeId,
    pub kind: EmployeeDocKind,
    pub content: String,
    pub updated_ms: SafeU64,
    pub max_bytes: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEmployeeDocUpdateParams {
    pub employee_id: EmployeeId,
    pub kind: EmployeeDocKind,
    pub content: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub expected_updated_ms: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEmployeeDocUpdateResult {
    pub employee_id: EmployeeId,
    pub kind: EmployeeDocKind,
    pub content: String,
    pub updated_ms: SafeU64,
    pub max_bytes: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyProjectUpsertParams {
    pub project: Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyProjectUpsertResult {
    pub project: Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyProjectListParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub goal_id: Option<GoalId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyProjectListResult {
    pub projects: Vec<Project>,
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
pub struct CompanyEvalSuiteUpsertParams {
    pub suite: EvalSuite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEvalSuiteUpsertResult {
    pub suite: EvalSuite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEvalRunParams {
    pub suite_id: String,
    pub employee_id: EmployeeId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub skill_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEvalRunResult {
    pub run: EvalRun,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEvalGetParams {
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyEvalGetResult {
    pub run: EvalRun,
}

/// PH22 follow-up: schedule a controlled rollback of the one-way company
/// orchestration migration. The restore runs on the next host start, before
/// the scheduler database is opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyOrchestrationCoreRollbackParams {
    /// Backup file name inside `<profile>/backups/` (or its full path there);
    /// absent = the backup recorded by the applied migration marker.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub backup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanyOrchestrationCoreRollbackResult {
    pub backup_path: String,
    pub restart_required: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::v3::{ClientMethod, capability_for};

    fn round_trip<T>(value: &T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let encoded = serde_json::to_value(value).expect("serializes");
        let decoded: T = serde_json::from_value(encoded).expect("round-trip deserializes");
        assert_eq!(&decoded, value);
    }

    fn model(provider: &str, model: &str) -> ModelRef {
        ModelRef {
            provider_id: ProviderId::from(provider),
            model_id: ModelId::from(model),
        }
    }

    fn sample_employee() -> EmployeeProfile {
        EmployeeProfile {
            id: EmployeeId::from("emp-1"),
            name: "An Nguyen".to_string(),
            title: "Senior Engineer".to_string(),
            department_id: DepartmentId::from("dept-eng"),
            reports_to: Some(EmployeeId::from("emp-0")),
            role_template: "engineer".to_string(),
            harness: EmployeeHarness::Acp {
                agent_id: "opencode".to_string(),
            },
            model_policy: ModelPolicy {
                free_first: true,
                default_model: Some(ModelRef::auto()),
                light: vec![model("ollama", "qwen3:4b")],
                standard: vec![model("openrouter", "flint")],
                strong: vec![model("openai", "gpt-5.2")],
            },
            skills: vec!["rust".to_string()],
            mcp_servers: vec!["fs".to_string()],
            acp_agents: vec!["opencode".to_string()],
            connector_accounts: vec!["github-work".to_string()],
            execution: SessionExecution::Vm,
            vm: Some(VmSettings::default()),
            max_parallel_runs: SafeU64::new(2),
            autonomy: AutonomyLevel::AutoInsidePolicy,
            enabled: true,
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_goal() -> Goal {
        Goal {
            id: GoalId::from("goal-1"),
            parent_id: None,
            title: "Ship the company tier".to_string(),
            statement: "Deliver the AI company layer".to_string(),
            done_criteria: vec!["protocol v3 types land".to_string()],
            owner: "emp-0".to_string(),
            state: GoalState::Active,
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_project() -> Project {
        Project {
            id: ProjectId::from("proj-1"),
            goal_id: GoalId::from("goal-1"),
            name: "Company tier".to_string(),
            instructions_path: ".windagent/company/AGENTS.md".to_string(),
            state: ProjectState::Active,
        }
    }

    fn sample_task() -> CompanyTask {
        CompanyTask {
            id: CompanyTaskId::from("task-1"),
            project_id: Some(ProjectId::from("proj-1")),
            goal_id: GoalId::from("goal-1"),
            parent_id: None,
            kind: TaskKind::Work,
            title: "Add protocol types".to_string(),
            brief: "Define the v3 company surface".to_string(),
            acceptance: vec!["types round-trip".to_string()],
            assignee: Some(EmployeeId::from("emp-1")),
            department_id: Some(DepartmentId::from("dept-eng")),
            state: TaskState::InProgress,
            depends_on: vec![CompanyTaskId::from("task-0")],
            checkout: Some(TaskCheckout {
                run_id: RunId::from("run-1"),
                employee_id: EmployeeId::from("emp-1"),
                claim_token: "claim-1".to_string(),
                lease_expires_at_ms: SafeU64::new(1_800_000_000_000),
            }),
            review_of: None,
            worktree_id: Some("wt-1".to_string()),
            changeset_id: Some(ChangeSetId::from("cs-1")),
            review: Some(TaskReview {
                reviewer: EmployeeId::from("emp-2"),
                reviewer_model: Some(model("openai", "gpt-5.2")),
                verdict: ReviewVerdict::ChangesRequested,
                criteria: vec![ReviewedCriterion {
                    criterion: "types round-trip".to_string(),
                    met: false,
                    evidence: "missing test".to_string(),
                }],
                blocking: vec!["add the round-trip test".to_string()],
                non_blocking: vec!["rename a field".to_string()],
                decided_ms: SafeU64::new(1_800_000_001_000),
            }),
            attempt: SafeU64::new(1),
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    #[test]
    fn employee_profile_round_trips_through_serde() {
        let profile = sample_employee();
        round_trip(&profile);
        round_trip(&EmployeeHarness::Native);

        let encoded = serde_json::to_value(&profile).expect("serializes");
        assert_eq!(
            encoded["harness"],
            json!({ "type": "acp", "agent_id": "opencode" })
        );
        assert_eq!(encoded["autonomy"], json!("auto_inside_policy"));
        assert_eq!(encoded["execution"], json!("vm"));

        // Strict DTO: unknown fields are rejected.
        let mut with_extra = encoded;
        with_extra
            .as_object_mut()
            .expect("profile serializes as an object")
            .insert("__unexpected_company_field".to_string(), json!(true));
        assert!(serde_json::from_value::<EmployeeProfile>(with_extra).is_err());
    }

    #[test]
    fn goal_and_company_task_round_trip_through_serde() {
        round_trip(&sample_goal());
        round_trip(&sample_task());
        round_trip(&Department {
            id: DepartmentId::from("dept-eng"),
            name: "Engineering".to_string(),
            parent_id: None,
            path: "/engineering".to_string(),
            enabled: true,
        });
        round_trip(&sample_project());

        let encoded = serde_json::to_value(sample_task()).expect("serializes");
        assert_eq!(encoded["state"], json!("in_progress"));
        assert_eq!(encoded["kind"], json!("work"));
        assert_eq!(encoded["review"]["verdict"], json!("changes_requested"));
    }

    #[test]
    fn company_rpc_params_and_results_round_trip_through_serde() {
        round_trip(&CompanyStartParams {
            goal_title: "Ship it".to_string(),
            goal_statement: "Deliver the company tier".to_string(),
        });
        round_trip(&CompanyStartResult {
            goal_id: GoalId::from("goal-1"),
        });
        round_trip(&CompanyOrgGetParams {});
        round_trip(&CompanyOrgGetResult {
            departments: vec![],
            employees: vec![sample_employee()],
            goals: vec![sample_goal()],
            projects: vec![sample_project()],
        });
        round_trip(&CompanyTaskListParams {
            goal_id: Some(GoalId::from("goal-1")),
            state: Some(TaskState::Ready),
        });
        round_trip(&CompanyTaskListParams {
            goal_id: None,
            state: None,
        });
        round_trip(&CompanyTaskListResult {
            tasks: vec![sample_task()],
        });
        round_trip(&CompanyPauseParams {});
        round_trip(&CompanyPauseResult {
            cancelled_runs: SafeU64::new(3),
        });
        let department = Department {
            id: DepartmentId::from("dept-eng"),
            name: "Engineering".to_string(),
            parent_id: None,
            path: "dept-eng".to_string(),
            enabled: true,
        };
        round_trip(&CompanyOrgUpsertParams {
            department: department.clone(),
        });
        round_trip(&CompanyOrgUpsertResult { department });
        round_trip(&CompanyEmployeeUpsertParams {
            employee: sample_employee(),
        });
        round_trip(&CompanyEmployeeUpsertResult {
            employee: sample_employee(),
        });
        round_trip(&CompanyEmployeeSetEnabledParams {
            employee_id: EmployeeId::from("emp-1"),
            enabled: false,
        });
        round_trip(&CompanyEmployeeSetEnabledResult {
            employee: sample_employee(),
        });
        round_trip(&CompanyProjectUpsertParams {
            project: sample_project(),
        });
        round_trip(&CompanyProjectUpsertResult {
            project: sample_project(),
        });
        round_trip(&CompanyProjectListParams {
            goal_id: Some(GoalId::from("goal-1")),
        });
        round_trip(&CompanyProjectListParams { goal_id: None });
        round_trip(&CompanyProjectListResult {
            projects: vec![sample_project()],
        });

        let expectation = EvalExpectation {
            must_pass_tests: vec!["exit 0".to_string()],
            must_touch: vec!["out.txt".to_string()],
            forbidden_tools: vec!["run_command".to_string()],
            rubric: Some("writes a clear note".to_string()),
        };
        let case = EvalCase {
            id: "case-1".to_string(),
            prompt: "Write out.txt".to_string(),
            fixture: Some("fixtures/base".to_string()),
            expect: expectation.clone(),
        };
        let suite = EvalSuite {
            id: "suite-1".to_string(),
            name: "Smoke".to_string(),
            workspace_id: WorkspaceId::from("ws-1"),
            cases: vec![case.clone()],
        };
        round_trip(&expectation);
        round_trip(&case);
        round_trip(&suite);
        round_trip(&CompanyEvalSuiteUpsertParams {
            suite: suite.clone(),
        });
        round_trip(&CompanyEvalSuiteUpsertResult { suite });
        round_trip(&CompanyEvalRunParams {
            suite_id: "suite-1".to_string(),
            employee_id: EmployeeId::from("emp-1"),
            skill_version: Some("a".repeat(64)),
        });
        round_trip(&CompanyEvalRunParams {
            suite_id: "suite-1".to_string(),
            employee_id: EmployeeId::from("emp-1"),
            skill_version: None,
        });
        let result = EvalResult {
            case_id: "case-1".to_string(),
            passed: true,
            score: None,
            notes: "passed".to_string(),
            changeset_id: None,
        };
        let run = EvalRun {
            id: "eval-1".to_string(),
            suite_id: "suite-1".to_string(),
            skill_version: Some("a".repeat(64)),
            employee_id: EmployeeId::from("emp-1"),
            model_ref: model("mock", "mock"),
            state: RunState::Done,
            case_ids: vec!["case-1".to_string()],
            results: vec![result.clone()],
            spent_usd: "0".to_string(),
            notes: String::new(),
            created_ms: SafeU64::new(1_700_000_000_000),
        };
        round_trip(&result);
        round_trip(&run);
        round_trip(&CompanyEvalRunResult { run: run.clone() });
        round_trip(&CompanyEvalGetParams {
            run_id: "eval-1".to_string(),
        });
        round_trip(&CompanyEvalGetResult { run });

        let account = ConnectorAccount {
            id: "github-work".to_string(),
            label: "Work GitHub".to_string(),
            kind: "github".to_string(),
            credential_target: "mcp:emp-1:github:api_token".to_string(),
            owner_employee: Some(EmployeeId::from("emp-1")),
            enabled: true,
        };
        round_trip(&account);
        round_trip(&ConnectorAccount {
            owner_employee: None,
            enabled: false,
            ..account.clone()
        });
        let team = TeamInfo {
            key: "demo".to_string(),
            version: "1.0.0".to_string(),
            name: "Demo team".to_string(),
            description: "Minimal team".to_string(),
            includes: vec!["base@1.0.0".to_string()],
        };
        round_trip(&team);
        let summary = CompanySummary {
            tasks_by_state: BTreeMap::from([("ready".to_string(), SafeU64::new(2))]),
            runs_by_state: BTreeMap::from([("done".to_string(), SafeU64::new(1))]),
            employees_total: SafeU64::new(3),
            employees_enabled: SafeU64::new(2),
            budgets: vec![BudgetStatus {
                id: "daily".to_string(),
                scope: crate::v3::budgets::BudgetScope::Total,
                provider_id: None,
                scope_id: None,
                period: crate::v3::budgets::BudgetPeriod::Day,
                limit_usd: "5".to_string(),
                spent_usd: "0".to_string(),
                reserved_usd: "0".to_string(),
                state: crate::v3::budgets::BudgetState::Ok,
            }],
        };
        round_trip(&summary);
        round_trip(&CompanyTeamListParams {
            dir: Some("C:/catalog".to_string()),
        });
        round_trip(&CompanyTeamListParams { dir: None });
        round_trip(&CompanyTeamListResult {
            teams: vec![team.clone()],
        });
        round_trip(&CompanyTeamInstallParams {
            key: "demo".to_string(),
            version: "1.0.0".to_string(),
        });
        round_trip(&CompanyTeamInstallResult {
            installed_employees: SafeU64::new(2),
            departments: SafeU64::new(1),
        });
        round_trip(&CompanyTeamUninstallParams {
            key: "demo".to_string(),
        });
        round_trip(&CompanyTeamUninstallResult {});
        round_trip(&CompanyConnectorUpsertParams {
            account: account.clone(),
        });
        round_trip(&CompanyConnectorUpsertResult {
            account: account.clone(),
        });
        round_trip(&CompanyConnectorListParams {});
        round_trip(&CompanyConnectorListResult {
            accounts: vec![account],
        });
        round_trip(&CompanySummaryParams {});
        round_trip(&CompanySummaryResult { summary });
        round_trip(&CompanyOrchestrationCoreRollbackParams { backup: None });
        round_trip(&CompanyOrchestrationCoreRollbackParams {
            backup: Some("company-orch-123.sqlite".to_string()),
        });
        round_trip(&CompanyOrchestrationCoreRollbackResult {
            backup_path: "C:/profile/backups/company-orch-123.sqlite".to_string(),
            restart_required: true,
        });

        // Optional params follow the house rule: absent is fine, null is not.
        assert!(serde_json::from_value::<CompanyTaskListParams>(json!({})).is_ok());
        assert!(
            serde_json::from_value::<CompanyTaskListParams>(json!({ "goal_id": null })).is_err()
        );
        assert!(serde_json::from_value::<CompanyProjectListParams>(json!({})).is_ok());
        assert!(
            serde_json::from_value::<CompanyProjectListParams>(json!({ "goal_id": null })).is_err()
        );
        assert!(serde_json::from_value::<CompanyTeamListParams>(json!({})).is_ok());
        assert!(serde_json::from_value::<CompanyTeamListParams>(json!({ "dir": null })).is_err());
        assert!(
            serde_json::from_value::<CompanyEvalRunParams>(json!({
                "suite_id": "suite-1",
                "employee_id": "emp-1"
            }))
            .is_ok()
        );
        assert!(
            serde_json::from_value::<CompanyEvalRunParams>(json!({
                "suite_id": "suite-1",
                "employee_id": "emp-1",
                "skill_version": null
            }))
            .is_err()
        );
    }

    #[test]
    fn company_method_strings_map_in_both_directions() {
        for (method, wire) in [
            (ClientMethod::CompanyStart, COMPANY_START),
            (ClientMethod::CompanyOrgGet, COMPANY_ORG_GET),
            (ClientMethod::CompanyTaskList, COMPANY_TASK_LIST),
            (ClientMethod::CompanyPause, COMPANY_PAUSE),
            (ClientMethod::CompanyOrgUpsert, COMPANY_ORG_UPSERT),
            (ClientMethod::CompanyEmployeeUpsert, COMPANY_EMPLOYEE_UPSERT),
            (
                ClientMethod::CompanyEmployeeSetEnabled,
                COMPANY_EMPLOYEE_SET_ENABLED,
            ),
            (ClientMethod::CompanyProjectUpsert, COMPANY_PROJECT_UPSERT),
            (ClientMethod::CompanyProjectList, COMPANY_PROJECT_LIST),
            (
                ClientMethod::CompanyEvalSuiteUpsert,
                COMPANY_EVAL_SUITE_UPSERT,
            ),
            (ClientMethod::CompanyEvalRun, COMPANY_EVAL_RUN),
            (ClientMethod::CompanyEvalGet, COMPANY_EVAL_GET),
            (ClientMethod::CompanyTeamList, COMPANY_TEAM_LIST),
            (ClientMethod::CompanyTeamInstall, COMPANY_TEAM_INSTALL),
            (ClientMethod::CompanyTeamUninstall, COMPANY_TEAM_UNINSTALL),
            (
                ClientMethod::CompanyConnectorUpsert,
                COMPANY_CONNECTOR_UPSERT,
            ),
            (ClientMethod::CompanyConnectorList, COMPANY_CONNECTOR_LIST),
            (ClientMethod::CompanySummary, COMPANY_SUMMARY),
            (
                ClientMethod::CompanyOrchestrationCoreRollback,
                COMPANY_ORCHESTRATION_CORE_ROLLBACK,
            ),
        ] {
            assert_eq!(method.as_str(), wire);
            assert_eq!(
                wire,
                match method {
                    ClientMethod::CompanyStart => "company/start",
                    ClientMethod::CompanyOrgGet => "company/org/get",
                    ClientMethod::CompanyTaskList => "company/task/list",
                    ClientMethod::CompanyPause => "company/pause",
                    ClientMethod::CompanyOrgUpsert => "company/org/upsert",
                    ClientMethod::CompanyEmployeeUpsert => "company/employee/upsert",
                    ClientMethod::CompanyEmployeeSetEnabled => "company/employee/set_enabled",
                    ClientMethod::CompanyProjectUpsert => "company/project/upsert",
                    ClientMethod::CompanyProjectList => "company/project/list",
                    ClientMethod::CompanyEvalSuiteUpsert => "company/eval/suite/upsert",
                    ClientMethod::CompanyEvalRun => "company/eval/run",
                    ClientMethod::CompanyEvalGet => "company/eval/get",
                    ClientMethod::CompanyTeamList => "company/team/list",
                    ClientMethod::CompanyTeamInstall => "company/team/install",
                    ClientMethod::CompanyTeamUninstall => "company/team/uninstall",
                    ClientMethod::CompanyConnectorUpsert => "company/connector/upsert",
                    ClientMethod::CompanyConnectorList => "company/connector/list",
                    ClientMethod::CompanySummary => "company/summary",
                    ClientMethod::CompanyOrchestrationCoreRollback => {
                        "company/orchestration_core.rollback"
                    }
                    _ => unreachable!(),
                }
            );
            assert_eq!(
                serde_json::to_value(method).expect("serializes"),
                json!(wire)
            );
            assert_eq!(
                serde_json::from_value::<ClientMethod>(json!(wire)).expect("deserializes"),
                method
            );
            assert_eq!(capability_for(method), "runs");
        }
    }
}
