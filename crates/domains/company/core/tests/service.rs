mod common;

use std::sync::Arc;

use common::{company, demo, department, employee};
use windagent_clock::SystemClock;
use windagent_company::suite::validate_relative_path;
use windagent_company::{Company, Known};
use windagent_company_api::{
    ConnectorAccount, EvalCase, EvalExpectation, EvalSuite, Project, ProjectState,
};
use windagent_types::{EmployeeId, ErrorCode, GoalId, ProjectId, RunState, SafeU64, WorkspaceId};

#[test]
fn an_empty_company_gets_the_demo_people_once() {
    let fixture = company();
    let first = fixture.company.staffed().unwrap();
    assert_eq!(first.len(), 4);
    assert_eq!(fixture.company.org().unwrap().departments.len(), 3);
    assert_eq!(fixture.company.staffed().unwrap(), first);

    let own = company();
    own.company
        .upsert_department(&department("ops", None))
        .unwrap();
    assert!(own.company.staffed().unwrap().is_empty());
}

#[test]
fn a_goal_starts_with_a_project_of_the_same_name() {
    let fixture = company();
    let (goal, project) = fixture.company.add_goal("Ship it", "Deliver").unwrap();
    let org = fixture.company.org().unwrap();
    assert_eq!(org.goals[0].id, goal);
    assert_eq!(org.goals[0].done_criteria, ["Deliver"]);
    assert_eq!(org.projects[0].id, project);
    assert_eq!(org.projects[0].name, "Ship it");
}

#[test]
fn a_project_needs_a_name_and_a_known_goal() {
    let company = company().company;
    let (goal_id, first) = company.add_goal("First", "Deliver").unwrap();
    let project = Project {
        id: ProjectId::from("proj-1"),
        goal_id: goal_id.clone(),
        name: "Second".to_string(),
        instructions_path: "AGENTS.md".to_string(),
        state: ProjectState::Active,
    };
    let unknown_goal = Project {
        goal_id: GoalId::from("goal-missing"),
        ..project.clone()
    };
    let no_name = Project {
        name: "  ".to_string(),
        ..project.clone()
    };
    for bad in [unknown_goal, no_name] {
        let error = company.upsert_project(&bad).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidParams);
    }
    assert_eq!(company.upsert_project(&project).unwrap(), project);
    let ids = |goal: &GoalId| -> Vec<ProjectId> {
        let projects = company.projects(Some(goal)).unwrap();
        projects.into_iter().map(|project| project.id).collect()
    };
    let mut found = ids(&goal_id);
    found.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    assert_eq!(found, [project.id, first]);
    assert!(ids(&GoalId::from("goal-other")).is_empty());
}

#[test]
fn an_employee_may_only_name_what_the_host_knows() {
    let company = company().company;
    company.upsert_department(&department("eng", None)).unwrap();
    let mut profile = employee("eng-1", "eng", None);
    profile.skills = vec!["rust".to_string()];
    let refused = company
        .upsert_employee(&profile, &Known::default())
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidParams);
    let known = Known {
        skills: vec!["rust".to_string()],
        ..Known::default()
    };
    company.upsert_employee(&profile, &known).unwrap();

    profile.connector_accounts = vec!["acct-1".to_string()];
    assert!(company.upsert_employee(&profile, &known).is_err());
}

#[test]
fn only_switching_off_stops_the_work_of_an_employee() {
    let fixture = company();
    fixture.company.staffed().unwrap();
    let id = EmployeeId::from("eng-1");
    let off = fixture.company.set_employee_enabled(&id, false).unwrap();
    assert!(!off.enabled);
    assert_eq!(fixture.company.employee(&id).unwrap().unwrap(), off);
    assert!(
        fixture
            .company
            .set_employee_enabled(&id, true)
            .unwrap()
            .enabled
    );
    assert_eq!(*fixture.routines.stopped.lock().unwrap(), ["eng-1"]);
    let missing = fixture
        .company
        .set_employee_enabled(&EmployeeId::from("nobody"), false)
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);

    assert_eq!(fixture.company.pause().unwrap(), 2);
    assert_eq!(
        *fixture.routines.stopped.lock().unwrap(),
        ["eng-1", "everyone"]
    );
}

