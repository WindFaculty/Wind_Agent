//! Command idempotency ledger.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{CommandId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};
use wind_protocol::IdempotencyKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyRow {
    pub scope: String,
    pub idempotency_key: IdempotencyKey,
    pub command_id: CommandId,
    pub command_kind: String,
    pub payload_hash: String,
    pub disposition: String,
    pub committed_version: u64,
    pub event_cursor: Option<String>,
    pub result: Option<String>,
    pub received_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CommandIdempotencyRepository;

impl CommandIdempotencyRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &IdempotencyRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO command_idempotency(scope, idempotency_key, command_id, command_kind,
                                                 payload_hash, disposition, committed_version,
                                                 event_cursor, result, received_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.scope,
                    row.idempotency_key.as_str(),
                    row.command_id.as_str(),
                    row.command_kind,
                    row.payload_hash,
                    row.disposition,
                    row.committed_version as i64,
                    row.event_cursor,
                    row.result,
                    row.received_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(
        &self,
        tx: &WriteTx<'_>,
        scope: &str,
        key: &IdempotencyKey,
    ) -> Result<Option<IdempotencyRow>> {
        tx.raw()
            .query_row(
                "SELECT scope, idempotency_key, command_id, command_kind, payload_hash,
                        disposition, committed_version, event_cursor, result, received_at
                 FROM command_idempotency WHERE scope = ?1 AND idempotency_key = ?2",
                rusqlite::params![scope, key.as_str()],
                map_idempotency_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn get_read(
        &self,
        conn: &ReadConn<'_>,
        scope: &str,
        key: &IdempotencyKey,
    ) -> Result<Option<IdempotencyRow>> {
        conn.raw()
            .query_row(
                "SELECT scope, idempotency_key, command_id, command_kind, payload_hash,
                        disposition, committed_version, event_cursor, result, received_at
                 FROM command_idempotency WHERE scope = ?1 AND idempotency_key = ?2",
                rusqlite::params![scope, key.as_str()],
                map_idempotency_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn count(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let count: i64 = conn
            .raw()
            .query_row("SELECT COUNT(*) FROM command_idempotency", [], |row| {
                row.get(0)
            })
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

fn map_idempotency_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<IdempotencyRow>> {
    let scope: String = row.get(0)?;
    let key: String = row.get(1)?;
    let command_id: String = row.get(2)?;
    let command_kind: String = row.get(3)?;
    let payload_hash: String = row.get(4)?;
    let disposition: String = row.get(5)?;
    let committed_version: i64 = row.get(6)?;
    let event_cursor: Option<String> = row.get(7)?;
    let result: Option<String> = row.get(8)?;
    let received_at: String = row.get(9)?;
    Ok((|| {
        Ok(IdempotencyRow {
            scope,
            idempotency_key: IdempotencyKey::new(key)
                .map_err(|e| StorageError::Corrupt(e.to_string()))?,
            command_id: CommandId::new(command_id)
                .map_err(|e| corrupt("command_id", e.to_string()))?,
            command_kind,
            payload_hash,
            disposition,
            committed_version: committed_version as u64,
            event_cursor,
            result,
            received_at: parse_timestamp(received_at)?,
        })
    })())
}
