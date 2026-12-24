use std::collections::BTreeMap;

use windagent_company_api::{
    CompanySummary, ConnectorAccount, Department, EmployeeProfile, Goal, GoalState, Project,
    ProjectState,
};
use windagent_gateway_api::BudgetStatus;
use windagent_types::{EmployeeId, ErrorCode, Failure, GoalId, ProjectId, SafeU64};

use super::{Company, Known, Org};
use crate::error::{internal, invalid};
use crate::routines::Reach;
use crate::{demo, org, store};

impl Company {
    pub fn org(&self) -> Result<Org, Failure> {
        Ok(Org {
            departments: self.store.list_departments().map_err(internal)?,
            employees: self.store.list_employees().map_err(internal)?,
            goals: self.store.list_goals().map_err(internal)?,
            projects: self.store.list_projects(None).map_err(internal)?,
        })
    }

    /// The employees; an empty company gets the demo organisation first.
    pub fn staffed(&self) -> Result<Vec<EmployeeProfile>, Failure> {
        let stored = self.store.list_employees().map_err(internal)?;
        if !stored.is_empty() || !self.store.list_departments().map_err(internal)?.is_empty() {
            return Ok(stored);
        }
        for department in demo::demo_departments() {
            self.upsert_department(&department)?;
        }
        let employees = demo::demo_employees(self.clock.wall_ms());
        for employee in &employees {
            self.upsert_employee(employee, &Known::default())?;
        }
        Ok(employees)
    }

    /// Stores a goal of the owner and the project that starts with it.
    pub fn add_goal(&self, title: &str, statement: &str) -> Result<(GoalId, ProjectId), Failure> {
        let id = GoalId::new(format!("goal-{}", uuid::Uuid::new_v4()));
        let project_id = ProjectId::new(format!("project-{id}"));
        let now = self.now();
        self.store
            .insert_goal(&Goal {
                id: id.clone(),
                parent_id: None,
                title: title.to_string(),
                statement: statement.to_string(),
                done_criteria: vec![statement.to_string()],
                owner: "owner".to_string(),
                state: GoalState::Active,
                created_ms: now,
                updated_ms: now,
            })
            .map_err(internal)?;
        self.store
            .upsert_project(&Project {
                id: project_id.clone(),
                goal_id: id.clone(),
                name: title.to_string(),
                instructions_path: String::new(),
                state: ProjectState::Active,
            })
            .map_err(internal)?;
        Ok((id, project_id))
    }

    pub fn projects(&self, goal: Option<&GoalId>) -> Result<Vec<Project>, Failure> {
        self.store.list_projects(goal).map_err(internal)
    }

    pub fn upsert_project(&self, input: &Project) -> Result<Project, Failure> {
        if input.id.as_str().trim().is_empty() {
            return Err(invalid("project id must not be empty"));
        }
        if input.name.trim().is_empty() {
            return Err(invalid("project name must not be empty"));
        }
        let goal = self.store.get_goal(&input.goal_id).map_err(internal)?;
        if goal.is_none() {
            return Err(invalid(format!("unknown goal {}", input.goal_id)));
        }
        self.store.upsert_project(input).map_err(internal)?;
        Ok(input.clone())
    }

    /// Pauses every schedule of the company and cancels its runs, started or
    /// not. Answers how many runs were cancelled.
    pub fn pause(&self) -> Result<u64, Failure> {
        self.routines.stop(Reach::Everyone)
    }

    /// The stored row carries the path worked out from its parents.
    pub fn upsert_department(&self, input: &Department) -> Result<Department, Failure> {
        let departments = self.store.list_departments().map_err(internal)?;
        let department = org::validated_department(input, &departments).map_err(invalid)?;
        self.store
            .upsert_department(&department)
            .map_err(internal)?;
        Ok(department)
    }

    pub fn upsert_employee(
        &self,
        input: &EmployeeProfile,
        known: &Known,
    ) -> Result<EmployeeProfile, Failure> {
        let departments = self.store.list_departments().map_err(internal)?;
        let employees = self.store.list_employees().map_err(internal)?;
        org::validate_employee(
            input,
            &departments,
            &employees,
            &known.skills,
            &known.mcp_servers,
            &known.acp_agents,
        )
        .map_err(invalid)?;
        let connectors = self.connectors()?;
        let connector_ids: Vec<String> = connectors.into_iter().map(|a| a.id).collect();
        org::validate_connector_refs(input, &connector_ids).map_err(invalid)?;
        self.store.upsert_employee(input).map_err(internal)?;
        Ok(input.clone())
    }

    pub fn employee(&self, id: &EmployeeId) -> Result<Option<EmployeeProfile>, Failure> {
        self.store.get_employee(id).map_err(internal)
    }

    /// Switching an employee off pauses their schedules and cancels their
    /// queued runs. Switched on again, the schedules stay paused until the
    /// owner starts them.
    pub fn set_employee_enabled(
        &self,
        id: &EmployeeId,
        enabled: bool,
    ) -> Result<EmployeeProfile, Failure> {
        let mut employee = self
            .employee(id)?
            .ok_or_else(|| Failure::from(ErrorCode::NotFound))?;
        self.store
            .set_employee_enabled(id, enabled, self.clock.wall_ms())
            .map_err(internal)?;
        employee.enabled = enabled;
        employee.updated_ms = self.now();
        if !enabled {
            self.routines.stop(Reach::Employee(id))?;
        }
        Ok(employee)
    }

    pub fn upsert_connector(&self, input: &ConnectorAccount) -> Result<ConnectorAccount, Failure> {
        org::validate_connector_account(input).map_err(invalid)?;
        if let Some(owner) = &input.owner_employee
            && self.employee(owner)?.is_none()
        {
            return Err(invalid(format!("unknown owner employee {owner}")));
        }
        self.store.upsert_connector(input).map_err(internal)?;
        Ok(input.clone())
    }

    pub fn connectors(&self) -> Result<Vec<ConnectorAccount>, Failure> {
        self.store.list_connectors().map_err(internal)
    }

    /// `budgets` comes from the model gateway, which keeps the spending.
    pub fn summary(&self, budgets: Vec<BudgetStatus>) -> Result<CompanySummary, Failure> {
        let counts = |counts: BTreeMap<String, u64>| {
            counts
                .into_iter()
                .map(|(state, count)| (state, SafeU64::saturating(count)))
                .collect()
        };
        let (total, enabled) = self.store.count_employees().map_err(internal)?;
        let tasks = self
            .store
            .with_conn(store::tasks::count_current_by_state)
            .map_err(internal)?;
        Ok(CompanySummary {
            tasks_by_state: counts(tasks),
            runs_by_state: counts(self.routines.runs_by_state()?),
            employees_total: SafeU64::saturating(total),
            employees_enabled: SafeU64::saturating(enabled),
            budgets,
        })
    }

    pub(super) fn now(&self) -> SafeU64 {
        SafeU64::saturating(u64::try_from(self.clock.wall_ms()).unwrap_or(0))
    }
}
