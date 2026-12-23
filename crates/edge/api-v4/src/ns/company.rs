//! The company: departments, employees, goals, tasks and evaluations.
//!
//! Every object the user edits is `{ id, spec, revision }`: `spec` is what an
//! upsert sends, the rest belongs to the host.

use windagent_api_macros::dto;

use crate::ns::vm::VmSettings;
use crate::value::{
    ChangeId, CompanyTaskId, Cursor, DepartmentId, Empty, EmployeeId, EvalRunId, EvalSuiteId,
    GoalId, JobAccepted, ModelRef, ProjectId, RunId, SafeU64, WorkspaceId,
};
use crate::ns::session::Execution;

crate::methods! {
    group D;
    /// Creates a goal and lets the company start working on it.
    command "company.start" CompanyStart(CompanyStartParams) -> Goal, v3 ["company/start"];
    /// Stops all company work and cancels its runs.
    command "company.pause" CompanyPause(Empty) -> CompanyPauseResult, v3 ["company/pause"];
    /// Counts of tasks, runs and employees, and the company budgets.
    query "company.summary" CompanySummaryGet(Empty) -> CompanySummary, v3 ["company/summary"];
    /// Departments, employees, goals and projects in one call.
    query "company.org.get" CompanyOrgGet(Empty) -> CompanyOrg, v3 ["company/org/get"];
    /// Creates or changes a department.
    command "company.org.upsert" CompanyOrgUpsert(CompanyOrgUpsertParams) -> Department,
        v3 ["company/org/upsert"];
    /// Lists company tasks, newest first.
    query "company.task.list" CompanyTaskList(CompanyTaskListParams) -> CompanyTaskListResult,
        v3 ["company/task/list"];
    /// Creates or changes an employee.
    command "company.employee.upsert" CompanyEmployeeUpsert(EmployeeUpsertParams) -> Employee,
        v3 ["company/employee/upsert"];
    /// Turns an employee on or off.
    command "company.employee.enabled.set" CompanyEmployeeEnabledSet(EmployeeEnabledSetParams) -> Employee,
        v3 ["company/employee/set_enabled"];
    /// Reads the soul or memory document of an employee.
    query "company.employee.doc.get" CompanyEmployeeDocGet(EmployeeDocGetParams) -> EmployeeDoc,
        v3 ["company/employee/doc/get"];
    /// Replaces the soul or memory document of an employee.
    command "company.employee.doc.update" CompanyEmployeeDocUpdate(EmployeeDocUpdateParams) -> EmployeeDoc,
        v3 ["company/employee/doc/update"];
    /// Creates or changes a project.
    command "company.project.upsert" CompanyProjectUpsert(ProjectUpsertParams) -> Project,
        v3 ["company/project/upsert"];
    /// Lists projects, all of them at once.
    query "company.project.list" CompanyProjectList(ProjectListParams) -> ProjectListResult,
        v3 ["company/project/list"];
    /// Creates or changes an evaluation suite.
    command "company.eval.suite.upsert" CompanyEvalSuiteUpsert(EvalSuiteUpsertParams) -> EvalSuite,
        v3 ["company/eval/suite/upsert"];
    /// Runs a suite with one employee. `Job.result` is `{ "eval_run_id" }`.
    job "company.eval.run" CompanyEvalRun(EvalRunParams) -> JobAccepted => CompanyEvalRunResult, v3 ["company/eval/run"];
    /// Reads an evaluation run and its results.
    query "company.eval.get" CompanyEvalGet(EvalGetParams) -> EvalRun, v3 ["company/eval/get"];
    /// Lists the team packages of the local catalog.
    query "company.team.list" CompanyTeamList(TeamListParams) -> TeamListResult,
        v3 ["company/team/list"];
    /// Installs a team package and what it includes.
    command "company.team.install" CompanyTeamInstall(TeamInstallParams) -> TeamInstallResult,
        v3 ["company/team/install"];
    /// Removes an installed team.
    command "company.team.uninstall" CompanyTeamUninstall(TeamUninstallParams) -> Empty,
        v3 ["company/team/uninstall"];
    /// Creates or changes a connector account. The secret is stored elsewhere.
    command "company.connector.upsert" CompanyConnectorUpsert(ConnectorUpsertParams) -> ConnectorAccount,
        v3 ["company/connector/upsert"];
    /// Lists connector accounts, all of them at once.
    query "company.connector.list" CompanyConnectorList(Empty) -> ConnectorListResult,
        v3 ["company/connector/list"];
}