#[test]
fn a_connector_needs_its_fields_and_a_known_owner() {
    let company = company().company;
    let account = ConnectorAccount {
        id: "acct-1".to_string(),
        label: "Work".to_string(),
        kind: "github".to_string(),
        credential_target: "mcp:eng-1:github:api_token".to_string(),
        owner_employee: Some(EmployeeId::from("eng-1")),
        enabled: true,
    };
    let refused = |account: &ConnectorAccount| {
        let error = company.upsert_connector(account).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidParams);
    };
    refused(&account);
    company.store().upsert_employee(&demo("eng-1")).unwrap();
    refused(&ConnectorAccount {
        label: " ".to_string(),
        ..account.clone()
    });
    refused(&ConnectorAccount {
        credential_target: String::new(),
        ..account.clone()
    });
    assert_eq!(company.upsert_connector(&account).unwrap(), account);
    assert_eq!(company.connectors().unwrap(), [account]);
}

#[test]
fn the_summary_counts_people_and_runs() {
    let company = company().company;
    company.staffed().unwrap();
    company
        .set_employee_enabled(&EmployeeId::from("eng-1"), false)
        .unwrap();
    let summary = company.summary(Vec::new()).unwrap();
    assert_eq!(summary.employees_total, SafeU64::new(4));
    assert_eq!(summary.employees_enabled, SafeU64::new(3));
    assert_eq!(summary.runs_by_state["done"], SafeU64::new(3));
    assert!(summary.tasks_by_state.is_empty());
}

fn suite(tool: &str) -> EvalSuite {
    EvalSuite {
        id: "suite-1".to_string(),
        name: "Smoke".to_string(),
        workspace_id: WorkspaceId::from("ws-1"),
        cases: vec![EvalCase {
            id: "c1".to_string(),
            prompt: "say hi".to_string(),
            fixture: None,
            expect: EvalExpectation {
                must_touch: vec!["a.txt".to_string()],
                forbidden_tools: vec![tool.to_string()],
                ..EvalExpectation::default()
            },
        }],
    }
}

#[test]
fn a_suite_is_stored_with_trimmed_tool_names() {
    let company = company().company;
    let saved = company.upsert_suite(&suite("  run_command  ")).unwrap();
    assert_eq!(saved.cases[0].expect.forbidden_tools, ["run_command"]);
    assert_eq!(company.suite("suite-1").unwrap(), Some(saved));
    let refused = company.upsert_suite(&suite("run command")).unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidParams);
}

#[test]
fn an_evaluation_the_last_host_left_running_has_failed() {
    let fixture = company();
    fixture.company.staffed().unwrap();
    let suite = fixture.company.upsert_suite(&suite("run_command")).unwrap();
    let employee = EmployeeId::from("eng-1");
    let run = fixture.company.start_eval(&suite, &employee, None).unwrap();
    assert_eq!(run.state, RunState::Running);
    assert_eq!(run.case_ids, ["c1"]);

    let next = Company::open(
        fixture.company.store().clone(),
        fixture.routines.clone(),
        Arc::new(SystemClock::new()),
    )
    .unwrap();
    let left = next.eval_run(&run.id).unwrap().unwrap();
    assert_eq!(left.state, RunState::Failed);
    assert_eq!(left.notes, "host stopped");
}

#[test]
fn validate_relative_path_rejects_win32_normalized_forms() {
    for bad in [
        "a/..",
        "../outside",
        "foo.",
        "dir/foo.",
        "foo ",
        "dir/foo ",
        "c:x",
        "a:b",
        r"\\?\C:\x",
        r"\\?\x",
        "CON",
        "dir/NUL.txt",
    ] {
        assert!(validate_relative_path(bad).is_err(), "{bad}");
    }
    for good in ["fixtures/base", "a/b.txt", ".hidden"] {
        assert!(validate_relative_path(good).is_ok(), "{good}");
    }
}

#[test]
fn a_suite_stays_inside_the_workspace_and_names_each_case_once() {
    let company = company().company;
    let refused = |change: fn(&mut EvalSuite)| {
        let mut suite = suite("run_command");
        change(&mut suite);
        let error = company.upsert_suite(&suite).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidParams);
    };
    refused(|suite| suite.cases.push(suite.cases[0].clone()));
    refused(|suite| suite.cases[0].fixture = Some("../outside".to_string()));
    refused(|suite| suite.cases[0].fixture = Some(r"C:\absolute".to_string()));
    refused(|suite| suite.cases[0].expect.must_pass_tests = vec!["  ".to_string()]);
    refused(|suite| suite.cases[0].expect.must_touch = vec!["a/../../b".to_string()]);
    assert_eq!(company.suite("suite-1").unwrap(), None);
}
