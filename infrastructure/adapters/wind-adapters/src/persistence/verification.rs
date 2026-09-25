//! Verification runs.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_agent::VerificationState;
use wind_kernel::{SessionId, TaskId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct VerificationRunRow {
    pub verification_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub task_id: Option<TaskId>,
    pub plan_version: u32,
    pub state: VerificationState,
    pub criteria_json: String,
    pub result_json: Option<String>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct VerificationRunRepository;

impl VerificationRunRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &VerificationRunRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO verification_runs(verification_id, session_id, turn_id, task_id,
                    plan_version, state, criteria_json, result_json, started_at, finished_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.verification_id,
                    row.session_id.as_str(),
                    row.turn_id.as_str(),
                    row.task_id.as_ref().map(TaskId::as_str),
                    row.plan_version,
                    row.state.as_str(),
                    row.criteria_json,
                    row.result_json,
                    row.started_at.to_rfc3339_utc(),
                    row.finished_at.map(Timestamp::to_rfc3339_utc),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(
        &self,
        conn: &ReadConn<'_>,
        verification_id: &str,
    ) -> Result<Option<VerificationRunRow>> {
        conn.raw()
            .query_row(
                "SELECT verification_id, session_id, turn_id, task_id, plan_version, state,
                        criteria_json, result_json, started_at, finished_at
                 FROM verification_runs WHERE verification_id = ?1",
                rusqlite::params![verification_id],
                map_verification,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn latest_for_turn(
        &self,
        conn: &ReadConn<'_>,
        turn_id: &TurnId,
    ) -> Result<Option<VerificationRunRow>> {
        conn.raw()
            .query_row(
                "SELECT verification_id, session_id, turn_id, task_id, plan_version, state,
                        criteria_json, result_json, started_at, finished_at
                 FROM verification_runs WHERE turn_id = ?1
                 ORDER BY started_at DESC LIMIT 1",
                rusqlite::params![turn_id.as_str()],
                map_verification,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    /// Latest verification run for a session (recovery presentation).
    pub fn latest_for_session(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Option<VerificationRunRow>> {
        conn.raw()
            .query_row(
                "SELECT verification_id, session_id, turn_id, task_id, plan_version, state,
                        criteria_json, result_json, started_at, finished_at
                 FROM verification_runs WHERE session_id = ?1
                 ORDER BY started_at DESC LIMIT 1",
                rusqlite::params![session_id.as_str()],
                map_verification,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_turn(
        &self,
        conn: &ReadConn<'_>,
        turn_id: &TurnId,
    ) -> Result<Vec<VerificationRunRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT verification_id, session_id, turn_id, task_id, plan_version, state,
                        criteria_json, result_json, started_at, finished_at
                 FROM verification_runs WHERE turn_id = ?1 ORDER BY started_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![turn_id.as_str()], map_verification)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn finish(
        &self,
        tx: &WriteTx<'_>,
        verification_id: &str,
        state: VerificationState,
        result_json: &str,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE verification_runs SET state = ?2, result_json = ?3, finished_at = ?4
                 WHERE verification_id = ?1 AND state IN ('NOT_STARTED','RUNNING')",
                rusqlite::params![
                    verification_id,
                    state.as_str(),
                    result_json,
                    at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }
}

fn map_verification(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<VerificationRunRow>> {
    let verification_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let turn_id: String = row.get(2)?;
    let task_id: Option<String> = row.get(3)?;
    let plan_version: i64 = row.get(4)?;
    let state: String = row.get(5)?;
    let criteria_json: String = row.get(6)?;
    let result_json: Option<String> = row.get(7)?;
    let started_at: String = row.get(8)?;
    let finished_at: Option<String> = row.get(9)?;
    Ok((|| {
        Ok(VerificationRunRow {
            verification_id,
            session_id: parse_id(session_id, SessionId::new, "session_id")?,
            turn_id: parse_id(turn_id, TurnId::new, "turn_id")?,
            task_id: task_id
                .map(|value| parse_id(value, TaskId::new, "task_id"))
                .transpose()?,
            plan_version: plan_version as u32,
            state: parse_state(state, VerificationState::parse, "verification.state")?,
            criteria_json,
            result_json,
            started_at: parse_timestamp(started_at)?,
            finished_at: parse_optional_timestamp(finished_at)?,
        })
    })())
}
