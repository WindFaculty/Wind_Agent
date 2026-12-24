//! SQLite schema and helpers for the PH22 company-tier orchestration core.
//!
//! The company configuration tables (`company_employees`, `company_goals`,
//! `company_projects`, ...) stay in place; only the work items move into
//! `orch_*`. These tables map a company goal to an orchestration Run and an
//! orchestration task to the company task metadata that the legacy
//! `company/*` RPC surface expects.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use windagent_company_api::{TaskCheckout, TaskKind, TaskReview, TaskState};
use windagent_types::{ModelRef, SafeU64};

use crate::work::StoreResult;

pub(crate) const MIGRATION_ID: &str = "orch_core";
/// Sub-marker recording that legacy `company_approvals` rows were moved into
/// `orch_approvals` (`kind='company_review'`). New migrations write it in the
/// same transaction as the main marker; databases migrated by the previous
/// PH22 version get a one-time approvals-only backfill (with its own backup).
pub(crate) const APPROVALS_MIGRATION_ID: &str = "orch_approvals";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS orch_company_runs (
    goal_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL UNIQUE REFERENCES orch_runs(id),
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS orch_company_task_meta (
    orch_task_id TEXT PRIMARY KEY REFERENCES orch_tasks(id),
    company_task_id TEXT NOT NULL,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    goal_id TEXT NOT NULL,
    project_id TEXT,
    parent_company_task_id TEXT,
    kind TEXT NOT NULL CHECK (kind IN ('work', 'review', 'synthesis')),
    assignee TEXT,
    department_id TEXT,
    title TEXT NOT NULL,
    brief TEXT NOT NULL,
    acceptance_json TEXT NOT NULL DEFAULT '[]',
    company_deps_json TEXT NOT NULL DEFAULT '[]',
    review_of_company_task_id TEXT,
    company_state TEXT NOT NULL,
    review_json TEXT,
    resolved_model TEXT,
    worktree_id TEXT,
    changeset_id TEXT,
    checkout_json TEXT,
    attempt INTEGER NOT NULL DEFAULT 0,
    is_current INTEGER NOT NULL DEFAULT 1,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS orch_company_task_meta_company
    ON orch_company_task_meta(company_task_id, is_current);
CREATE UNIQUE INDEX IF NOT EXISTS orch_company_task_meta_current
    ON orch_company_task_meta(company_task_id) WHERE is_current = 1;
CREATE INDEX IF NOT EXISTS orch_company_task_meta_run_state
    ON orch_company_task_meta(run_id, company_state);
CREATE TABLE IF NOT EXISTS company_orch_migration (
    id TEXT PRIMARY KEY,
    status TEXT NOT NULL CHECK (status IN ('applied', 'failed')),
    applied_ms INTEGER NOT NULL,
    backup_path TEXT NOT NULL,
    counts_json TEXT NOT NULL DEFAULT '{}',
    error TEXT
);
";

/// Creates the PH22 mapping tables when missing; idempotent.
pub(crate) fn ensure_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

/// Wire text for a `TaskState`/`TaskKind` enum (`snake_case`).
pub(crate) fn enum_wire<T: serde::Serialize>(value: &T) -> StoreResult<String> {
    let value = serde_json::to_value(value)?;
    Ok(value.as_str().unwrap_or_default().to_string())
}

fn parse_enum<T: serde::de::DeserializeOwned>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_value(Value::String(raw.to_string())).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn parse_json<T: serde::de::DeserializeOwned>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_str(raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn to_i64_u64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn safe(value: i64) -> SafeU64 {
    SafeU64::saturating(u64::try_from(value.max(0)).unwrap_or(0))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanyRunRow {
    pub goal_id: String,
    pub run_id: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub created_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanyTaskMeta {
    pub orch_task_id: String,
    pub company_task_id: String,
    pub run_id: String,
    pub goal_id: String,
    pub project_id: Option<String>,
    pub parent_company_task_id: Option<String>,
    pub kind: TaskKind,
    pub assignee: Option<String>,
    pub department_id: Option<String>,
    pub title: String,
    pub brief: String,
    pub acceptance: Vec<String>,
    /// Original company deps (CompanyTaskId strings) for `company/task/list`.
    pub company_deps: Vec<String>,
    pub review_of_company_task_id: Option<String>,
    /// Wire `TaskState` text returned by the legacy company RPCs.
    pub company_state: String,
    pub review: Option<TaskReview>,
    pub resolved_model: Option<ModelRef>,
    pub worktree_id: Option<String>,
    pub changeset_id: Option<String>,
    pub checkout: Option<TaskCheckout>,
    pub attempt: u64,
    pub is_current: bool,
    pub created_ms: i64,
    pub updated_ms: i64,
}

impl CompanyTaskMeta {
    #[must_use]
    pub fn state(&self) -> TaskState {
        serde_json::from_value(Value::String(self.company_state.clone()))
            .unwrap_or(TaskState::Ready)
    }

    pub fn set_state(&mut self, state: TaskState) {
        if let Ok(text) = enum_wire(&state) {
            self.company_state = text;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationRow {
    pub id: String,
    pub status: String,
    pub applied_ms: i64,
    pub backup_path: String,
    pub counts_json: String,
    pub error: Option<String>,
}

const RUN_COLUMNS: &str = "goal_id, run_id, workspace_id, project_id, created_ms";
const META_COLUMNS: &str = "orch_task_id, company_task_id, run_id, goal_id, project_id, \
    parent_company_task_id, kind, assignee, department_id, title, brief, acceptance_json, \
    company_deps_json, review_of_company_task_id, company_state, review_json, resolved_model, \
    worktree_id, changeset_id, checkout_json, attempt, is_current, created_ms, updated_ms";

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CompanyRunRow> {
    Ok(CompanyRunRow {
        goal_id: row.get("goal_id")?,
        run_id: row.get("run_id")?,
        workspace_id: row.get("workspace_id")?,
        project_id: row.get("project_id")?,
        created_ms: row.get("created_ms")?,
    })
}

fn meta_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CompanyTaskMeta> {
    let acceptance_json: String = row.get("acceptance_json")?;
    let company_deps_json: String = row.get("company_deps_json")?;
    Ok(CompanyTaskMeta {
        orch_task_id: row.get("orch_task_id")?,
        company_task_id: row.get("company_task_id")?,
        run_id: row.get("run_id")?,
        goal_id: row.get("goal_id")?,
        project_id: row.get("project_id")?,
        parent_company_task_id: row.get("parent_company_task_id")?,
        kind: parse_enum(&row.get::<_, String>("kind")?)?,
        assignee: row.get("assignee")?,
        department_id: row.get("department_id")?,
        title: row.get("title")?,
        brief: row.get("brief")?,
        acceptance: parse_json(&acceptance_json)?,
        company_deps: parse_json(&company_deps_json)?,
        review_of_company_task_id: row.get("review_of_company_task_id")?,
        company_state: row.get("company_state")?,
        review: match row.get::<_, Option<String>>("review_json")? {
            Some(text) => Some(parse_json(&text)?),
            None => None,
        },
        resolved_model: match row.get::<_, Option<String>>("resolved_model")? {
            Some(text) => Some(parse_json(&text)?),
            None => None,
        },
        worktree_id: row.get("worktree_id")?,
        changeset_id: row.get("changeset_id")?,
        checkout: match row.get::<_, Option<String>>("checkout_json")? {
            Some(text) => Some(parse_json(&text)?),
            None => None,
        },
        attempt: u64::try_from(row.get::<_, i64>("attempt")?).unwrap_or(0),
        is_current: row.get::<_, i64>("is_current")? != 0,
        created_ms: row.get("created_ms")?,
        updated_ms: row.get("updated_ms")?,
    })
}

// -- Runs -------------------------------------------------------------------
pub(crate) fn get_company_run_by_run(
    conn: &Connection,
    run_id: &str,
) -> StoreResult<Option<CompanyRunRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM orch_company_runs WHERE run_id=?1"
    ))?;
    stmt.query_row(params![run_id], run_from_row)
        .optional()
        .map_err(Into::into)
}

pub(crate) fn list_company_runs(conn: &Connection) -> StoreResult<Vec<CompanyRunRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM orch_company_runs ORDER BY created_ms, goal_id"
    ))?;
    let rows = stmt.query_map([], run_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub(crate) fn insert_company_run(conn: &Connection, row: &CompanyRunRow) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_company_runs (goal_id, run_id, workspace_id, project_id, created_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            row.goal_id,
            row.run_id,
            row.workspace_id,
            row.project_id,
            row.created_ms,
        ],
    )?;
    Ok(())
}

// -- Task metadata ----------------------------------------------------------

pub(crate) fn insert_meta(conn: &Connection, meta: &CompanyTaskMeta) -> StoreResult<()> {
    conn.execute(
        &format!(
            "INSERT INTO orch_company_task_meta ({META_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                     ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)"
        ),
        params![
            meta.orch_task_id,
            meta.company_task_id,
            meta.run_id,
            meta.goal_id,
            meta.project_id,
            meta.parent_company_task_id,
            enum_wire(&meta.kind)?,
            meta.assignee,
            meta.department_id,
            meta.title,
            meta.brief,
            serde_json::to_string(&meta.acceptance)?,
            serde_json::to_string(&meta.company_deps)?,
            meta.review_of_company_task_id,
            meta.company_state,
            meta.review
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            meta.resolved_model
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            meta.worktree_id,
            meta.changeset_id,
            meta.checkout
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            to_i64_u64(meta.attempt),
            i64::from(meta.is_current),
            meta.created_ms,
            meta.updated_ms,
        ],
    )?;
    Ok(())
}

/// Updates the mutable fields of one metadata row (identity/creation fields
/// stay fixed).
pub(crate) fn update_meta(conn: &Connection, meta: &CompanyTaskMeta) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_company_task_meta SET parent_company_task_id=?2, kind=?3, assignee=?4, \
         department_id=?5, title=?6, brief=?7, acceptance_json=?8, company_deps_json=?9, \
         review_of_company_task_id=?10, company_state=?11, review_json=?12, resolved_model=?13, \
         worktree_id=?14, changeset_id=?15, checkout_json=?16, attempt=?17, is_current=?18, \
         updated_ms=?19 WHERE orch_task_id=?1",
        params![
            meta.orch_task_id,
            meta.parent_company_task_id,
            enum_wire(&meta.kind)?,
            meta.assignee,
            meta.department_id,
            meta.title,
            meta.brief,
            serde_json::to_string(&meta.acceptance)?,
            serde_json::to_string(&meta.company_deps)?,
            meta.review_of_company_task_id,
            meta.company_state,
            meta.review
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            meta.resolved_model
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            meta.worktree_id,
            meta.changeset_id,
            meta.checkout
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            to_i64_u64(meta.attempt),
            i64::from(meta.is_current),
            meta.updated_ms,
        ],
    )?;
    Ok(())
}

