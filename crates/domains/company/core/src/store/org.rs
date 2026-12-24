//! Departments, employees, goals, projects and connector accounts.

use windagent_company_api::{
    ConnectorAccount, Department, EmployeeProfile, Goal, GoalState, Project,
};
use windagent_db::rusqlite::{self, Connection, OptionalExtension, params};
use windagent_types::{DepartmentId, EmployeeId, GoalId, ProjectId, SafeU64};

use super::{CompanyStore, json};
use windagent_db::{DbResult, enum_text, parse_enum, parse_json, to_i64, to_u64};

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
CREATE TABLE IF NOT EXISTS company_connectors (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    kind TEXT NOT NULL,
    credential_target TEXT NOT NULL,
    owner_employee TEXT,
    enabled INTEGER NOT NULL
);
";

const DEPARTMENT_COLUMNS: &str = "id, name, parent_id, path, enabled";
const EMPLOYEE_COLUMNS: &str = "id, name, title, department_id, reports_to, role_template, \
    harness, model_policy, skills, mcp_servers, acp_agents, connector_accounts, execution, vm, \
    max_parallel_runs, autonomy, enabled, created_ms, updated_ms";
const GOAL_COLUMNS: &str = "id, parent_id, title, statement, done_criteria, owner, state, \
    created_ms, updated_ms";
const PROJECT_COLUMNS: &str = "id, goal_id, name, instructions_path, state, created_ms, updated_ms";
const CONNECTOR_COLUMNS: &str = "id, label, kind, credential_target, owner_employee, enabled";

pub(crate) fn ensure_schema(conn: &Connection) -> DbResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

fn department_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Department> {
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
        harness: parse_json(&row.get::<_, String>("harness")?)?,
        model_policy: parse_json(&row.get::<_, String>("model_policy")?)?,
        skills: parse_json(&row.get::<_, String>("skills")?)?,
        mcp_servers: parse_json(&row.get::<_, String>("mcp_servers")?)?,
        acp_agents: parse_json(&row.get::<_, String>("acp_agents")?)?,
        connector_accounts: parse_json(&row.get::<_, String>("connector_accounts")?)?,
        execution: parse_enum(&row.get::<_, String>("execution")?)?,
        vm: match row.get::<_, Option<String>>("vm")? {
            Some(text) => Some(parse_json(&text)?),
            None => None,
        },
        max_parallel_runs: SafeU64::saturating(to_u64(row.get::<_, i64>("max_parallel_runs")?)),
        autonomy: parse_enum(&row.get::<_, String>("autonomy")?)?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        created_ms: SafeU64::saturating(to_u64(row.get::<_, i64>("created_ms")?)),
        updated_ms: SafeU64::saturating(to_u64(row.get::<_, i64>("updated_ms")?)),
    })
}

pub(crate) fn goal_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Goal> {
    Ok(Goal {
        id: GoalId::new(row.get::<_, String>("id")?),
        parent_id: row.get::<_, Option<String>>("parent_id")?.map(GoalId::new),
        title: row.get("title")?,
        statement: row.get("statement")?,
        done_criteria: parse_json(&row.get::<_, String>("done_criteria")?)?,
        owner: row.get("owner")?,
        state: parse_enum(&row.get::<_, String>("state")?)?,
        created_ms: SafeU64::saturating(to_u64(row.get::<_, i64>("created_ms")?)),
        updated_ms: SafeU64::saturating(to_u64(row.get::<_, i64>("updated_ms")?)),
    })
}

pub(crate) fn project_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId::new(row.get::<_, String>("id")?),
        goal_id: GoalId::new(row.get::<_, String>("goal_id")?),
        name: row.get("name")?,
        instructions_path: row.get("instructions_path")?,
        state: parse_enum(&row.get::<_, String>("state")?)?,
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

