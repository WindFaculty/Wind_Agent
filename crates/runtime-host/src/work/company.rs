//! Company tier: departments, employees, goals, projects, tasks, approvals and
//! connector accounts.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use windagent_company_api::{
    CompanyTask, ConnectorAccount, Department, EmployeeProfile, Goal, GoalState, Project,
    TaskCheckout, TaskReview, TaskState,
};
use windagent_run_api::ApprovalEntry;
use windagent_types::{
    ChangeSetId, CompanyTaskId, DepartmentId, EmployeeId, GoalId, ModelRef, ProjectId, RunId,
    RunState, ScheduleId, SessionId, WorkspaceId,
};

use super::*;

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS company_departments (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    parent_id TEXT,
    path TEXT NOT NULL,
    enabled INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS company_employees (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    title TEXT NOT NULL,
    department_id TEXT NOT NULL,
    reports_to TEXT,
    role_template TEXT NOT NULL,
    harness TEXT NOT NULL,
    model_policy TEXT NOT NULL,
    skills TEXT NOT NULL,
    mcp_servers TEXT NOT NULL,
    acp_agents TEXT NOT NULL,
    connector_accounts TEXT NOT NULL,
    execution TEXT NOT NULL,
    vm TEXT,
    max_parallel_runs INTEGER NOT NULL,
    autonomy TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS company_employees_department ON company_employees(department_id);
CREATE TABLE IF NOT EXISTS company_goals (
    id TEXT PRIMARY KEY,
    parent_id TEXT,
    title TEXT NOT NULL,
    statement TEXT NOT NULL,
    done_criteria TEXT NOT NULL,
    owner TEXT NOT NULL,
    state TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS company_goals_state ON company_goals(state);
CREATE TABLE IF NOT EXISTS company_tasks (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    goal_id TEXT NOT NULL,
    parent_id TEXT,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    brief TEXT NOT NULL,
    acceptance TEXT NOT NULL,
    assignee TEXT,
    department_id TEXT,
    state TEXT NOT NULL,
    depends_on TEXT NOT NULL,
    checkout_run_id TEXT,
    checkout_employee_id TEXT,
    checkout_claim_token TEXT,
    checkout_lease_expires_at_ms INTEGER,
    review_of TEXT,
    worktree_id TEXT,
    changeset_id TEXT,
    review TEXT,
    resolved_model TEXT,
    attempt INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS company_tasks_goal_state ON company_tasks(goal_id, state);
CREATE INDEX IF NOT EXISTS company_tasks_state ON company_tasks(state);
CREATE INDEX IF NOT EXISTS company_tasks_checkout_token ON company_tasks(checkout_claim_token);
CREATE INDEX IF NOT EXISTS company_tasks_checkout_run ON company_tasks(checkout_run_id);
CREATE TABLE IF NOT EXISTS company_projects (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL,
    name TEXT NOT NULL,
    instructions_path TEXT NOT NULL,
    state TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS company_projects_goal ON company_projects(goal_id);
CREATE TABLE IF NOT EXISTS company_task_deps (
    task_id TEXT NOT NULL,
    depends_on_id TEXT NOT NULL,
    PRIMARY KEY (task_id, depends_on_id)
);
CREATE INDEX IF NOT EXISTS company_task_deps_depends_on ON company_task_deps(depends_on_id);
CREATE TABLE IF NOT EXISTS company_approvals (
    action_key TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    session_id TEXT,
    schedule_id TEXT,
    category TEXT NOT NULL,
    reason TEXT NOT NULL,
    details TEXT NOT NULL,
    task_id TEXT,
    review_of TEXT,
    requested_by TEXT,
    since_at_ms INTEGER NOT NULL,
    workspace_id TEXT
);
CREATE INDEX IF NOT EXISTS company_approvals_since ON company_approvals(since_at_ms);
CREATE TABLE IF NOT EXISTS company_connectors (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    kind TEXT NOT NULL,
    credential_target TEXT NOT NULL,
    owner_employee TEXT,
    enabled INTEGER NOT NULL
);
";

pub(super) const DEPARTMENT_COLUMNS: &str = "id, name, parent_id, path, enabled";
pub(super) const EMPLOYEE_COLUMNS: &str = "id, name, title, department_id, reports_to, role_template, \
    harness, model_policy, skills, mcp_servers, acp_agents, connector_accounts, execution, vm, \
    max_parallel_runs, autonomy, enabled, created_ms, updated_ms";
pub(crate) const GOAL_COLUMNS: &str = "id, parent_id, title, statement, done_criteria, owner, state, \
    created_ms, updated_ms";
pub(crate) const COMPANY_TASK_COLUMNS: &str = "id, project_id, goal_id, parent_id, kind, title, brief, \
    acceptance, assignee, department_id, state, depends_on, checkout_run_id, \
    checkout_employee_id, checkout_claim_token, checkout_lease_expires_at_ms, review_of, \
    worktree_id, changeset_id, review, attempt, created_ms, updated_ms";
pub(crate) const PROJECT_COLUMNS: &str =
    "id, goal_id, name, instructions_path, state, created_ms, updated_ms";
pub(super) const CONNECTOR_COLUMNS: &str =
    "id, label, kind, credential_target, owner_employee, enabled";

pub(super) fn ensure_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    super::ensure_columns(
        conn,
        "company_tasks",
        &[("resolved_model", "resolved_model TEXT")],
    )?;
    super::ensure_columns(
        conn,
        "company_approvals",
        &[("workspace_id", "workspace_id TEXT")],
    )
}

/// Outcome of an atomic review finalize transition (requeue or escalation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalizeReviewOutcome {
    Applied,
    /// The review task was no longer owned by the claim token.
    ReviewNotOwned,
    /// The work task was not waiting in review (requeue rolled back).
    WorkNotReview,
}

pub(crate) fn department_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Department> {
    Ok(Department {
        id: DepartmentId::new(row.get::<_, String>("id")?),
        name: row.get("name")?,
        parent_id: row
            .get::<_, Option<String>>("parent_id")?
            .map(DepartmentId::new),
        path: row.get("path")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
    })
}

pub(crate) fn employee_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EmployeeProfile> {
    Ok(EmployeeProfile {
        id: EmployeeId::new(row.get::<_, String>("id")?),
        name: row.get("name")?,
        title: row.get("title")?,
        department_id: DepartmentId::new(row.get::<_, String>("department_id")?),
        reports_to: row
            .get::<_, Option<String>>("reports_to")?
            .map(EmployeeId::new),
        role_template: row.get("role_template")?,
        harness: parse_company_json(&row.get::<_, String>("harness")?)?,
        model_policy: parse_company_json(&row.get::<_, String>("model_policy")?)?,
        skills: parse_company_json(&row.get::<_, String>("skills")?)?,
        mcp_servers: parse_company_json(&row.get::<_, String>("mcp_servers")?)?,
        acp_agents: parse_company_json(&row.get::<_, String>("acp_agents")?)?,
        connector_accounts: parse_company_json(&row.get::<_, String>("connector_accounts")?)?,
        execution: parse_company_enum(&row.get::<_, String>("execution")?)?,
        vm: match row.get::<_, Option<String>>("vm")? {
            Some(text) => Some(parse_company_json(&text)?),
            None => None,
        },
        max_parallel_runs: num(to_u64(row.get::<_, i64>("max_parallel_runs")?)),
        autonomy: parse_company_enum(&row.get::<_, String>("autonomy")?)?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
        updated_ms: num(to_u64(row.get::<_, i64>("updated_ms")?)),
    })
}

pub(crate) fn goal_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Goal> {
    Ok(Goal {
        id: GoalId::new(row.get::<_, String>("id")?),
        parent_id: row.get::<_, Option<String>>("parent_id")?.map(GoalId::new),
        title: row.get("title")?,
        statement: row.get("statement")?,
        done_criteria: parse_company_json(&row.get::<_, String>("done_criteria")?)?,
        owner: row.get("owner")?,
        state: parse_company_enum(&row.get::<_, String>("state")?)?,
        created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
        updated_ms: num(to_u64(row.get::<_, i64>("updated_ms")?)),
    })
}

pub(crate) fn project_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId::new(row.get::<_, String>("id")?),
        goal_id: GoalId::new(row.get::<_, String>("goal_id")?),
        name: row.get("name")?,
        instructions_path: row.get("instructions_path")?,
        state: parse_company_enum(&row.get::<_, String>("state")?)?,
    })
}

