//! Eval suites and their runs.

use std::collections::HashSet;
use windagent_company_api::{EvalResult, EvalRun, EvalSuite};
use windagent_db::rusqlite::{Connection, OptionalExtension, params};
use windagent_types::{EmployeeId, RunState, SafeU64, WorkspaceId};

use super::{CompanyStore, bare, json};
use windagent_db::{DbResult, ensure_columns, enum_text, parse_enum, parse_json, to_i64, to_u64};

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS eval_suites (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    cases_json TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS eval_runs (
    id TEXT PRIMARY KEY,
    suite_id TEXT NOT NULL,
    skill_version TEXT,
    employee_id TEXT NOT NULL,
    model_ref TEXT NOT NULL,
    state TEXT NOT NULL,
    case_ids_json TEXT NOT NULL DEFAULT '[]',
    results_json TEXT NOT NULL,
    spent_usd TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    created_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS eval_runs_employee_state ON eval_runs(employee_id, state);
";

pub(crate) fn ensure_schema(conn: &Connection) -> DbResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    ensure_columns(
        conn,
        "eval_runs",
        &[
            ("case_ids_json", "case_ids_json TEXT NOT NULL DEFAULT '[]'"),
            ("notes", "notes TEXT NOT NULL DEFAULT ''"),
        ],
    )
}

impl CompanyStore {
    /// Promotion gate: a completed (`done`) eval run for `(employee_id,
    /// skill_version)` whose snapshotted case ids are all covered exactly
    /// once by passed results. Runs without the snapshot (older rows) fail.
    pub fn has_passing_eval_run(
        &self,
        employee_id: &EmployeeId,
        skill_version: &str,
    ) -> DbResult<bool> {
        let conn = self.lock()?;
        let done = bare(&RunState::Done);
        let mut stmt = conn.prepare(
            "SELECT case_ids_json, results_json FROM eval_runs \
             WHERE employee_id=?1 AND skill_version=?2 AND state=?3",
        )?;
        let rows = stmt.query_map(
            params![employee_id.as_str(), skill_version, done.as_str()],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
        )?;
        for row in rows {
            let (case_ids_json, results_json) = row?;
            let Some(case_ids_json) = case_ids_json else {
                continue;
            };
            let Ok(case_ids) = serde_json::from_str::<Vec<String>>(&case_ids_json) else {
                continue;
            };
            if case_ids.is_empty() {
                continue;
            }
            let Ok(results) = serde_json::from_str::<Vec<EvalResult>>(&results_json) else {
                continue;
            };
            if results.len() != case_ids.len() {
                continue;
            }
            let expected: HashSet<&str> = case_ids.iter().map(String::as_str).collect();
            if expected.len() != case_ids.len() {
                continue;
            }
            let mut seen = HashSet::with_capacity(results.len());
            if results.iter().all(|result| {
                result.passed
                    && expected.contains(result.case_id.as_str())
                    && seen.insert(result.case_id.as_str())
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn upsert_eval_suite(&self, suite: &EvalSuite, created_ms: i64) -> DbResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO eval_suites (id, name, workspace_id, cases_json, created_ms) \
             VALUES (?1,?2,?3,?4,?5) \
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, \
             workspace_id=excluded.workspace_id, cases_json=excluded.cases_json",
            params![
                suite.id.as_str(),
                suite.name.as_str(),
                suite.workspace_id.as_str(),
                json(&suite.cases),
                created_ms,
            ],
        )?;
        Ok(())
    }

    pub fn get_eval_suite(&self, id: &str) -> DbResult<Option<EvalSuite>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, name, workspace_id, cases_json FROM eval_suites WHERE id=?1",
            params![id],
            |row| {
                Ok(EvalSuite {
                    id: row.get("id")?,
                    name: row.get("name")?,
                    workspace_id: WorkspaceId::new(row.get::<_, String>("workspace_id")?),
                    cases: parse_json(&row.get::<_, String>("cases_json")?)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn insert_eval_run(&self, run: &EvalRun) -> DbResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO eval_runs (id, suite_id, skill_version, employee_id, model_ref, \
             state, case_ids_json, results_json, spent_usd, notes, created_ms) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                run.id.as_str(),
                run.suite_id.as_str(),
                run.skill_version.as_deref(),
                run.employee_id.as_str(),
                json(&run.model_ref),
                enum_text(&run.state)?,
                json(&run.case_ids),
                json(&run.results),
                run.spent_usd.as_str(),
                run.notes.as_str(),
                to_i64(run.created_ms.get()),
            ],
        )?;
        Ok(())
    }

    pub fn save_eval_run(&self, run: &EvalRun) -> DbResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE eval_runs SET state=?2, results_json=?3, spent_usd=?4, notes=?5 WHERE id=?1",
            params![
                run.id.as_str(),
                enum_text(&run.state)?,
                json(&run.results),
                run.spent_usd.as_str(),
                run.notes.as_str(),
            ],
        )? == 1)
    }

    pub fn get_eval_run(&self, id: &str) -> DbResult<Option<EvalRun>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, suite_id, skill_version, employee_id, model_ref, state, \
             case_ids_json, results_json, spent_usd, notes, created_ms \
             FROM eval_runs WHERE id=?1",
            params![id],
            |row| {
                let state_text: String = row.get("state")?;
                let model_text: String = row.get("model_ref")?;
                Ok(EvalRun {
                    id: row.get("id")?,
                    suite_id: row.get("suite_id")?,
                    skill_version: row.get("skill_version")?,
                    employee_id: EmployeeId::new(row.get::<_, String>("employee_id")?),
                    model_ref: parse_json(&model_text)?,
                    state: parse_enum(&state_text)?,
                    case_ids: parse_json(&row.get::<_, String>("case_ids_json")?)?,
                    results: parse_json(&row.get::<_, String>("results_json")?)?,
                    spent_usd: row.get("spent_usd")?,
                    notes: row.get("notes")?,
                    created_ms: SafeU64::saturating(to_u64(row.get::<_, i64>("created_ms")?)),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Host-start recovery: eval runs left `running` by a previous host
    /// become `failed` with `note`.
    pub fn reconcile_eval_runs(&self, note: &str) -> DbResult<u64> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE eval_runs SET state=?1, notes=?2 WHERE state=?3",
            params![bare(&RunState::Failed), note, bare(&RunState::Running)],
        )?;
        Ok(to_u64(changed as i64))
    }
}