pub(crate) fn write_department(conn: &Connection, dept: &Department, upsert: bool) -> DbResult<()> {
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

pub(crate) fn write_employee(
    conn: &Connection,
    employee: &EmployeeProfile,
    upsert: bool,
) -> DbResult<()> {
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
            json(&employee.harness),
            json(&employee.model_policy),
            json(&employee.skills),
            json(&employee.mcp_servers),
            json(&employee.acp_agents),
            json(&employee.connector_accounts),
            enum_text(&employee.execution)?,
            employee.vm.as_ref().map(json),
            to_i64(employee.max_parallel_runs.get()),
            enum_text(&employee.autonomy)?,
            i64::from(employee.enabled),
            to_i64(employee.created_ms.get()),
            to_i64(employee.updated_ms.get()),
        ],
    )?;
    Ok(())
}

pub(crate) fn write_connector(
    conn: &Connection,
    account: &ConnectorAccount,
    upsert: bool,
) -> DbResult<()> {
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

impl CompanyStore {
    pub fn upsert_department(&self, dept: &Department) -> DbResult<()> {
        let conn = self.lock()?;
        write_department(&conn, dept, true)
    }

    pub fn get_department(&self, id: &DepartmentId) -> DbResult<Option<Department>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {DEPARTMENT_COLUMNS} FROM company_departments WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], department_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_departments(&self) -> DbResult<Vec<Department>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {DEPARTMENT_COLUMNS} FROM company_departments ORDER BY path, id"
        ))?;
        let rows = stmt.query_map([], department_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn upsert_employee(&self, employee: &EmployeeProfile) -> DbResult<()> {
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
    ) -> DbResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_employees SET enabled=?2, updated_ms=?3 WHERE id=?1",
            params![id.as_str(), i64::from(enabled), updated_ms],
        )? == 1)
    }

    pub fn get_employee(&self, id: &EmployeeId) -> DbResult<Option<EmployeeProfile>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {EMPLOYEE_COLUMNS} FROM company_employees WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], employee_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_employees(&self) -> DbResult<Vec<EmployeeProfile>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {EMPLOYEE_COLUMNS} FROM company_employees ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map([], employee_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn upsert_connector(&self, account: &ConnectorAccount) -> DbResult<()> {
        let conn = self.lock()?;
        write_connector(&conn, account, true)
    }

    pub fn get_connector(&self, id: &str) -> DbResult<Option<ConnectorAccount>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {CONNECTOR_COLUMNS} FROM company_connectors WHERE id=?1"
        ))?;
        stmt.query_row(params![id], connector_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_connectors(&self) -> DbResult<Vec<ConnectorAccount>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {CONNECTOR_COLUMNS} FROM company_connectors ORDER BY id"
        ))?;
        let rows = stmt.query_map([], connector_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn count_employees(&self) -> DbResult<(u64, u64)> {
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

    pub fn insert_goal(&self, goal: &Goal) -> DbResult<()> {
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
                json(&goal.done_criteria),
                goal.owner.as_str(),
                enum_text(&goal.state)?,
                to_i64(goal.created_ms.get()),
                to_i64(goal.updated_ms.get()),
            ],
        )?;
        Ok(())
    }

    pub fn get_goal(&self, id: &GoalId) -> DbResult<Option<Goal>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {GOAL_COLUMNS} FROM company_goals WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], goal_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_goals(&self) -> DbResult<Vec<Goal>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {GOAL_COLUMNS} FROM company_goals ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map([], goal_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn set_goal_state(&self, id: &GoalId, state: GoalState) -> DbResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE company_goals SET state=?2 WHERE id=?1",
            params![id.as_str(), enum_text(&state)?],
        )? == 1)
    }

    /// Upserts one project. The wire `Project` DTO carries no
    /// timestamps, so `created_ms`/`updated_ms` columns stay 0 and are
    /// preserved across updates.
    pub fn upsert_project(&self, project: &Project) -> DbResult<()> {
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

    pub fn get_project(&self, id: &ProjectId) -> DbResult<Option<Project>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM company_projects WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], project_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_projects(&self, goal_id: Option<&GoalId>) -> DbResult<Vec<Project>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM company_projects \
             WHERE (?1 IS NULL OR goal_id=?1) ORDER BY created_ms, id"
        ))?;
        let rows = stmt.query_map(params![goal_id.map(GoalId::as_str)], project_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }
}