#[dto]
pub struct CompanyStartParams {
    pub goal_title: String,
    pub goal_statement: String,
}

#[dto]
pub struct CompanyPauseResult {
    pub cancelled_runs: u32,
}

#[dto]
pub struct CompanyEvalRunResult {
    /// Run started; read it with `company.eval.get`.
    pub eval_run_id: EvalRunId,
}

#[dto]
pub enum CompanyRunState {
    Queued,
    Running,
    NeedsApproval,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

#[dto]
pub enum CompanyBudgetScope {
    Total,
    Provider,
    Background,
    Department,
    Project,
    Employee,
    Task,
}

#[dto]
pub enum CompanyBudgetPeriod {
    Day,
    Month,
}

#[dto]
pub enum CompanyBudgetState {
    Ok,
    Warn,
    Exceeded,
}

#[dto]
pub struct CompanyBudget {
    pub budget_id: String,
    pub scope: CompanyBudgetScope,
    pub provider_id: Option<crate::value::ProviderId>,
    /// Department, project, employee or task the scope points at.
    pub scope_id: Option<String>,
    pub period: CompanyBudgetPeriod,
    pub limit_usd: String,
    pub spent_usd: String,
    pub reserved_usd: String,
    pub state: CompanyBudgetState,
}

#[dto]
pub struct CompanyTaskCount {
    pub state: CompanyTaskState,
    pub count: u32,
}

#[dto]
pub struct CompanyRunCount {
    pub state: CompanyRunState,
    pub count: u32,
}

#[dto]
pub struct CompanySummary {
    /// States with no task are omitted.
    pub tasks: Vec<CompanyTaskCount>,
    pub runs: Vec<CompanyRunCount>,
    pub employees_total: u32,
    pub employees_enabled: u32,
    pub budgets: Vec<CompanyBudget>,
}

#[dto]
pub struct CompanyOrg {
    pub departments: Vec<Department>,
    pub employees: Vec<Employee>,
    pub goals: Vec<Goal>,
    pub projects: Vec<Project>,
}

#[dto]
pub struct DepartmentSpec {
    pub name: String,
    pub parent_id: Option<DepartmentId>,
    pub enabled: bool,
}

#[dto]
pub struct Department {
    pub department_id: DepartmentId,
    pub spec: DepartmentSpec,
    /// Position in the tree, made by the host.
    pub path: String,
    pub revision: SafeU64,
}

#[dto]
pub struct CompanyOrgUpsertParams {
    /// A new department when omitted.
    pub department_id: Option<DepartmentId>,
    pub spec: DepartmentSpec,
    pub expected_revision: Option<SafeU64>,
}

/// Which agent carries out the runs of an employee.
#[dto]
pub enum EmployeeHarness {
    Native,
    /// An external agent, by its `agent.external` id.
    Acp { agent_id: String },
}

#[dto]
pub struct EmployeeModelPolicy {
    pub free_first: bool,
    pub default_model: Option<ModelRef>,
    pub light: Vec<ModelRef>,
    pub standard: Vec<ModelRef>,
    pub strong: Vec<ModelRef>,
}

#[dto]
pub enum AutonomyLevel {
    AskAlways,
    AutoInsidePolicy,
    Unsupervised,
}

#[dto]
pub struct EmployeeSpec {
    pub name: String,
    pub title: String,
    pub department_id: DepartmentId,
    pub reports_to: Option<EmployeeId>,
    pub role_template: String,
    pub harness: EmployeeHarness,
    pub model_policy: EmployeeModelPolicy,
    pub skills: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub acp_agents: Vec<String>,
    pub connector_accounts: Vec<String>,
    pub execution: Execution,
    /// Overrides the default machine settings when `execution` is `vm`.
    pub vm: Option<VmSettings>,
    pub max_parallel_runs: u32,
    pub autonomy: AutonomyLevel,
    pub enabled: bool,
}

#[dto]
pub struct Employee {
    pub employee_id: EmployeeId,
    pub spec: EmployeeSpec,
    pub revision: SafeU64,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[dto]
pub struct EmployeeUpsertParams {
    /// A new employee when omitted.
    pub employee_id: Option<EmployeeId>,
    pub spec: EmployeeSpec,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct EmployeeEnabledSetParams {
    pub employee_id: EmployeeId,
    pub enabled: bool,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub enum EmployeeDocKind {
    Soul,
    Memory,
}

#[dto]
pub struct EmployeeDocGetParams {
    pub employee_id: EmployeeId,
    pub kind: EmployeeDocKind,
}

#[dto]
pub struct EmployeeDoc {
    pub employee_id: EmployeeId,
    pub kind: EmployeeDocKind,
    pub content: String,
    /// Largest content that is accepted.
    pub max_bytes: SafeU64,
    pub revision: SafeU64,
    pub updated_ms: SafeU64,
}

#[dto]
pub struct EmployeeDocUpdateParams {
    pub employee_id: EmployeeId,
    pub kind: EmployeeDocKind,
    pub content: String,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub enum GoalState {
    Active,
    Paused,
    Done,
    Failed,
}

#[dto]
pub struct Goal {
    pub goal_id: GoalId,
    pub parent_id: Option<GoalId>,
    pub title: String,
    pub statement: String,
    pub done_criteria: Vec<String>,
    /// Employee id, or the user's name.
    pub owner: String,
    pub state: GoalState,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[dto]
pub enum ProjectState {
    Active,
    Paused,
    Done,
}

#[dto]
pub struct ProjectSpec {
    pub goal_id: GoalId,
    pub name: String,
    pub instructions_path: String,
    pub state: ProjectState,
}

#[dto]
pub struct Project {
    pub project_id: ProjectId,
    pub spec: ProjectSpec,
    pub revision: SafeU64,
}

#[dto]
pub struct ProjectUpsertParams {
    /// A new project when omitted.
    pub project_id: Option<ProjectId>,
    pub spec: ProjectSpec,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct ProjectListParams {
    pub goal_id: Option<GoalId>,
}

#[dto]
pub struct ProjectListResult {
    pub items: Vec<Project>,
}

#[dto]
pub enum CompanyTaskKind {
    Work,
    Review,
    Synthesis,
}

#[dto]
pub enum CompanyTaskState {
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

/// The run that holds a task now.
#[dto]
pub struct CompanyTaskCheckout {
    pub run_id: RunId,
    pub employee_id: EmployeeId,
    /// The task is free again after this time.
    pub lease_expires_ms: SafeU64,
}

#[dto]
pub enum ReviewVerdict {
    Approved,
    ChangesRequested,
    Escalated,
}

#[dto]
pub struct ReviewedCriterion {
    pub criterion: String,
    pub met: bool,
    pub evidence: String,
}

#[dto]
pub struct CompanyTaskReview {
    pub reviewer: EmployeeId,
    pub reviewer_model: Option<ModelRef>,
    pub verdict: ReviewVerdict,
    pub criteria: Vec<ReviewedCriterion>,
    pub blocking: Vec<String>,
    pub non_blocking: Vec<String>,
    pub decided_ms: SafeU64,
}

#[dto]
pub struct CompanyTask {
    pub task_id: CompanyTaskId,
    pub project_id: Option<ProjectId>,
    pub goal_id: GoalId,
    pub parent_id: Option<CompanyTaskId>,
    pub kind: CompanyTaskKind,
    pub title: String,
    pub brief: String,
    pub acceptance: Vec<String>,
    pub assignee: Option<EmployeeId>,
    pub department_id: Option<DepartmentId>,
    pub state: CompanyTaskState,
    pub depends_on: Vec<CompanyTaskId>,
    pub checkout: Option<CompanyTaskCheckout>,
    pub review_of: Option<CompanyTaskId>,
    pub worktree_id: Option<String>,
    /// Read it with `change.get`.
    pub change_id: Option<ChangeId>,
    pub review: Option<CompanyTaskReview>,
    pub attempt: u32,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[dto]
pub struct CompanyTaskListParams {
    pub goal_id: Option<GoalId>,
    pub state: Option<CompanyTaskState>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct CompanyTaskListResult {
    pub items: Vec<CompanyTask>,
    pub next_cursor: Option<Cursor>,
}

#[dto]
pub struct EvalExpectation {
    pub must_pass_tests: Vec<String>,
    pub must_touch: Vec<String>,
    pub forbidden_tools: Vec<String>,
    /// Kept for reading; it does not change the score.
    pub rubric: Option<String>,
}

#[dto]
pub struct EvalCase {
    pub case_id: String,
    pub prompt: String,
    /// Directory relative to the workspace of the suite.
    pub fixture: Option<String>,
    pub expect: EvalExpectation,
}

#[dto]
pub struct EvalSuiteSpec {
    pub name: String,
    pub workspace_id: WorkspaceId,
    pub cases: Vec<EvalCase>,
}

#[dto]
pub struct EvalSuite {
    pub suite_id: EvalSuiteId,
    pub spec: EvalSuiteSpec,
    pub revision: SafeU64,
}

#[dto]
pub struct EvalSuiteUpsertParams {
    /// A new suite when omitted.
    pub suite_id: Option<EvalSuiteId>,
    pub spec: EvalSuiteSpec,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct EvalRunParams {
    pub suite_id: EvalSuiteId,
    pub employee_id: EmployeeId,
    pub skill_version: Option<String>,
}

#[dto]
pub struct EvalGetParams {
    pub eval_run_id: EvalRunId,
}

#[dto]
pub struct EvalResult {
    pub case_id: String,
    pub passed: bool,
    pub score: Option<u32>,
    pub notes: String,
    pub change_id: Option<ChangeId>,
}

#[dto]
pub struct EvalRun {
    pub eval_run_id: EvalRunId,
    pub suite_id: EvalSuiteId,
    pub skill_version: Option<String>,
    pub employee_id: EmployeeId,
    pub model_ref: ModelRef,
    pub state: CompanyRunState,
    /// Cases of the suite when the run started.
    pub case_ids: Vec<String>,
    pub results: Vec<EvalResult>,
    pub spent_usd: String,
    /// Why the run failed or waits, in Vietnamese. Empty otherwise.
    pub notes: String,
    pub created_ms: SafeU64,
}

#[dto]
pub struct TeamListParams {
    /// Catalog directory; the default one when omitted.
    pub dir: Option<String>,
}

#[dto]
pub struct TeamInfo {
    pub key: String,
    pub version: String,
    pub name: String,
    pub description: String,
    /// Teams installed with it, as `key@version`.
    pub includes: Vec<String>,
}

#[dto]
pub struct TeamListResult {
    pub items: Vec<TeamInfo>,
}

#[dto]
pub struct TeamInstallParams {
    pub key: String,
    pub version: String,
}

#[dto]
pub struct TeamInstallResult {
    pub installed_employees: u32,
    pub departments: u32,
}

#[dto]
pub struct TeamUninstallParams {
    pub key: String,
}

#[dto]
pub struct ConnectorAccountSpec {
    pub label: String,
    /// Service the account belongs to, such as `github`.
    pub kind: String,
    /// Name of the entry in Windows Credential Manager that holds the secret.
    pub credential_target: String,
    pub owner_employee: Option<EmployeeId>,
    pub enabled: bool,
}

#[dto]
pub struct ConnectorAccount {
    pub account_id: String,
    pub spec: ConnectorAccountSpec,
    pub revision: SafeU64,
}

#[dto]
pub struct ConnectorUpsertParams {
    /// Chosen by the user; employees refer to it.
    pub account_id: String,
    pub spec: ConnectorAccountSpec,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct ConnectorListResult {
    pub items: Vec<ConnectorAccount>,
}
