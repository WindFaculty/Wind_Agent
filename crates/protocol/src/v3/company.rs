//! Company tier: departments, employee profiles, goals and company tasks
//! with checkout/review. Phase 1 registers the protocol surface only; the
//! store and handlers land in later sub-steps.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
pub use windagent_company_api::{
    AutonomyLevel, CompanySummary, CompanyTask, ConnectorAccount, Department, EmployeeDocKind,
    EmployeeHarness, EmployeeProfile, EvalCase, EvalExpectation, EvalResult, EvalRun, EvalSuite,
    Goal, GoalState, ModelPolicy, Project, ProjectState, ReviewVerdict, ReviewedCriterion,
    TaskCheckout, TaskKind, TaskReview, TaskState, TeamInfo,
};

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

pub use windagent_types::{CompanyTaskId, DepartmentId, EmployeeId, GoalId, ProjectId};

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

    use std::collections::BTreeMap;

    use crate::v3::*;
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
