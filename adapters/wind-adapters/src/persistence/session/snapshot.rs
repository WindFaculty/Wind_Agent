//! Session snapshots: checkpoint metadata.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_domain::{SessionId, SnapshotId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    pub snapshot_id: SnapshotId,
    pub session_id: SessionId,
    pub snapshot_version: u32,
    pub schema_version: u32,
    pub event_cursor: u64,
    pub checksum: String,
    pub rel_path: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SnapshotRepository;

impl SnapshotRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &SnapshotRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO snapshots(snapshot_id, session_id, snapshot_version, schema_version,
                                       event_cursor, checksum, rel_path, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.snapshot_id.as_str(),
                    row.session_id.as_str(),
                    row.snapshot_version,
                    row.schema_version,
                    row.event_cursor as i64,
                    row.checksum,
                    row.rel_path,
                    row.created_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &SnapshotId) -> Result<Option<SnapshotRow>> {
        conn.raw()
            .query_row(
                "SELECT snapshot_id, session_id, snapshot_version, schema_version, event_cursor,
                        checksum, rel_path, created_at
                 FROM snapshots WHERE snapshot_id = ?1",
                rusqlite::params![id.as_str()],
                map_snapshot_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn latest_for_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Option<SnapshotRow>> {
        conn.raw()
            .query_row(
                "SELECT snapshot_id, session_id, snapshot_version, schema_version, event_cursor,
                        checksum, rel_path, created_at
                 FROM snapshots WHERE session_id = ?1 ORDER BY event_cursor DESC LIMIT 1",
                rusqlite::params![session.as_str()],
                map_snapshot_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<SnapshotRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT snapshot_id, session_id, snapshot_version, schema_version, event_cursor,
                        checksum, rel_path, created_at
                 FROM snapshots WHERE session_id = ?1 ORDER BY event_cursor",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_snapshot_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_snapshot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<SnapshotRow>> {
    let snapshot_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let snapshot_version: u32 = row.get(2)?;
    let schema_version: u32 = row.get(3)?;
    let event_cursor: i64 = row.get(4)?;
    let checksum: String = row.get(5)?;
    let rel_path: String = row.get(6)?;
    let created_at: String = row.get(7)?;
    Ok((|| {
        Ok(SnapshotRow {
            snapshot_id: SnapshotId::new(snapshot_id)
                .map_err(|e| corrupt("snapshot_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            snapshot_version,
            schema_version,
            event_cursor: event_cursor as u64,
            checksum,
            rel_path,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}
