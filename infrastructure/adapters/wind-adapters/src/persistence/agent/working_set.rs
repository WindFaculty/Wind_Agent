//! P19.3 durable working-set rows.
//!
//! One row per turn; `payload` is the versioned working-set snapshot JSON.
//! The repository never interprets the payload: encoding/decoding lives in the
//! store that owns the port.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingSetRow {
    pub turn_id: TurnId,
    pub schema_version: u32,
    pub effect_revision: u64,
    pub payload: String,
    pub updated_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct WorkingSetRepository;

impl WorkingSetRepository {
    pub fn upsert(&self, tx: &WriteTx<'_>, row: &WorkingSetRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO working_sets(turn_id, schema_version, effect_revision, payload,
                    updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(turn_id) DO UPDATE SET
                    schema_version = excluded.schema_version,
                    effect_revision = excluded.effect_revision,
                    payload = excluded.payload,
                    updated_at = excluded.updated_at",
                rusqlite::params![
                    row.turn_id.as_str(),
                    row.schema_version,
                    row.effect_revision as i64,
                    row.payload,
                    row.updated_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, turn_id: &TurnId) -> Result<Option<WorkingSetRow>> {
        conn.raw()
            .query_row(
                "SELECT turn_id, schema_version, effect_revision, payload, updated_at
                 FROM working_sets WHERE turn_id = ?1",
                rusqlite::params![turn_id.as_str()],
                map_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn delete(&self, tx: &WriteTx<'_>, turn_id: &TurnId) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "DELETE FROM working_sets WHERE turn_id = ?1",
                rusqlite::params![turn_id.as_str()],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<WorkingSetRow>> {
    let turn_id: String = row.get(0)?;
    let schema_version: u32 = row.get(1)?;
    let effect_revision: i64 = row.get(2)?;
    let payload: String = row.get(3)?;
    let updated_at: String = row.get(4)?;
    Ok((|| {
        Ok(WorkingSetRow {
            turn_id: parse_id(turn_id, TurnId::new, "turn_id")?,
            schema_version,
            effect_revision: effect_revision.max(0) as u64,
            payload,
            updated_at: parse_timestamp(updated_at)?,
        })
    })())
}