pub(crate) fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CompanyTask> {
    let checkout_run: Option<String> = row.get("checkout_run_id")?;
    let checkout_employee: Option<String> = row.get("checkout_employee_id")?;
    let checkout_token: Option<String> = row.get("checkout_claim_token")?;
    let checkout = match (checkout_run, checkout_employee, checkout_token) {
        (Some(run_id), Some(employee_id), Some(claim_token)) => Some(TaskCheckout {
            run_id: RunId::new(run_id),
            employee_id: EmployeeId::new(employee_id),
            claim_token,
            lease_expires_at_ms: num(to_u64(
                row.get::<_, Option<i64>>("checkout_lease_expires_at_ms")?
                    .unwrap_or(0),
            )),
        }),
        _ => None,
    };
    Ok(CompanyTask {
        id: CompanyTaskId::new(row.get::<_, String>("id")?),
        project_id: row
            .get::<_, Option<String>>("project_id")?
            .map(ProjectId::new),
        goal_id: GoalId::new(row.get::<_, String>("goal_id")?),
        parent_id: row
            .get::<_, Option<String>>("parent_id")?
            .map(CompanyTaskId::new),
        kind: parse_company_enum(&row.get::<_, String>("kind")?)?,
        title: row.get("title")?,
        brief: row.get("brief")?,
        acceptance: parse_company_json(&row.get::<_, String>("acceptance")?)?,
        assignee: row
            .get::<_, Option<String>>("assignee")?
            .map(EmployeeId::new),
        department_id: row
            .get::<_, Option<String>>("department_id")?
            .map(DepartmentId::new),
        state: parse_company_enum(&row.get::<_, String>("state")?)?,
        depends_on: parse_company_json(&row.get::<_, String>("depends_on")?)?,
        checkout,
        review_of: row
            .get::<_, Option<String>>("review_of")?
            .map(CompanyTaskId::new),
        worktree_id: row.get("worktree_id")?,
        changeset_id: row
            .get::<_, Option<String>>("changeset_id")?
            .map(ChangeSetId::new),
        review: match row.get::<_, Option<String>>("review")? {
            Some(text) => Some(parse_company_json(&text)?),
            None => None,
        },
        attempt: num(to_u64(row.get::<_, i64>("attempt")?)),
        created_ms: num(to_u64(row.get::<_, i64>("created_ms")?)),
        updated_ms: num(to_u64(row.get::<_, i64>("updated_ms")?)),
    })
}

