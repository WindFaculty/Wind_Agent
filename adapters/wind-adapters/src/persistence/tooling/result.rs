//! Tool results ledger.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{OperationId, Timestamp, ToolCallId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResultRow {
    pub result_id: String,
    pub tool_call_id: String,
    pub operation_id: OperationId,
    pub attempt_id: Option<String>,
    pub execution_outcome: String,
    pub effect_status: String,
    pub output_json: String,
    pub evidence_json: String,
    pub final_result: bool,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ToolResultRepository;

impl ToolResultRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ToolResultRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO tool_results(result_id, tool_call_id, operation_id, attempt_id,
                    execution_outcome, effect_status, output_json, evidence_json, final, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.result_id,
                    row.tool_call_id,
                    row.operation_id.as_str(),
                    row.attempt_id,
                    row.execution_outcome,
                    row.effect_status,
                    row.output_json,
                    row.evidence_json,
                    if row.final_result { 1 } else { 0 },
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get_by_call(
        &self,
        conn: &ReadConn<'_>,
        tool_call_id: &ToolCallId,
    ) -> Result<Option<ToolResultRow>> {
        conn.raw()
            .query_row(
                "SELECT result_id, tool_call_id, operation_id, attempt_id, execution_outcome,
                        effect_status, output_json, evidence_json, final, created_at
                 FROM tool_results WHERE tool_call_id = ?1",
                rusqlite::params![tool_call_id.as_str()],
                map_result,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Vec<ToolResultRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT result_id, tool_call_id, operation_id, attempt_id, execution_outcome,
                        effect_status, output_json, evidence_json, final, created_at
                 FROM tool_results WHERE operation_id = ?1 ORDER BY created_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![operation_id.as_str()], map_result)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_result(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ToolResultRow>> {
    let result_id: String = row.get(0)?;
    let tool_call_id: String = row.get(1)?;
    let operation_id: String = row.get(2)?;
    let attempt_id: Option<String> = row.get(3)?;
    let execution_outcome: String = row.get(4)?;
    let effect_status: String = row.get(5)?;
    let output_json: String = row.get(6)?;
    let evidence_json: String = row.get(7)?;
    let final_result: i64 = row.get(8)?;
    let created_at: String = row.get(9)?;
    Ok((|| {
        Ok(ToolResultRow {
            result_id,
            tool_call_id,
            operation_id: parse_id(operation_id, OperationId::new, "operation_id")?,
            attempt_id,
            execution_outcome,
            effect_status,
            output_json,
            evidence_json,
            final_result: final_result != 0,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}
