//! Normalized model tool calls.

use crate::persistence::rows::*;
use wind_domain::{SessionId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelToolCallRow {
    pub call_id: String,
    pub request_id: String,
    pub turn_id: TurnId,
    pub provider_call_id: Option<String>,
    pub tool_name: String,
    pub arguments_json: String,
    pub status: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ModelToolCallRepository;

impl ModelToolCallRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ModelToolCallRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO model_tool_calls(call_id, request_id, turn_id, provider_call_id,
                    tool_name, arguments_json, status, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.call_id,
                    row.request_id,
                    row.turn_id.as_str(),
                    row.provider_call_id,
                    row.tool_name,
                    row.arguments_json,
                    row.status,
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_by_request(
        &self,
        conn: &ReadConn<'_>,
        request_id: &str,
    ) -> Result<Vec<ModelToolCallRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT call_id, request_id, turn_id, provider_call_id, tool_name,
                        arguments_json, status, created_at
                 FROM model_tool_calls WHERE request_id = ?1 ORDER BY created_at, call_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![request_id], map_model_tool_call_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_by_turn(
        &self,
        conn: &ReadConn<'_>,
        turn: &TurnId,
    ) -> Result<Vec<ModelToolCallRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT call_id, request_id, turn_id, provider_call_id, tool_name,
                        arguments_json, status, created_at
                 FROM model_tool_calls WHERE turn_id = ?1 ORDER BY created_at, call_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![turn.as_str()], map_model_tool_call_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn count_by_session(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let count: i64 = conn
            .raw()
            .query_row(
                "SELECT COUNT(*) FROM model_tool_calls
                 WHERE turn_id IN (SELECT turn_id FROM turns WHERE session_id = ?1)",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

fn map_model_tool_call_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ModelToolCallRow>> {
    let call_id: String = row.get(0)?;
    let request_id: String = row.get(1)?;
    let turn_id: String = row.get(2)?;
    let provider_call_id: Option<String> = row.get(3)?;
    let tool_name: String = row.get(4)?;
    let arguments_json: String = row.get(5)?;
    let status: String = row.get(6)?;
    let created_at: String = row.get(7)?;
    Ok((|| {
        Ok(ModelToolCallRow {
            call_id,
            request_id,
            turn_id: TurnId::new(turn_id).map_err(|e| corrupt("turn_id", e.to_string()))?,
            provider_call_id,
            tool_name,
            arguments_json,
            status,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}
