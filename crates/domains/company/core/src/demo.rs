//! The organisation a new company starts with.

use windagent_company_api::{
    AutonomyLevel, Department, EmployeeHarness, EmployeeProfile, ModelPolicy,
};
use windagent_types::{DepartmentId, EmployeeId, SafeU64};
use windagent_vm_api::SessionExecution;

pub fn demo_departments() -> Vec<Department> {
    vec![
        Department {
            id: DepartmentId::from("exec"),
            name: "Executive".to_string(),
            parent_id: None,
            path: "exec".to_string(),
            enabled: true,
        },
        Department {
            id: DepartmentId::from("eng"),
            name: "Engineering".to_string(),
            parent_id: Some(DepartmentId::from("exec")),
            path: "exec/eng".to_string(),
            enabled: true,
        },
        Department {
            id: DepartmentId::from("qa"),
            name: "Quality Assurance".to_string(),
            parent_id: Some(DepartmentId::from("exec")),
            path: "exec/qa".to_string(),
            enabled: true,
        },
    ]
}

#[allow(clippy::too_many_arguments)]
fn demo_employee(
    id: &str,
    name: &str,
    title: &str,
    department: &str,
    reports_to: Option<&str>,
    role_template: &str,
    free_first: bool,
    now_ms: i64,
) -> EmployeeProfile {
    let stamp = SafeU64::saturating(u64::try_from(now_ms.max(0)).unwrap_or(0));
    EmployeeProfile {
        id: EmployeeId::from(id),
        name: name.to_string(),
        title: title.to_string(),
        department_id: DepartmentId::from(department),
        reports_to: reports_to.map(EmployeeId::from),
        role_template: role_template.to_string(),
        harness: EmployeeHarness::Native,
        model_policy: ModelPolicy {
            free_first,
            default_model: None,
            light: Vec::new(),
            standard: Vec::new(),
            strong: Vec::new(),
        },
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        acp_agents: Vec::new(),
        connector_accounts: Vec::new(),
        execution: SessionExecution::Host,
        vm: None,
        max_parallel_runs: SafeU64::new(1),
        autonomy: AutonomyLevel::AutoInsidePolicy,
        enabled: true,
        created_ms: stamp,
        updated_ms: stamp,
    }
}

/// The Phase-1 demo org: one CEO, two workers (eng-1, qa-1) and one
/// independent reviewer. Worker parallelism comes from having two
/// worker employees, each capped at one parallel run.
pub fn demo_employees(now_ms: i64) -> Vec<EmployeeProfile> {
    vec![
        demo_employee(
            "ceo",
            "CEO",
            "Chief Executive",
            "exec",
            None,
            "ceo",
            true,
            now_ms,
        ),
        demo_employee(
            "eng-1",
            "Eng One",
            "Engineer",
            "eng",
            Some("ceo"),
            "engineer",
            true,
            now_ms,
        ),
        demo_employee(
            "qa-1",
            "QA One",
            "QA Engineer",
            "qa",
            Some("ceo"),
            "engineer",
            true,
            now_ms,
        ),
        demo_employee(
            "reviewer",
            "Reviewer",
            "Independent Reviewer",
            "qa",
            Some("ceo"),
            "reviewer",
            false,
            now_ms,
        ),
    ]
}
