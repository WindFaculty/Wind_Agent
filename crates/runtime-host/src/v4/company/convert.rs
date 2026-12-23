//! Chuyển kiểu công ty giữa v3 và v4.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use windagent_api_v4::ns::company as q;
use windagent_api_v4::ns::vm::VmSettings;
use windagent_api_v4::value::{EmployeeId, SafeU64};
use windagent_protocol::v3 as p;

use super::super::convert::{self, num, v3_num};
use super::super::vm::convert as vm_convert;

/// Băm 53 bit của JSON chuẩn hóa (khóa sắp xếp đệ quy) làm revision bản ghi.
pub fn revision<T: serde::Serialize>(value: &T) -> SafeU64 {
    let value = serde_json::to_value(value).unwrap_or(serde_json::Value::Null);
    let canonical = canonical_json(value);
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest[..8]);
    let raw = u64::from_be_bytes(head) & ((1u64 << 53) - 1);
    SafeU64::new(raw)
}

fn canonical_json(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(String, serde_json::Value)> = map
                .into_iter()
                .map(|(key, value)| (key, canonical_json(value)))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut sorted = serde_json::Map::new();
            for (key, value) in entries {
                sorted.insert(key, value);
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(canonical_json).collect())
        }
        other => other,
    }
}

pub fn department(value: p::Department) -> q::Department {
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

pub fn v3_department(params: q::CompanyOrgUpsertParams) -> p::Department {
    p::Department {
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

fn model_policy(value: p::ModelPolicy) -> q::EmployeeModelPolicy {
    q::EmployeeModelPolicy {
        free_first: value.free_first,
        default_model: value.default_model.map(convert::model_ref),
        light: value.light.into_iter().map(convert::model_ref).collect(),
        standard: value.standard.into_iter().map(convert::model_ref).collect(),
        strong: value.strong.into_iter().map(convert::model_ref).collect(),
    }
}

fn v3_model_policy(value: q::EmployeeModelPolicy) -> p::ModelPolicy {
    p::ModelPolicy {
        free_first: value.free_first,
        default_model: value.default_model.map(convert::v3_model_ref),
        light: value.light.into_iter().map(convert::v3_model_ref).collect(),
        standard: value
            .standard
            .into_iter()
            .map(convert::v3_model_ref)
            .collect(),
        strong: value
            .strong
            .into_iter()
            .map(convert::v3_model_ref)
            .collect(),
    }
}

fn harness(value: p::EmployeeHarness) -> q::EmployeeHarness {
    match value {
        p::EmployeeHarness::Native => q::EmployeeHarness::Native,
        p::EmployeeHarness::Acp { agent_id } => q::EmployeeHarness::Acp { agent_id },
    }
}

fn v3_harness(value: q::EmployeeHarness) -> p::EmployeeHarness {
    match value {
        q::EmployeeHarness::Native => p::EmployeeHarness::Native,
        q::EmployeeHarness::Acp { agent_id } => p::EmployeeHarness::Acp { agent_id },
    }
}

fn autonomy(value: p::AutonomyLevel) -> q::AutonomyLevel {
    match value {
        p::AutonomyLevel::AskAlways => q::AutonomyLevel::AskAlways,
        p::AutonomyLevel::AutoInsidePolicy => q::AutonomyLevel::AutoInsidePolicy,
        p::AutonomyLevel::Unsupervised => q::AutonomyLevel::Unsupervised,
    }
}

fn v3_autonomy(value: q::AutonomyLevel) -> p::AutonomyLevel {
    match value {
        q::AutonomyLevel::AskAlways => p::AutonomyLevel::AskAlways,
        q::AutonomyLevel::AutoInsidePolicy => p::AutonomyLevel::AutoInsidePolicy,
        q::AutonomyLevel::Unsupervised => p::AutonomyLevel::Unsupervised,
    }
}

fn vm_settings(value: p::VmSettings) -> VmSettings {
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

fn v3_vm_settings(value: VmSettings) -> p::VmSettings {
    p::VmSettings {
        processors: v3_num(SafeU64::from(value.processors)),
        ram_mib: v3_num(value.ram_mib),
        ram_max_mib: value.ram_max_mib.map(v3_num),
        scratch_gib: v3_num(SafeU64::from(value.scratch_gib)),
        root_workload: value.root_workload,
        network: vm_convert::v3_network(value.network),
        work_quota_mib: value.work_quota_mib.map(v3_num),
        data_root: value.data_root,
        runtime_root: value.runtime_root,
        scratch_template: value.scratch_template,
        gui: value.gui,
    }
}

pub fn employee(value: p::EmployeeProfile) -> q::Employee {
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

pub fn v3_employee(
    employee_id: Option<EmployeeId>,
    spec: q::EmployeeSpec,
    created_ms: Option<SafeU64>,
    updated_ms: Option<SafeU64>,
) -> p::EmployeeProfile {
    let now = v3_num(SafeU64::new(u64::try_from(convert::now_ms()).unwrap_or(0)));
    p::EmployeeProfile {
        id: employee_id
            .map_or_else(|| generated("emp"), |id| id.0)
            .into(),
        name: spec.name,
        title: spec.title,
        department_id: spec.department_id.0.into(),
        reports_to: spec.reports_to.map(|id| id.0.into()),
        role_template: spec.role_template,
        harness: v3_harness(spec.harness),
        model_policy: v3_model_policy(spec.model_policy),
        skills: spec.skills,
        mcp_servers: spec.mcp_servers,
        acp_agents: spec.acp_agents,
        connector_accounts: spec.connector_accounts,
        execution: convert::v3_execution(spec.execution),
        vm: spec.vm.map(v3_vm_settings),
        max_parallel_runs: v3_num(SafeU64::from(spec.max_parallel_runs)),
        autonomy: v3_autonomy(spec.autonomy),
        enabled: spec.enabled,
        created_ms: created_ms.map_or(now, v3_num),
        updated_ms: updated_ms.map_or(now, v3_num),
    }
}

fn goal_state(value: p::GoalState) -> q::GoalState {
    match value {
        p::GoalState::Active => q::GoalState::Active,
        p::GoalState::Paused => q::GoalState::Paused,
        p::GoalState::Done => q::GoalState::Done,
        p::GoalState::Failed => q::GoalState::Failed,
    }
}

pub fn goal(value: p::Goal) -> q::Goal {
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

fn project_state(value: p::ProjectState) -> q::ProjectState {
    match value {
        p::ProjectState::Active => q::ProjectState::Active,
        p::ProjectState::Paused => q::ProjectState::Paused,
        p::ProjectState::Done => q::ProjectState::Done,
    }
}

fn v3_project_state(value: q::ProjectState) -> p::ProjectState {
    match value {
        q::ProjectState::Active => p::ProjectState::Active,
        q::ProjectState::Paused => p::ProjectState::Paused,
        q::ProjectState::Done => p::ProjectState::Done,
    }
}

pub fn project(value: p::Project) -> q::Project {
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

pub fn v3_project(value: q::ProjectUpsertParams) -> p::Project {
    p::Project {
        id: value
            .project_id
            .map_or_else(|| generated("prj"), |id| id.0)
            .into(),
        goal_id: value.spec.goal_id.0.into(),
        name: value.spec.name,
        instructions_path: value.spec.instructions_path,
        state: v3_project_state(value.spec.state),
    }
}

fn task_kind(value: p::TaskKind) -> q::CompanyTaskKind {
    match value {
        p::TaskKind::Work => q::CompanyTaskKind::Work,
        p::TaskKind::Review => q::CompanyTaskKind::Review,
        p::TaskKind::Synthesis => q::CompanyTaskKind::Synthesis,
    }
}

pub fn task_state(value: p::TaskState) -> q::CompanyTaskState {
    match value {
        p::TaskState::Backlog => q::CompanyTaskState::Backlog,
        p::TaskState::Ready => q::CompanyTaskState::Ready,
        p::TaskState::Blocked => q::CompanyTaskState::Blocked,
        p::TaskState::Claimed => q::CompanyTaskState::Claimed,
        p::TaskState::InProgress => q::CompanyTaskState::InProgress,
        p::TaskState::Review => q::CompanyTaskState::Review,
        p::TaskState::Done => q::CompanyTaskState::Done,
        p::TaskState::Failed => q::CompanyTaskState::Failed,
        p::TaskState::Cancelled => q::CompanyTaskState::Cancelled,
    }
}

fn v3_task_state(value: q::CompanyTaskState) -> p::TaskState {
    match value {
        q::CompanyTaskState::Backlog => p::TaskState::Backlog,
        q::CompanyTaskState::Ready => p::TaskState::Ready,
        q::CompanyTaskState::Blocked => p::TaskState::Blocked,
        q::CompanyTaskState::Claimed => p::TaskState::Claimed,
        q::CompanyTaskState::InProgress => p::TaskState::InProgress,
        q::CompanyTaskState::Review => p::TaskState::Review,
        q::CompanyTaskState::Done => p::TaskState::Done,
        q::CompanyTaskState::Failed => p::TaskState::Failed,
        q::CompanyTaskState::Cancelled => p::TaskState::Cancelled,
    }
}

pub fn v3_task_state_filter(value: q::CompanyTaskState) -> p::TaskState {
    v3_task_state(value)
}

fn verdict(value: p::ReviewVerdict) -> q::ReviewVerdict {
    match value {
        p::ReviewVerdict::Approved => q::ReviewVerdict::Approved,
        p::ReviewVerdict::ChangesRequested => q::ReviewVerdict::ChangesRequested,
        p::ReviewVerdict::Escalated => q::ReviewVerdict::Escalated,
    }
}

pub fn task(value: p::CompanyTask) -> q::CompanyTask {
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

pub fn eval_suite(value: p::EvalSuite) -> q::EvalSuite {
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

pub fn v3_eval_suite(value: q::EvalSuiteUpsertParams) -> p::EvalSuite {
    p::EvalSuite {
        id: value.suite_id.map_or_else(|| generated("suite"), |id| id.0),
        name: value.spec.name,
        workspace_id: value.spec.workspace_id.0.into(),
        cases: value
            .spec
            .cases
            .into_iter()
            .map(|case| p::EvalCase {
                id: case.case_id,
                prompt: case.prompt,
                fixture: case.fixture,
                expect: p::EvalExpectation {
                    must_pass_tests: case.expect.must_pass_tests,
                    must_touch: case.expect.must_touch,
                    forbidden_tools: case.expect.forbidden_tools,
                    rubric: case.expect.rubric,
                },
            })
            .collect(),
    }
}

pub fn eval_run(value: p::EvalRun) -> q::EvalRun {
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

fn run_state(value: p::RunState) -> q::CompanyRunState {
    match value {
        p::RunState::Queued => q::CompanyRunState::Queued,
        p::RunState::Running => q::CompanyRunState::Running,
        p::RunState::NeedsApproval => q::CompanyRunState::NeedsApproval,
        p::RunState::Done => q::CompanyRunState::Done,
        p::RunState::Failed => q::CompanyRunState::Failed,
        p::RunState::Cancelled => q::CompanyRunState::Cancelled,
        p::RunState::Interrupted => q::CompanyRunState::Interrupted,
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

pub fn team(value: p::TeamInfo) -> q::TeamInfo {
    q::TeamInfo {
        key: value.key,
        version: value.version,
        name: value.name,
        description: value.description,
        includes: value.includes,
    }
}

pub fn connector(value: p::ConnectorAccount) -> q::ConnectorAccount {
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

pub fn v3_connector(value: q::ConnectorUpsertParams) -> p::ConnectorAccount {
    p::ConnectorAccount {
        id: value.account_id,
        label: value.spec.label,
        kind: value.spec.kind,
        credential_target: value.spec.credential_target,
        owner_employee: value.spec.owner_employee.map(|id| id.0.into()),
        enabled: value.spec.enabled,
    }
}

pub fn budgets(values: Vec<p::BudgetStatus>) -> Vec<q::CompanyBudget> {
    values
        .into_iter()
        .map(|value| q::CompanyBudget {
            budget_id: value.id,
            scope: match value.scope {
                p::BudgetScope::Total => q::CompanyBudgetScope::Total,
                p::BudgetScope::Provider => q::CompanyBudgetScope::Provider,
                p::BudgetScope::Background => q::CompanyBudgetScope::Background,
                p::BudgetScope::Department => q::CompanyBudgetScope::Department,
                p::BudgetScope::Project => q::CompanyBudgetScope::Project,
                p::BudgetScope::Employee => q::CompanyBudgetScope::Employee,
                p::BudgetScope::Task => q::CompanyBudgetScope::Task,
            },
            provider_id: value.provider_id.map(|id| id.0.into()),
            scope_id: value.scope_id,
            period: match value.period {
                p::BudgetPeriod::Day => q::CompanyBudgetPeriod::Day,
                p::BudgetPeriod::Month => q::CompanyBudgetPeriod::Month,
            },
            limit_usd: value.limit_usd,
            spent_usd: value.spent_usd,
            reserved_usd: value.reserved_usd,
            state: match value.state {
                p::BudgetState::Ok => q::CompanyBudgetState::Ok,
                p::BudgetState::Warn => q::CompanyBudgetState::Warn,
                p::BudgetState::Exceeded => q::CompanyBudgetState::Exceeded,
            },
        })
        .collect()
}

pub fn summary(value: p::CompanySummary) -> q::CompanySummary {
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
    values: BTreeMap<String, p::SafeU64>,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn department(name: &str) -> p::Department {
        p::Department {
            id: "dep-1".into(),
            name: name.to_owned(),
            parent_id: None,
            path: "dep-1".to_owned(),
            enabled: true,
        }
    }

    #[test]
    fn revision_is_stable_and_depends_on_content() {
        let first = revision(&department("Kỹ thuật"));
        assert_eq!(first, revision(&department("Kỹ thuật")));
        assert_ne!(first, revision(&department("Kinh doanh")));
        assert!(first.get() < (1u64 << 53));
        let left: serde_json::Value = serde_json::json!({ "b": [1, { "d": 2, "c": 3 }], "a": 1 });
        let right: serde_json::Value = serde_json::json!({ "a": 1, "b": [1, { "c": 3, "d": 2 }] });
        assert_eq!(canonical_json(left), canonical_json(right));
    }
}