pub(super) fn connector_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConnectorAccount> {
    Ok(ConnectorAccount {
        id: row.get("id")?,
        label: row.get("label")?,
        kind: row.get("kind")?,
        credential_target: row.get("credential_target")?,
        owner_employee: row
            .get::<_, Option<String>>("owner_employee")?
            .map(EmployeeId::new),
        enabled: row.get::<_, i64>("enabled")? != 0,
    })
}

pub(super) fn write_department(
    conn: &Connection,
    dept: &Department,
    upsert: bool,
) -> StoreResult<()> {
    let sql = if upsert {
        "INSERT INTO company_departments (id, name, parent_id, path, enabled) \
         VALUES (?1,?2,?3,?4,?5) \
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, \
         parent_id=excluded.parent_id, path=excluded.path, enabled=excluded.enabled"
    } else {
        "INSERT INTO company_departments (id, name, parent_id, path, enabled) \
         VALUES (?1,?2,?3,?4,?5)"
    };
    conn.execute(
        sql,
        params![
            dept.id.as_str(),
            dept.name.as_str(),
            dept.parent_id.as_ref().map(DepartmentId::as_str),
            dept.path.as_str(),
            i64::from(dept.enabled),
        ],
    )?;
    Ok(())
}

pub(super) fn write_employee(
    conn: &Connection,
    employee: &EmployeeProfile,
    upsert: bool,
) -> StoreResult<()> {
    let conflict = if upsert {
        " ON CONFLICT(id) DO UPDATE SET name=excluded.name, title=excluded.title, \
         department_id=excluded.department_id, reports_to=excluded.reports_to, \
         role_template=excluded.role_template, harness=excluded.harness, \
         model_policy=excluded.model_policy, skills=excluded.skills, \
         mcp_servers=excluded.mcp_servers, acp_agents=excluded.acp_agents, \
         connector_accounts=excluded.connector_accounts, execution=excluded.execution, \
         vm=excluded.vm, max_parallel_runs=excluded.max_parallel_runs, \
         autonomy=excluded.autonomy, enabled=excluded.enabled, \
         created_ms=excluded.created_ms, updated_ms=excluded.updated_ms"
    } else {
        ""
    };
    let sql = format!(
        "INSERT INTO company_employees ({EMPLOYEE_COLUMNS}) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19){conflict}"
    );
    conn.execute(
        &sql,
        params![
            employee.id.as_str(),
            employee.name.as_str(),
            employee.title.as_str(),
            employee.department_id.as_str(),
            employee.reports_to.as_ref().map(EmployeeId::as_str),
            employee.role_template.as_str(),
            json_text(&employee.harness),
            json_text(&employee.model_policy),
            json_text(&employee.skills),
            json_text(&employee.mcp_servers),
            json_text(&employee.acp_agents),
            json_text(&employee.connector_accounts),
            enum_text(&employee.execution)?,
            employee.vm.as_ref().map(json_text),
            to_i64(employee.max_parallel_runs.get()),
            enum_text(&employee.autonomy)?,
            i64::from(employee.enabled),
            to_i64(employee.created_ms.get()),
            to_i64(employee.updated_ms.get()),
        ],
    )?;
    Ok(())
}

