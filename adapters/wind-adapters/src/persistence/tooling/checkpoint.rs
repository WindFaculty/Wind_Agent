//! File checkpoints for rollback/verification.

use crate::persistence::rows::*;
use wind_domain::{OperationId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct FileCheckpointRow {
    pub checkpoint_id: String,
    pub operation_id: OperationId,
    pub path: String,
    pub before_hash: Option<String>,
    pub before_exists: bool,
    pub artifact_id: Option<String>,
    pub size_bytes: Option<i64>,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FileCheckpointRepository;

impl FileCheckpointRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &FileCheckpointRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO file_checkpoints(checkpoint_id, operation_id, path, before_hash,
                    before_exists, artifact_id, size_bytes, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.checkpoint_id,
                    row.operation_id.as_str(),
                    row.path,
                    row.before_hash,
                    if row.before_exists { 1 } else { 0 },
                    row.artifact_id,
                    row.size_bytes,
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_by_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Vec<FileCheckpointRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT checkpoint_id, operation_id, path, before_hash, before_exists,
                        artifact_id, size_bytes, created_at
                 FROM file_checkpoints WHERE operation_id = ?1 ORDER BY created_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![operation_id.as_str()], |row| {
                let checkpoint_id: String = row.get(0)?;
                let operation_id: String = row.get(1)?;
                let path: String = row.get(2)?;
                let before_hash: Option<String> = row.get(3)?;
                let before_exists: i64 = row.get(4)?;
                let artifact_id: Option<String> = row.get(5)?;
                let size_bytes: Option<i64> = row.get(6)?;
                let created_at: String = row.get(7)?;
                Ok::<Result<FileCheckpointRow>, rusqlite::Error>((|| {
                    Ok(FileCheckpointRow {
                        checkpoint_id,
                        operation_id: parse_id(operation_id, OperationId::new, "operation_id")?,
                        path,
                        before_hash,
                        before_exists: before_exists != 0,
                        artifact_id,
                        size_bytes,
                        created_at: parse_timestamp(created_at)?,
                    })
                })())
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}
