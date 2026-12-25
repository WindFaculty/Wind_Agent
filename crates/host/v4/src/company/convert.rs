//! Chuyển kiểu công ty giữa nghiệp vụ và API v4.

use std::collections::BTreeMap;

use windagent_api_v4::ns::company as q;
use windagent_api_v4::ns::vm::VmSettings;
use windagent_api_v4::value::{EmployeeId, SafeU64};

use super::super::convert::{self, domain_num, num, revision};
use super::super::vm::convert as vm_convert;

pub fn department(value: windagent_company_api::Department) -> q::Department {
    let revision = revision(&value);
    q::Department {
        department_id: value.id.0.into(),
        spec: q::DepartmentSpec {
            name: value.name,
            parent_id: value.parent_id.map(|id| id.0.into()),
            enabled: value.enabled,
        },
        path: value.path,
        revision,
    }
}

pub fn domain_department(params: q::CompanyOrgUpsertParams) -> windagent_company_api::Department {
    windagent_company_api::Department {
        id: params
            .department_id
            .map_or_else(|| generated("dep"), |id| id.0)
            .into(),
        name: params.spec.name,
        parent_id: params.spec.parent_id.map(|id| id.0.into()),
        path: String::new(),
        enabled: params.spec.enabled,
    }
}

pub fn generated(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

fn model_policy(value: windagent_company_api::ModelPolicy) -> q::EmployeeModelPolicy {
    q::EmployeeModelPolicy {
        free_first: value.free_first,
        default_model: value.default_model.map(convert::model_ref),
        light: value.light.into_iter().map(convert::model_ref).collect(),
        standard: value.standard.into_iter().map(convert::model_ref).collect(),
        strong: value.strong.into_iter().map(convert::model_ref).collect(),
    }
}

fn domain_model_policy(value: q::EmployeeModelPolicy) -> windagent_company_api::ModelPolicy {
    windagent_company_api::ModelPolicy {
        free_first: value.free_first,
        default_model: value.default_model.map(convert::domain_model_ref),
        light: value
            .light
            .into_iter()
            .map(convert::domain_model_ref)
            .collect(),
        standard: value
            .standard
            .into_iter()
            .map(convert::domain_model_ref)
            .collect(),
        strong: value
            .strong
            .into_iter()
            .map(convert::domain_model_ref)
            .collect(),
    }
}

fn harness(value: windagent_company_api::EmployeeHarness) -> q::EmployeeHarness {
    match value {
        windagent_company_api::EmployeeHarness::Native => q::EmployeeHarness::Native,
        windagent_company_api::EmployeeHarness::Acp { agent_id } => {
            q::EmployeeHarness::Acp { agent_id }
        }
    }
}

fn domain_harness(value: q::EmployeeHarness) -> windagent_company_api::EmployeeHarness {
    match value {
        q::EmployeeHarness::Native => windagent_company_api::EmployeeHarness::Native,
        q::EmployeeHarness::Acp { agent_id } => {
            windagent_company_api::EmployeeHarness::Acp { agent_id }
        }
    }
}

fn autonomy(value: windagent_company_api::AutonomyLevel) -> q::AutonomyLevel {
    match value {
        windagent_company_api::AutonomyLevel::AskAlways => q::AutonomyLevel::AskAlways,
        windagent_company_api::AutonomyLevel::AutoInsidePolicy => {
            q::AutonomyLevel::AutoInsidePolicy
        }
        windagent_company_api::AutonomyLevel::Unsupervised => q::AutonomyLevel::Unsupervised,
    }
}

fn domain_autonomy(value: q::AutonomyLevel) -> windagent_company_api::AutonomyLevel {
    match value {
        q::AutonomyLevel::AskAlways => windagent_company_api::AutonomyLevel::AskAlways,
        q::AutonomyLevel::AutoInsidePolicy => {
            windagent_company_api::AutonomyLevel::AutoInsidePolicy
        }
        q::AutonomyLevel::Unsupervised => windagent_company_api::AutonomyLevel::Unsupervised,
    }
}

fn vm_settings(value: windagent_vm_api::VmSettings) -> VmSettings {
    VmSettings {
        processors: u32::try_from(value.processors.get()).unwrap_or(u32::MAX),
        ram_mib: num(value.ram_mib),
        ram_max_mib: value.ram_max_mib.map(num),
        scratch_gib: u32::try_from(value.scratch_gib.get()).unwrap_or(u32::MAX),
        root_workload: value.root_workload,
        network: vm_convert::network(value.network),
        work_quota_mib: value.work_quota_mib.map(num),
        data_root: value.data_root,
        runtime_root: value.runtime_root,
        scratch_template: value.scratch_template,
        gui: value.gui,
    }
}

fn domain_vm_settings(value: VmSettings) -> windagent_vm_api::VmSettings {
    windagent_vm_api::VmSettings {
        processors: domain_num(SafeU64::from(value.processors)),
        ram_mib: domain_num(value.ram_mib),
        ram_max_mib: value.ram_max_mib.map(domain_num),
        scratch_gib: domain_num(SafeU64::from(value.scratch_gib)),
        root_workload: value.root_workload,
        network: vm_convert::domain_network(value.network),
        work_quota_mib: value.work_quota_mib.map(domain_num),
        data_root: value.data_root,
        runtime_root: value.runtime_root,
        scratch_template: value.scratch_template,
        gui: value.gui,
    }
}

pub fn employee(value: windagent_company_api::EmployeeProfile) -> q::Employee {
    q::Employee {
        employee_id: value.id.0.into(),
        spec: q::EmployeeSpec {
            name: value.name,
            title: value.title,
            department_id: value.department_id.0.into(),
            reports_to: value.reports_to.map(|id| id.0.into()),
            role_template: value.role_template,
            harness: harness(value.harness),
            model_policy: model_policy(value.model_policy),
            skills: value.skills,
            mcp_servers: value.mcp_servers,
            acp_agents: value.acp_agents,
            connector_accounts: value.connector_accounts,
            execution: convert::execution(value.execution),
            vm: value.vm.map(vm_settings),
            max_parallel_runs: u32::try_from(value.max_parallel_runs.get()).unwrap_or(u32::MAX),
            autonomy: autonomy(value.autonomy),
            enabled: value.enabled,
        },
        revision: num(value.updated_ms),
        created_ms: num(value.created_ms),
        updated_ms: num(value.updated_ms),
    }
}

pub fn domain_employee(
    employee_id: Option<EmployeeId>,
    spec: q::EmployeeSpec,
    created_ms: Option<SafeU64>,
    updated_ms: Option<SafeU64>,
) -> windagent_company_api::EmployeeProfile {
    let now = domain_num(SafeU64::new(u64::try_from(convert::now_ms()).unwrap_or(0)));
    windagent_company_api::EmployeeProfile {
        id: employee_id
            .map_or_else(|| generated("emp"), |id| id.0)
            .into(),
        name: spec.name,
        title: spec.title,
        department_id: spec.department_id.0.into(),
        reports_to: spec.reports_to.map(|id| id.0.into()),
        role_template: spec.role_template,
        harness: domain_harness(spec.harness),
        model_policy: domain_model_policy(spec.model_policy),
        skills: spec.skills,
        mcp_servers: spec.mcp_servers,
        acp_agents: spec.acp_agents,
        connector_accounts: spec.connector_accounts,
        execution: convert::domain_execution(spec.execution),
        vm: spec.vm.map(domain_vm_settings),
        max_parallel_runs: domain_num(SafeU64::from(spec.max_parallel_runs)),
        autonomy: domain_autonomy(spec.autonomy),
        enabled: spec.enabled,
        created_ms: created_ms.map_or(now, domain_num),
        updated_ms: updated_ms.map_or(now, domain_num),
    }
}

fn goal_state(value: windagent_company_api::GoalState) -> q::GoalState {
    match value {
        windagent_company_api::GoalState::Active => q::GoalState::Active,
        windagent_company_api::GoalState::Paused => q::GoalState::Paused,
        windagent_company_api::GoalState::Done => q::GoalState::Done,
        windagent_company_api::GoalState::Failed => q::GoalState::Failed,
    }
}

pub fn goal(value: windagent_company_api::Goal) -> q::Goal {
    q::Goal {
        goal_id: value.id.0.into(),
        parent_id: value.parent_id.map(|id| id.0.into()),
        title: value.title,
        statement: value.statement,
        done_criteria: value.done_criteria,
        owner: value.owner,
        state: goal_state(value.state),
        created_ms: num(value.created_ms),
        updated_ms: num(value.updated_ms),
    }
}

fn project_state(value: windagent_company_api::ProjectState) -> q::ProjectState {
    match value {
        windagent_company_api::ProjectState::Active => q::ProjectState::Active,
        windagent_company_api::ProjectState::Paused => q::ProjectState::Paused,
        windagent_company_api::ProjectState::Done => q::ProjectState::Done,
    }
}

fn domain_project_state(value: q::ProjectState) -> windagent_company_api::ProjectState {
    match value {
        q::ProjectState::Active => windagent_company_api::ProjectState::Active,
        q::ProjectState::Paused => windagent_company_api::ProjectState::Paused,
        q::ProjectState::Done => windagent_company_api::ProjectState::Done,
    }
}

pub fn project(value: windagent_company_api::Project) -> q::Project {
    let revision = revision(&value);
    q::Project {
        project_id: value.id.0.into(),
        spec: q::ProjectSpec {
            goal_id: value.goal_id.0.into(),
            name: value.name,
            instructions_path: value.instructions_path,
            state: project_state(value.state),
        },
        revision,
    }
}

pub fn domain_project(value: q::ProjectUpsertParams) -> windagent_company_api::Project {
    windagent_company_api::Project {
        id: value
            .project_id
            .map_or_else(|| generated("prj"), |id| id.0)
            .into(),
        goal_id: value.spec.goal_id.0.into(),
        name: value.spec.name,
        instructions_path: value.spec.instructions_path,
        state: domain_project_state(value.spec.state),
    }
}

fn task_kind(value: windagent_company_api::TaskKind) -> q::CompanyTaskKind {
    match value {
        windagent_company_api::TaskKind::Work => q::CompanyTaskKind::Work,
        windagent_company_api::TaskKind::Review => q::CompanyTaskKind::Review,
        windagent_company_api::TaskKind::Synthesis => q::CompanyTaskKind::Synthesis,
    }
}

pub fn task_state(value: windagent_company_api::TaskState) -> q::CompanyTaskState {
    match value {
        windagent_company_api::TaskState::Backlog => q::CompanyTaskState::Backlog,
        windagent_company_api::TaskState::Ready => q::CompanyTaskState::Ready,
        windagent_company_api::TaskState::Blocked => q::CompanyTaskState::Blocked,
        windagent_company_api::TaskState::Claimed => q::CompanyTaskState::Claimed,
        windagent_company_api::TaskState::InProgress => q::CompanyTaskState::InProgress,
        windagent_company_api::TaskState::Review => q::CompanyTaskState::Review,
        windagent_company_api::TaskState::Done => q::CompanyTaskState::Done,
        windagent_company_api::TaskState::Failed => q::CompanyTaskState::Failed,
        windagent_company_api::TaskState::Cancelled => q::CompanyTaskState::Cancelled,
    }
}

fn domain_task_state(value: q::CompanyTaskState) -> windagent_company_api::TaskState {
    match value {
        q::CompanyTaskState::Backlog => windagent_company_api::TaskState::Backlog,
        q::CompanyTaskState::Ready => windagent_company_api::TaskState::Ready,
        q::CompanyTaskState::Blocked => windagent_company_api::TaskState::Blocked,
        q::CompanyTaskState::Claimed => windagent_company_api::TaskState::Claimed,
        q::CompanyTaskState::InProgress => windagent_company_api::TaskState::InProgress,
        q::CompanyTaskState::Review => windagent_company_api::TaskState::Review,
        q::CompanyTaskState::Done => windagent_company_api::TaskState::Done,
        q::CompanyTaskState::Failed => windagent_company_api::TaskState::Failed,
        q::CompanyTaskState::Cancelled => windagent_company_api::TaskState::Cancelled,
    }
}

pub fn domain_task_state_filter(value: q::CompanyTaskState) -> windagent_company_api::TaskState {
    domain_task_state(value)
}

fn verdict(value: windagent_company_api::ReviewVerdict) -> q::ReviewVerdict {
    match value {
        windagent_company_api::ReviewVerdict::Approved => q::ReviewVerdict::Approved,
        windagent_company_api::ReviewVerdict::ChangesRequested => {
            q::ReviewVerdict::ChangesRequested
        }
        windagent_company_api::ReviewVerdict::Escalated => q::ReviewVerdict::Escalated,
    }
}

pub fn task(value: windagent_company_api::CompanyTask) -> q::CompanyTask {
    q::CompanyTask {
        task_id: value.id.0.into(),
        project_id: value.project_id.map(|id| id.0.into()),
        goal_id: value.goal_id.0.into(),
        parent_id: value.parent_id.map(|id| id.0.into()),
        kind: task_kind(value.kind),
        title: value.title,
        brief: value.brief,
        acceptance: value.acceptance,
        assignee: value.assignee.map(|id| id.0.into()),
        department_id: value.department_id.map(|id| id.0.into()),
        state: task_state(value.state),
        depends_on: value.depends_on.into_iter().map(|id| id.0.into()).collect(),
        checkout: value.checkout.map(|checkout| q::CompanyTaskCheckout {
            run_id: checkout.run_id.0.into(),
            employee_id: checkout.employee_id.0.into(),
            lease_expires_ms: num(checkout.lease_expires_at_ms),
        }),
        review_of: value.review_of.map(|id| id.0.into()),
        worktree_id: value.worktree_id,
        change_id: value.changeset_id.map(|id| id.0.into()),
        review: value.review.map(|review| q::CompanyTaskReview {
            reviewer: review.reviewer.0.into(),
            reviewer_model: review.reviewer_model.map(convert::model_ref),
            verdict: verdict(review.verdict),
            criteria: review
                .criteria
                .into_iter()
                .map(|criterion| q::ReviewedCriterion {
                    criterion: criterion.criterion,
                    met: criterion.met,
                    evidence: criterion.evidence,
                })
                .collect(),
            blocking: review.blocking,
            non_blocking: review.non_blocking,
            decided_ms: num(review.decided_ms),
        }),
        attempt: u32::try_from(value.attempt.get()).unwrap_or(u32::MAX),
        created_ms: num(value.created_ms),
        updated_ms: num(value.updated_ms),
    }
}

pub fn eval_suite(value: windagent_company_api::EvalSuite) -> q::EvalSuite {
    let revision = revision(&value);
    q::EvalSuite {
        suite_id: value.id.into(),
        spec: q::EvalSuiteSpec {
            name: value.name,
            workspace_id: value.workspace_id.0.into(),
            cases: value
                .cases
                .into_iter()
                .map(|case| q::EvalCase {
                    case_id: case.id,
                    prompt: case.prompt,
                    fixture: case.fixture,
                    expect: q::EvalExpectation {
                        must_pass_tests: case.expect.must_pass_tests,
                        must_touch: case.expect.must_touch,
                        forbidden_tools: case.expect.forbidden_tools,
                        rubric: case.expect.rubric,
                    },
                })
                .collect(),
        },
        revision,
    }
}

pub fn domain_eval_suite(value: q::EvalSuiteUpsertParams) -> windagent_company_api::EvalSuite {
    windagent_company_api::EvalSuite {
        id: value.suite_id.map_or_else(|| generated("suite"), |id| id.0),
        name: value.spec.name,
        workspace_id: value.spec.workspace_id.0.into(),
        cases: value
            .spec
            .cases
            .into_iter()
            .map(|case| windagent_company_api::EvalCase {
                id: case.case_id,
                prompt: case.prompt,
                fixture: case.fixture,
                expect: windagent_company_api::EvalExpectation {
                    must_pass_tests: case.expect.must_pass_tests,
                    must_touch: case.expect.must_touch,
                    forbidden_tools: case.expect.forbidden_tools,
                    rubric: case.expect.rubric,
                },
            })
            .collect(),
    }
}

pub fn eval_run(value: windagent_company_api::EvalRun) -> q::EvalRun {
    q::EvalRun {
        eval_run_id: value.id.into(),
        suite_id: value.suite_id.into(),
        skill_version: value.skill_version,
        employee_id: value.employee_id.0.into(),
        model_ref: convert::model_ref(value.model_ref),
        state: run_state(value.state),
        case_ids: value.case_ids,
        results: value
            .results
            .into_iter()
            .map(|result| q::EvalResult {
                case_id: result.case_id,
                passed: result.passed,
                score: result
                    .score
                    .and_then(|score| u32::try_from(score.get()).ok()),
                notes: result.notes,
                change_id: result.changeset_id.map(|id| id.0.into()),
            })
            .collect(),
        spent_usd: value.spent_usd,
        notes: value.notes,
        created_ms: num(value.created_ms),
    }
}

fn run_state(value: windagent_types::RunState) -> q::CompanyRunState {
    match value {
        windagent_types::RunState::Queued => q::CompanyRunState::Queued,
        windagent_types::RunState::Running => q::CompanyRunState::Running,
        windagent_types::RunState::NeedsApproval => q::CompanyRunState::NeedsApproval,
        windagent_types::RunState::Done => q::CompanyRunState::Done,
        windagent_types::RunState::Failed => q::CompanyRunState::Failed,
        windagent_types::RunState::Cancelled => q::CompanyRunState::Cancelled,
        windagent_types::RunState::Interrupted => q::CompanyRunState::Interrupted,
    }
}

fn run_state_from_wire(value: &str) -> Option<q::CompanyRunState> {
    match value {
        "queued" => Some(q::CompanyRunState::Queued),
        "running" => Some(q::CompanyRunState::Running),
        "needs_approval" => Some(q::CompanyRunState::NeedsApproval),
        "done" => Some(q::CompanyRunState::Done),
        "failed" => Some(q::CompanyRunState::Failed),
        "cancelled" => Some(q::CompanyRunState::Cancelled),
        "interrupted" => Some(q::CompanyRunState::Interrupted),
        _ => None,
    }
}

fn task_state_from_wire(value: &str) -> Option<q::CompanyTaskState> {
    match value {
        "backlog" => Some(q::CompanyTaskState::Backlog),
        "ready" => Some(q::CompanyTaskState::Ready),
        "blocked" => Some(q::CompanyTaskState::Blocked),
        "claimed" => Some(q::CompanyTaskState::Claimed),
        "in_progress" => Some(q::CompanyTaskState::InProgress),
        "review" => Some(q::CompanyTaskState::Review),
        "done" => Some(q::CompanyTaskState::Done),
        "failed" => Some(q::CompanyTaskState::Failed),
        "cancelled" => Some(q::CompanyTaskState::Cancelled),
        _ => None,
    }
}

pub fn team(value: windagent_company_api::TeamInfo) -> q::TeamInfo {
    q::TeamInfo {
        key: value.key,
        version: value.version,
        name: value.name,
        description: value.description,
        includes: value.includes,
    }
}

pub fn connector(value: windagent_company_api::ConnectorAccount) -> q::ConnectorAccount {
    let revision = revision(&value);
    q::ConnectorAccount {
        account_id: value.id,
        spec: q::ConnectorAccountSpec {
            label: value.label,
            kind: value.kind,
            credential_target: value.credential_target,
            owner_employee: value.owner_employee.map(|id| id.0.into()),
            enabled: value.enabled,
        },
        revision,
    }
}

pub fn domain_connector(
    value: q::ConnectorUpsertParams,
) -> windagent_company_api::ConnectorAccount {
    windagent_company_api::ConnectorAccount {
        id: value.account_id,
        label: value.spec.label,
        kind: value.spec.kind,
        credential_target: value.spec.credential_target,
        owner_employee: value.spec.owner_employee.map(|id| id.0.into()),
        enabled: value.spec.enabled,
    }
}

pub fn budgets(values: Vec<windagent_gateway_api::BudgetStatus>) -> Vec<q::CompanyBudget> {
    values
        .into_iter()
        .map(|value| q::CompanyBudget {
            budget_id: value.id,
            scope: match value.scope {
                windagent_gateway_api::BudgetScope::Total => q::CompanyBudgetScope::Total,
                windagent_gateway_api::BudgetScope::Provider => q::CompanyBudgetScope::Provider,
                windagent_gateway_api::BudgetScope::Background => q::CompanyBudgetScope::Background,
                windagent_gateway_api::BudgetScope::Department => q::CompanyBudgetScope::Department,
                windagent_gateway_api::BudgetScope::Project => q::CompanyBudgetScope::Project,
                windagent_gateway_api::BudgetScope::Employee => q::CompanyBudgetScope::Employee,
                windagent_gateway_api::BudgetScope::Task => q::CompanyBudgetScope::Task,
            },
            provider_id: value.provider_id.map(|id| id.0.into()),
            scope_id: value.scope_id,
            period: match value.period {
                windagent_gateway_api::BudgetPeriod::Day => q::CompanyBudgetPeriod::Day,
                windagent_gateway_api::BudgetPeriod::Month => q::CompanyBudgetPeriod::Month,
            },
            limit_usd: value.limit_usd,
            spent_usd: value.spent_usd,
            reserved_usd: value.reserved_usd,
            state: match value.state {
                windagent_gateway_api::BudgetState::Ok => q::CompanyBudgetState::Ok,
                windagent_gateway_api::BudgetState::Warn => q::CompanyBudgetState::Warn,
                windagent_gateway_api::BudgetState::Exceeded => q::CompanyBudgetState::Exceeded,
            },
        })
        .collect()
}

pub fn summary(value: windagent_company_api::CompanySummary) -> q::CompanySummary {
    q::CompanySummary {
        tasks: counts(value.tasks_by_state, task_state_from_wire)
            .into_iter()
            .map(|(state, count)| q::CompanyTaskCount { state, count })
            .collect(),
        runs: counts(value.runs_by_state, run_state_from_wire)
            .into_iter()
            .map(|(state, count)| q::CompanyRunCount { state, count })
            .collect(),
        employees_total: u32::try_from(value.employees_total.get()).unwrap_or(u32::MAX),
        employees_enabled: u32::try_from(value.employees_enabled.get()).unwrap_or(u32::MAX),
        budgets: budgets(value.budgets),
    }
}

fn counts<T: Copy>(
    values: BTreeMap<String, windagent_types::SafeU64>,
    map: impl Fn(&str) -> Option<T>,
) -> Vec<(T, u32)> {
    values
        .into_iter()
        .filter_map(|(key, count)| {
            let state = map(&key)?;
            Some((state, u32::try_from(count.get()).unwrap_or(u32::MAX)))
        })
        .collect()
}