pub(crate) fn get_meta(
    conn: &Connection,
    orch_task_id: &str,
) -> StoreResult<Option<CompanyTaskMeta>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {META_COLUMNS} FROM orch_company_task_meta WHERE orch_task_id=?1"
    ))?;
    stmt.query_row(params![orch_task_id], meta_from_row)
        .optional()
        .map_err(Into::into)
}

pub(crate) fn get_current_meta_by_company_id(
    conn: &Connection,
    company_task_id: &str,
) -> StoreResult<Option<CompanyTaskMeta>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {META_COLUMNS} FROM orch_company_task_meta \
         WHERE company_task_id=?1 AND is_current=1"
    ))?;
    stmt.query_row(params![company_task_id], meta_from_row)
        .optional()
        .map_err(Into::into)
}

pub(crate) fn list_current_meta(
    conn: &Connection,
    goal_id: Option<&str>,
    state: Option<&str>,
) -> StoreResult<Vec<CompanyTaskMeta>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {META_COLUMNS} FROM orch_company_task_meta \
         WHERE is_current=1 AND (?1 IS NULL OR goal_id=?1) \
           AND (?2 IS NULL OR company_state=?2) \
         ORDER BY created_ms, orch_task_id"
    ))?;
    let rows = stmt.query_map(params![goal_id, state], meta_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Counts active (non-terminal) dispatches of company tasks, grouped by
/// assignee and by department, for the dispatcher caps.
pub(crate) fn count_active_company_dispatches(
    conn: &Connection,
    assignee: &str,
    department_id: Option<&str>,
) -> StoreResult<(u64, u64)> {
    let by_assignee: i64 = conn.query_row(
        "SELECT COUNT(*) FROM orch_dispatches d \
         JOIN orch_company_task_meta m ON m.orch_task_id = d.task_id \
         WHERE m.is_current=1 AND m.assignee=?1 \
           AND d.state IN ('pending', 'dispatched')",
        params![assignee],
        |row| row.get(0),
    )?;
    let by_department: i64 = match department_id {
        Some(department) => conn.query_row(
            "SELECT COUNT(*) FROM orch_dispatches d \
             JOIN orch_company_task_meta m ON m.orch_task_id = d.task_id \
             WHERE m.is_current=1 AND m.department_id=?1 \
               AND d.state IN ('pending', 'dispatched')",
            params![department],
            |row| row.get(0),
        )?,
        None => 0,
    };
    Ok((
        u64::try_from(by_assignee.max(0)).unwrap_or(0),
        u64::try_from(by_department.max(0)).unwrap_or(0),
    ))
}

// -- Migration marker -------------------------------------------------------

impl super::WorkStore {
    /// True when the one-way migration marker exists with status `applied`;
    /// the legacy company path stays refused until the backup is restored.
    pub fn company_migration_applied(&self) -> StoreResult<bool> {
        self.with_conn(|conn| {
            Ok(get_migration(conn, MIGRATION_ID)?.is_some_and(|row| row.status == "applied"))
        })
    }
}

pub(crate) fn get_migration(conn: &Connection, id: &str) -> StoreResult<Option<MigrationRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, status, applied_ms, backup_path, counts_json, error \
         FROM company_orch_migration WHERE id=?1",
    )?;
    stmt.query_row(params![id], |row| {
        Ok(MigrationRow {
            id: row.get(0)?,
            status: row.get(1)?,
            applied_ms: row.get(2)?,
            backup_path: row.get(3)?,
            counts_json: row.get(4)?,
            error: row.get(5)?,
        })
    })
    .optional()
    .map_err(Into::into)
}

pub(crate) fn insert_migration(conn: &Connection, row: &MigrationRow) -> StoreResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO company_orch_migration \
         (id, status, applied_ms, backup_path, counts_json, error) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            row.id,
            row.status,
            row.applied_ms,
            row.backup_path,
            row.counts_json,
            row.error,
        ],
    )?;
    Ok(())
}

#[allow(dead_code)]
pub(crate) fn safe_u64(value: i64) -> SafeU64 {
    safe(value)
}
