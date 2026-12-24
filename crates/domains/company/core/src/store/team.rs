//! Which teams were installed from the local catalog, and what they brought.

use super::org::{write_connector, write_department, write_employee};
use windagent_company_api::{ConnectorAccount, Department, EmployeeProfile};
use windagent_db::rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use windagent_types::{EmployeeId, ScheduleId};

use super::CompanyStore;
use windagent_db::DbResult;

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS catalog_teams (
    key TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    installed_ms INTEGER NOT NULL,
    uninstalled_ms INTEGER
);
CREATE TABLE IF NOT EXISTS catalog_members (
    team_key TEXT NOT NULL,
    employee_id TEXT NOT NULL,
    PRIMARY KEY (team_key, employee_id)
);
CREATE TABLE IF NOT EXISTS catalog_schedules (
    team_key TEXT NOT NULL,
    schedule_id TEXT NOT NULL,
    PRIMARY KEY (team_key, schedule_id)
);
";

pub(crate) fn ensure_schema(conn: &Connection) -> DbResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogTeamRow {
    pub key: String,
    pub version: String,
    pub installed_ms: i64,
    pub uninstalled_ms: Option<i64>,
}

/// Everything one team brings, stored in one transaction. Its schedules are
/// rows of the schedule domain: only their ids are kept here.
#[derive(Debug, Clone, Default)]
pub struct TeamRows {
    pub departments: Vec<Department>,
    pub employees: Vec<EmployeeProfile>,
    pub connectors: Vec<ConnectorAccount>,
    pub schedules: Vec<ScheduleId>,
}

impl CompanyStore {
    pub fn install_catalog(
        &self,
        team_key: &str,
        version: &str,
        installed_ms: i64,
        rows: &TeamRows,
        insert_schedules: impl FnOnce(&Connection) -> DbResult<()>,
    ) -> DbResult<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for department in &rows.departments {
            write_department(&tx, department, false)?;
        }
        for employee in &rows.employees {
            write_employee(&tx, employee, false)?;
        }
        for account in &rows.connectors {
            write_connector(&tx, account, false)?;
        }
        insert_schedules(&tx)?;
        tx.execute(
            "INSERT INTO catalog_teams (key, version, installed_ms, uninstalled_ms) \
             VALUES (?1,?2,?3,NULL) \
             ON CONFLICT(key) DO UPDATE SET version=excluded.version, \
             installed_ms=excluded.installed_ms, uninstalled_ms=NULL",
            params![team_key, version, installed_ms],
        )?;
        tx.execute(
            "DELETE FROM catalog_members WHERE team_key=?1",
            params![team_key],
        )?;
        for employee in &rows.employees {
            tx.execute(
                "INSERT OR IGNORE INTO catalog_members (team_key, employee_id) VALUES (?1,?2)",
                params![team_key, employee.id.as_str()],
            )?;
        }
        tx.execute(
            "DELETE FROM catalog_schedules WHERE team_key=?1",
            params![team_key],
        )?;
        for schedule in &rows.schedules {
            tx.execute(
                "INSERT OR IGNORE INTO catalog_schedules (team_key, schedule_id) VALUES (?1,?2)",
                params![team_key, schedule.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_catalog_team(&self, key: &str) -> DbResult<Option<CatalogTeamRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT key, version, installed_ms, uninstalled_ms FROM catalog_teams WHERE key=?1",
        )?;
        stmt.query_row(params![key], |row| {
            Ok(CatalogTeamRow {
                key: row.get(0)?,
                version: row.get(1)?,
                installed_ms: row.get(2)?,
                uninstalled_ms: row.get(3)?,
            })
        })
        .optional()
        .map_err(Into::into)
    }

    pub fn catalog_members(&self, key: &str) -> DbResult<Vec<EmployeeId>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT employee_id FROM catalog_members WHERE team_key=?1 ORDER BY employee_id",
        )?;
        let rows = stmt.query_map(params![key], |row| row.get::<_, String>(0))?;
        let ids = rows.collect::<Result<Vec<_>, _>>()?;
        Ok(ids.into_iter().map(EmployeeId::new).collect())
    }

    pub fn catalog_schedules(&self, key: &str) -> DbResult<Vec<ScheduleId>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT schedule_id FROM catalog_schedules WHERE team_key=?1 ORDER BY schedule_id",
        )?;
        let rows = stmt.query_map(params![key], |row| row.get::<_, String>(0))?;
        let ids = rows.collect::<Result<Vec<_>, _>>()?;
        Ok(ids.into_iter().map(ScheduleId::new).collect())
    }

    pub fn mark_catalog_uninstalled(&self, key: &str, uninstalled_ms: i64) -> DbResult<bool> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE catalog_teams SET uninstalled_ms=?2 WHERE key=?1 AND uninstalled_ms IS NULL",
            params![key, uninstalled_ms],
        )?;
        if changed == 1 {
            tx.execute(
                "DELETE FROM catalog_members WHERE team_key=?1",
                params![key],
            )?;
            tx.execute(
                "DELETE FROM catalog_schedules WHERE team_key=?1",
                params![key],
            )?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }
}