pub(super) fn write_connector(
    conn: &Connection,
    account: &ConnectorAccount,
    upsert: bool,
) -> StoreResult<()> {
    let sql = if upsert {
        "INSERT INTO company_connectors \
         (id, label, kind, credential_target, owner_employee, enabled) \
         VALUES (?1,?2,?3,?4,?5,?6) \
         ON CONFLICT(id) DO UPDATE SET label=excluded.label, kind=excluded.kind, \
         credential_target=excluded.credential_target, \
         owner_employee=excluded.owner_employee, enabled=excluded.enabled"
    } else {
        "INSERT INTO company_connectors \
         (id, label, kind, credential_target, owner_employee, enabled) \
         VALUES (?1,?2,?3,?4,?5,?6)"
    };
    conn.execute(
        sql,
        params![
            account.id.as_str(),
            account.label.as_str(),
            account.kind.as_str(),
            account.credential_target.as_str(),
            account.owner_employee.as_ref().map(EmployeeId::as_str),
            i64::from(account.enabled),
        ],
    )?;
    Ok(())
}

fn approval_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalEntry> {
    let category_text: String = row.get("category")?;
    Ok(ApprovalEntry {
        action_key: row.get("action_key")?,
        run_id: RunId::new(row.get::<_, String>("run_id")?),
        session_id: row
            .get::<_, Option<String>>("session_id")?
            .map(SessionId::new),
        schedule_id: row
            .get::<_, Option<String>>("schedule_id")?
            .map(ScheduleId::new),
        category: parse_company_enum(&category_text)?,
        reason: row.get("reason")?,
        details: row.get("details")?,
        dispatch_id: None,
        task_id: row
            .get::<_, Option<String>>("task_id")?
            .map(CompanyTaskId::new),
        review_of: row
            .get::<_, Option<String>>("review_of")?
            .map(CompanyTaskId::new),
        requested_by: row
            .get::<_, Option<String>>("requested_by")?
            .map(EmployeeId::new),
        since_at_ms: num(to_u64(row.get::<_, i64>("since_at_ms")?)),
    })
}

impl WorkStore {
    pub fn upsert_department(&self, dept: &Department) -> StoreResult<()> {
        let conn = self.lock()?;
        write_department(&conn, dept, true)
    }

    pub fn get_department(&self, id: &DepartmentId) -> StoreResult<Option<Department>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {DEPARTMENT_COLUMNS} FROM company_departments WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], department_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_departments(&self) -> StoreResult<Vec<Department>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {DEPARTMENT_COLUMNS} FROM company_departments ORDER BY path, id"
        ))?;
        let rows = stmt.query_map([], department_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn upsert_employee(&self, employee: &EmployeeProfile) -> StoreResult<()> {
        let conn = self.lock()?;
        write_employee(&conn, employee, true)
    }

    /// Toggles only `enabled` (+ `updated_ms`); the rest of the profile
    /// row is left untouched.
    pub fn set_employee_enabled(
        &self,
        id: &EmployeeId,
        enabled: bool,
        updated_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_employees SET enabled=?2, updated_ms=?3 WHERE id=?1",
            params![id.as_str(), i64::from(enabled), updated_ms],
        )? == 1)
    }

    pub fn get_employee(&self, id: &EmployeeId) -> StoreResult<Option<EmployeeProfile>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {EMPLOYEE_COLUMNS} FROM company_employees WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], employee_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_employees(&self) -> StoreResult<Vec<EmployeeProfile>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {EMPLOYEE_COLUMNS} FROM company_employees ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map([], employee_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn upsert_connector(&self, account: &ConnectorAccount) -> StoreResult<()> {
        let conn = self.lock()?;
        write_connector(&conn, account, true)
    }

    pub fn get_connector(&self, id: &str) -> StoreResult<Option<ConnectorAccount>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {CONNECTOR_COLUMNS} FROM company_connectors WHERE id=?1"
        ))?;
        stmt.query_row(params![id], connector_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_connectors(&self) -> StoreResult<Vec<ConnectorAccount>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {CONNECTOR_COLUMNS} FROM company_connectors ORDER BY id"
        ))?;
        let rows = stmt.query_map([], connector_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn count_tasks_by_state(&self) -> StoreResult<std::collections::BTreeMap<String, u64>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT state, COUNT(*) FROM company_tasks GROUP BY state ORDER BY state")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = std::collections::BTreeMap::new();
        for row in rows {
            let (state_text, count) = row?;
            if serde_json::from_str::<TaskState>(&format!("\"{state_text}\"")).is_ok() {
                counts.insert(state_text, to_u64(count));
            }
        }
        Ok(counts)
    }

    pub fn count_company_runs_by_state(
        &self,
    ) -> StoreResult<std::collections::BTreeMap<String, u64>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT state, COUNT(*) FROM runs \
             WHERE schedule_id IN ( \
                 SELECT id FROM schedules \
                 WHERE employee_id IS NOT NULL OR prompt LIKE 'COMPANY_EMPLOYEE:%' \
             ) OR prompt LIKE 'COMPANY_EMPLOYEE:%' \
             GROUP BY state ORDER BY state",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = std::collections::BTreeMap::new();
        for row in rows {
            let (state_text, count) = row?;
            if serde_json::from_str::<RunState>(&format!("\"{state_text}\"")).is_ok() {
                counts.insert(state_text, to_u64(count));
            }
        }
        Ok(counts)
    }

    pub fn count_employees(&self) -> StoreResult<(u64, u64)> {
        let conn = self.lock()?;
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM company_employees", [], |row| {
            row.get(0)
        })?;
        let enabled: i64 = conn.query_row(
            "SELECT COUNT(*) FROM company_employees WHERE enabled=1",
            [],
            |row| row.get(0),
        )?;
        Ok((to_u64(total), to_u64(enabled)))
    }

    pub fn insert_goal(&self, goal: &Goal) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            &format!(
                "INSERT INTO company_goals ({GOAL_COLUMNS}) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)"
            ),
            params![
                goal.id.as_str(),
                goal.parent_id.as_ref().map(GoalId::as_str),
                goal.title.as_str(),
                goal.statement.as_str(),
                json_text(&goal.done_criteria),
                goal.owner.as_str(),
                enum_text(&goal.state)?,
                to_i64(goal.created_ms.get()),
                to_i64(goal.updated_ms.get()),
            ],
        )?;
        Ok(())
    }

    pub fn get_goal(&self, id: &GoalId) -> StoreResult<Option<Goal>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {GOAL_COLUMNS} FROM company_goals WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], goal_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_goals(&self) -> StoreResult<Vec<Goal>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {GOAL_COLUMNS} FROM company_goals ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map([], goal_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn set_goal_state(&self, id: &GoalId, state: GoalState) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_goals SET state=?2 WHERE id=?1",
            params![id.as_str(), enum_text(&state)?],
        )? == 1)
    }

    /// Upserts one project. The wire `Project` DTO carries no
    /// timestamps, so `created_ms`/`updated_ms` columns stay 0 and are
    /// preserved across updates.
    pub fn upsert_project(&self, project: &Project) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            &format!(
                "INSERT INTO company_projects ({PROJECT_COLUMNS}) \
                 VALUES (?1,?2,?3,?4,?5,0,0) \
                 ON CONFLICT(id) DO UPDATE SET goal_id=excluded.goal_id, \
                 name=excluded.name, instructions_path=excluded.instructions_path, \
                 state=excluded.state"
            ),
            params![
                project.id.as_str(),
                project.goal_id.as_str(),
                project.name.as_str(),
                project.instructions_path.as_str(),
                enum_text(&project.state)?,
            ],
        )?;
        Ok(())
    }

    pub fn get_project(&self, id: &ProjectId) -> StoreResult<Option<Project>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM company_projects WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], project_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_projects(&self, goal_id: Option<&GoalId>) -> StoreResult<Vec<Project>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM company_projects \
             WHERE (?1 IS NULL OR goal_id=?1) ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map(params![goal_id.map(GoalId::as_str)], project_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn insert_task(&self, task: &CompanyTask) -> StoreResult<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            &format!(
                "INSERT INTO company_tasks ({COMPANY_TASK_COLUMNS}) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)"
            ),
            params![
                task.id.as_str(),
                task.project_id.as_ref().map(ProjectId::as_str),
                task.goal_id.as_str(),
                task.parent_id.as_ref().map(CompanyTaskId::as_str),
                enum_text(&task.kind)?,
                task.title.as_str(),
                task.brief.as_str(),
                json_text(&task.acceptance),
                task.assignee.as_ref().map(EmployeeId::as_str),
                task.department_id.as_ref().map(DepartmentId::as_str),
                enum_text(&task.state)?,
                json_text(&task.depends_on),
                task.checkout.as_ref().map(|c| c.run_id.as_str()),
                task.checkout.as_ref().map(|c| c.employee_id.as_str()),
                task.checkout
                    .as_ref()
                    .map(|c| c.claim_token.as_str()),
                task.checkout
                    .as_ref()
                    .map(|c| to_i64(c.lease_expires_at_ms.get())),
                task.review_of.as_ref().map(CompanyTaskId::as_str),
                task.worktree_id.as_deref(),
                task.changeset_id.as_ref().map(ChangeSetId::as_str),
                task.review.as_ref().map(json_text),
                to_i64(task.attempt.get()),
                to_i64(task.created_ms.get()),
                to_i64(task.updated_ms.get()),
            ],
        )?;
        // Normalized dep rows are the claim authority alongside the JSON
        // column (kept for round-trip; pre-P3 tasks have no join rows).
        for dependency in &task.depends_on {
            tx.execute(
                "INSERT OR IGNORE INTO company_task_deps (task_id, depends_on_id) \
                 VALUES (?1,?2)",
                params![task.id.as_str(), dependency.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_task(&self, id: &CompanyTaskId) -> StoreResult<Option<CompanyTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {COMPANY_TASK_COLUMNS} FROM company_tasks WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], task_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_tasks(
        &self,
        goal_id: Option<&GoalId>,
        state: Option<TaskState>,
    ) -> StoreResult<Vec<CompanyTask>> {
        let conn = self.lock()?;
        let state_text = state.map(|value| enum_text(&value)).transpose()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {COMPANY_TASK_COLUMNS} FROM company_tasks \
             WHERE (?1 IS NULL OR goal_id=?1) AND (?2 IS NULL OR state=?2) \
             ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map(
            params![goal_id.map(GoalId::as_str), state_text],
            task_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Atomic CAS claim in one IMMEDIATE transaction: exactly one caller
    /// wins. Claimable from `ready` or `backlog`; the effective deps are
    /// the union of the JSON `depends_on` list (checked in-transaction
    /// below, which also covers pre-P3 tasks with no join rows) and the
    /// `company_task_deps` join rows (checked by the guarded UPDATE).
    /// Every effective dependency must exist and be `done`
    /// (missing/unfinished dependencies refuse).
    pub fn claim_task(
        &self,
        task_id: &CompanyTaskId,
        employee: &EmployeeId,
        run_id: &RunId,
        claim_token: &str,
        lease_expires_at_ms: i64,
    ) -> StoreResult<bool> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT state, depends_on FROM company_tasks WHERE id=?1",
                params![task_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((state_text, depends_text)) = row else {
            return Ok(false);
        };
        let state: TaskState = parse_company_enum(&state_text)?;
        if !matches!(state, TaskState::Ready | TaskState::Backlog) {
            return Ok(false);
        }
        let depends_on: Vec<CompanyTaskId> = parse_company_json(&depends_text)?;
        for dependency in &depends_on {
            let dependency_state: Option<String> = tx
                .query_row(
                    "SELECT state FROM company_tasks WHERE id=?1",
                    params![dependency.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(dependency_state) = dependency_state else {
                return Ok(false);
            };
            let dependency_state: TaskState = parse_company_enum(&dependency_state)?;
            if dependency_state != TaskState::Done {
                return Ok(false);
            }
        }
        // Join predicate: no unfinished join dep, and no dangling join
        // row (the second clause also refuses a missing dep task, which
        // the first clause's JOIN alone would silently skip).
        let changed = tx.execute(
            "UPDATE company_tasks SET state='claimed', checkout_run_id=?2, \
             checkout_employee_id=?3, checkout_claim_token=?4, \
             checkout_lease_expires_at_ms=?5 \
             WHERE id=?1 AND state IN ('ready','backlog') \
             AND checkout_claim_token IS NULL \
             AND NOT EXISTS (SELECT 1 FROM company_tasks dep \
               JOIN company_task_deps d ON d.depends_on_id = dep.id \
               WHERE d.task_id = ?1 AND dep.state <> 'done') \
             AND NOT EXISTS (SELECT 1 FROM company_task_deps d \
               WHERE d.task_id = ?1 \
               AND NOT EXISTS (SELECT 1 FROM company_tasks dep \
                 WHERE dep.id = d.depends_on_id AND dep.state = 'done'))",
            params![
                task_id.as_str(),
                run_id.as_str(),
                employee.as_str(),
                claim_token,
                lease_expires_at_ms,
            ],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    /// Extends the task checkout lease, guarded by the claim token and
    /// the owned states (`claimed`/`in_progress`); any mismatch is a
    /// plain `false`, never a partial write.
    pub fn renew_task_lease(
        &self,
        task_id: &CompanyTaskId,
        claim_token: &str,
        new_expires_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET checkout_lease_expires_at_ms=?3 \
             WHERE id=?1 AND checkout_claim_token=?2 \
             AND state IN ('claimed','in_progress')",
            params![task_id.as_str(), claim_token, new_expires_ms],
        )? == 1)
    }

    /// Guarded settle: only when `claim_token` matches the stored checkout
    /// and the task is `claimed`/`in_progress`. `worktree_id`,
    /// `changeset_id` and `review` replace only when provided. Checkout
    /// is kept only when settling to `claimed`/`in_progress` (still
    /// owned); every other state clears it.
    #[allow(clippy::too_many_arguments)]
    pub fn settle_task(
        &self,
        task_id: &CompanyTaskId,
        claim_token: &str,
        new_state: TaskState,
        worktree_id: Option<&str>,
        changeset_id: Option<&str>,
        review: Option<&TaskReview>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        let keep_checkout = matches!(new_state, TaskState::Claimed | TaskState::InProgress);
        Ok(conn.execute(
            "UPDATE company_tasks SET state=?3, \
             worktree_id=COALESCE(?4, worktree_id), \
             changeset_id=COALESCE(?5, changeset_id), \
             review=COALESCE(?6, review), \
             checkout_run_id=CASE WHEN ?7 THEN checkout_run_id ELSE NULL END, \
             checkout_employee_id=CASE WHEN ?7 THEN checkout_employee_id ELSE NULL END, \
             checkout_claim_token=CASE WHEN ?7 THEN checkout_claim_token ELSE NULL END, \
             checkout_lease_expires_at_ms=CASE WHEN ?7 THEN checkout_lease_expires_at_ms ELSE NULL END \
             WHERE id=?1 AND checkout_claim_token=?2 \
             AND state IN ('claimed','in_progress')",
            params![
                task_id.as_str(),
                claim_token,
                enum_text(&new_state)?,
                worktree_id,
                changeset_id,
                review.map(json_text),
                keep_checkout,
            ],
        )? == 1)
    }

    /// Settles a task that is waiting in `review` (its checkout was
    /// cleared when it entered review, so `settle_task` cannot reach
    /// it). Guarded by `state='review'` alone: exactly one review task
    /// owns the decision at a time. `changeset_id`/`review` replace
    /// only when provided.
    pub fn settle_reviewed_task(
        &self,
        task_id: &CompanyTaskId,
        new_state: TaskState,
        changeset_id: Option<&str>,
        review: Option<&TaskReview>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET state=?2, \
             changeset_id=COALESCE(?3, changeset_id), \
             review=COALESCE(?4, review), \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND state='review'",
            params![
                task_id.as_str(),
                enum_text(&new_state)?,
                changeset_id,
                review.map(json_text),
            ],
        )? == 1)
    }

    /// Sends a task waiting in `review` back to `ready` for another work
    /// attempt: replaces the brief (reviewer notes appended by the
    /// caller), bumps `attempt` by one and clears any checkout.
    pub fn requeue_reviewed_task(&self, task_id: &CompanyTaskId, brief: &str) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET state='ready', brief=?2, attempt=attempt+1, \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND state='review'",
            params![task_id.as_str(), brief],
        )? == 1)
    }

    /// Atomically settles the claimed review task Done and requeues the
    /// parked work task to Ready with the reviewer-annotated brief. Either
    /// both rows change or neither does.
    pub fn settle_review_and_requeue(
        &self,
        review_task_id: &CompanyTaskId,
        claim_token: &str,
        review: &TaskReview,
        work_task_id: &CompanyTaskId,
        brief: &str,
    ) -> StoreResult<FinalizeReviewOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settled = tx.execute(
            "UPDATE company_tasks SET state='done', review=COALESCE(?3, review), \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND checkout_claim_token=?2 \
             AND state IN ('claimed','in_progress')",
            params![review_task_id.as_str(), claim_token, json_text(review)],
        )? == 1;
        if !settled {
            return Ok(FinalizeReviewOutcome::ReviewNotOwned);
        }
        let requeued = tx.execute(
            "UPDATE company_tasks SET state='ready', brief=?2, attempt=attempt+1, \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND state='review'",
            params![work_task_id.as_str(), brief],
        )? == 1;
        if !requeued {
            return Ok(FinalizeReviewOutcome::WorkNotReview);
        }
        tx.commit()?;
        Ok(FinalizeReviewOutcome::Applied)
    }

    /// Atomically settles the claimed review task Done and inserts the
    /// owner escalation approval row (one IMMEDIATE transaction).
    pub fn settle_review_and_insert_approval(
        &self,
        review_task_id: &CompanyTaskId,
        claim_token: &str,
        review: &TaskReview,
        entry: &ApprovalEntry,
        workspace_id: Option<&WorkspaceId>,
    ) -> StoreResult<FinalizeReviewOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settled = tx.execute(
            "UPDATE company_tasks SET state='done', review=COALESCE(?3, review), \
             checkout_run_id=NULL, checkout_employee_id=NULL, \
             checkout_claim_token=NULL, checkout_lease_expires_at_ms=NULL \
             WHERE id=?1 AND checkout_claim_token=?2 \
             AND state IN ('claimed','in_progress')",
            params![review_task_id.as_str(), claim_token, json_text(review)],
        )? == 1;
        if !settled {
            return Ok(FinalizeReviewOutcome::ReviewNotOwned);
        }
        tx.execute(
            "INSERT OR REPLACE INTO company_approvals \
             (action_key, run_id, session_id, schedule_id, category, reason, details, \
              task_id, review_of, requested_by, since_at_ms, workspace_id) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                entry.action_key.as_str(),
                entry.run_id.as_str(),
                entry.session_id.as_ref().map(SessionId::as_str),
                entry.schedule_id.as_ref().map(ScheduleId::as_str),
                enum_text(&entry.category)?,
                entry.reason.as_str(),
                entry.details.as_str(),
                entry.task_id.as_ref().map(CompanyTaskId::as_str),
                entry.review_of.as_ref().map(CompanyTaskId::as_str),
                entry.requested_by.as_ref().map(EmployeeId::as_str),
                to_i64(entry.since_at_ms.get()),
                workspace_id.map(WorkspaceId::as_str),
            ],
        )?;
        tx.commit()?;
        Ok(FinalizeReviewOutcome::Applied)
    }

    /// Stores the concrete model resolved for one work attempt (None clears
    /// any prior attempt's value).
    pub fn set_task_resolved_model(
        &self,
        task_id: &CompanyTaskId,
        model: Option<&ModelRef>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET resolved_model=?2 WHERE id=?1",
            params![task_id.as_str(), model.map(json_text)],
        )? == 1)
    }

    pub fn task_resolved_model(&self, task_id: &CompanyTaskId) -> StoreResult<Option<ModelRef>> {
        let conn = self.lock()?;
        let text: Option<Option<String>> = conn
            .query_row(
                "SELECT resolved_model FROM company_tasks WHERE id=?1",
                params![task_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        match text {
            Some(Some(text)) => Ok(Some(parse_company_json(&text)?)),
            _ => Ok(None),
        }
    }

    /// Guarded review recording for the claimed reviewer run: only when the
    /// review task is still owned by `(claim_token, reviewer)` and no verdict
    /// was recorded yet. A second submit matches zero rows.
    pub fn record_task_review(
        &self,
        task_id: &CompanyTaskId,
        claim_token: &str,
        reviewer: &EmployeeId,
        review: &TaskReview,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_tasks SET review=?4 \
             WHERE id=?1 AND state IN ('claimed','in_progress') \
             AND checkout_claim_token=?2 AND checkout_employee_id=?3 \
             AND review IS NULL",
            params![
                task_id.as_str(),
                claim_token,
                reviewer.as_str(),
                json_text(review),
            ],
        )? == 1)
    }

    /// Stores one owner-facing company approval entry (review escalation).
    pub fn insert_company_approval(
        &self,
        entry: &ApprovalEntry,
        workspace_id: Option<&WorkspaceId>,
    ) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR REPLACE INTO company_approvals \
             (action_key, run_id, session_id, schedule_id, category, reason, details, \
              task_id, review_of, requested_by, since_at_ms, workspace_id) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                entry.action_key.as_str(),
                entry.run_id.as_str(),
                entry.session_id.as_ref().map(SessionId::as_str),
                entry.schedule_id.as_ref().map(ScheduleId::as_str),
                enum_text(&entry.category)?,
                entry.reason.as_str(),
                entry.details.as_str(),
                entry.task_id.as_ref().map(CompanyTaskId::as_str),
                entry.review_of.as_ref().map(CompanyTaskId::as_str),
                entry.requested_by.as_ref().map(EmployeeId::as_str),
                to_i64(entry.since_at_ms.get()),
                workspace_id.map(WorkspaceId::as_str),
            ],
        )?;
        Ok(())
    }

    /// Lists company approvals; `workspace_id` filters out rows belonging to
    /// other workspaces. Legacy rows with NULL workspace_id are shown only
    /// when no filter is given.
    pub fn list_company_approvals(
        &self,
        workspace_id: Option<&WorkspaceId>,
    ) -> StoreResult<Vec<ApprovalEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT action_key, run_id, session_id, schedule_id, category, reason, details, \
             task_id, review_of, requested_by, since_at_ms \
             FROM company_approvals \
             WHERE (?1 IS NULL OR workspace_id=?1) \
             ORDER BY since_at_ms, action_key",
        )?;
        let rows = stmt.query_map(
            params![workspace_id.map(WorkspaceId::as_str)],
            approval_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_company_approval(&self, action_key: &str) -> StoreResult<Option<ApprovalEntry>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT action_key, run_id, session_id, schedule_id, category, reason, details, \
             task_id, review_of, requested_by, since_at_ms \
             FROM company_approvals WHERE action_key=?1",
            params![action_key],
            approval_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn delete_company_approval(&self, action_key: &str) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "DELETE FROM company_approvals WHERE action_key=?1",
            params![action_key],
        )? == 1)
    }

    /// Tasks in `claimed`/`in_progress` whose checkout run row is missing
    /// or no longer queued/running/needs_approval return to `ready` with
    /// checkout cleared and `attempt + 1`.
    pub fn reconcile_tasks(&self) -> StoreResult<u64> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE company_tasks SET state='ready', checkout_run_id=NULL, \
             checkout_employee_id=NULL, checkout_claim_token=NULL, \
             checkout_lease_expires_at_ms=NULL, attempt=attempt+1 \
             WHERE state IN ('claimed','in_progress') AND checkout_run_id IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM runs \
               WHERE runs.id=company_tasks.checkout_run_id \
               AND runs.state IN ('queued','running','needs_approval'))",
            [],
        )?;
        tx.commit()?;
        Ok(to_u64(i64::try_from(changed).unwrap_or(0)))
    }
}
