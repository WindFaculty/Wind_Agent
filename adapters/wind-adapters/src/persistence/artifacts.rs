//! Artifact metadata and orphan ledger.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{ArtifactId, SessionId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactRow {
    pub artifact_id: ArtifactId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub kind: String,
    pub storage_key: String,
    pub size: u64,
    pub content_hash: String,
    pub mime_type: Option<String>,
    pub status: String,
    pub provenance: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ArtifactRepository;

impl ArtifactRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ArtifactRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO artifacts(artifact_id, session_id, turn_id, kind, storage_key, size,
                                       content_hash, mime_type, status, provenance, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    row.artifact_id.as_str(),
                    row.session_id.as_ref().map(|id| id.as_str()),
                    row.turn_id.as_ref().map(|id| id.as_str()),
                    row.kind,
                    row.storage_key,
                    row.size as i64,
                    row.content_hash,
                    row.mime_type,
                    row.status,
                    row.provenance,
                    row.created_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &ArtifactId) -> Result<Option<ArtifactRow>> {
        conn.raw()
            .query_row(
                "SELECT artifact_id, session_id, turn_id, kind, storage_key, size, content_hash,
                        mime_type, status, provenance, created_at
                 FROM artifacts WHERE artifact_id = ?1",
                rusqlite::params![id.as_str()],
                map_artifact_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<ArtifactRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT artifact_id, session_id, turn_id, kind, storage_key, size, content_hash,
                        mime_type, status, provenance, created_at
                 FROM artifacts WHERE session_id = ?1 ORDER BY created_at, artifact_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_artifact_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_all(&self, conn: &ReadConn<'_>) -> Result<Vec<ArtifactRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT artifact_id, session_id, turn_id, kind, storage_key, size, content_hash,
                        mime_type, status, provenance, created_at
                 FROM artifacts ORDER BY created_at, artifact_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_artifact_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn storage_key_exists(&self, conn: &ReadConn<'_>, key: &str) -> Result<bool> {
        let count: i64 = conn
            .raw()
            .query_row(
                "SELECT COUNT(*) FROM artifacts WHERE storage_key = ?1",
                rusqlite::params![key],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count > 0)
    }
}

fn map_artifact_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ArtifactRow>> {
    let artifact_id: String = row.get(0)?;
    let session_id: Option<String> = row.get(1)?;
    let turn_id: Option<String> = row.get(2)?;
    let kind: String = row.get(3)?;
    let storage_key: String = row.get(4)?;
    let size: i64 = row.get(5)?;
    let content_hash: String = row.get(6)?;
    let mime_type: Option<String> = row.get(7)?;
    let status: String = row.get(8)?;
    let provenance: Option<String> = row.get(9)?;
    let created_at: String = row.get(10)?;
    Ok((|| {
        Ok(ArtifactRow {
            artifact_id: ArtifactId::new(artifact_id)
                .map_err(|e| corrupt("artifact_id", e.to_string()))?,
            session_id: session_id
                .map(|value| {
                    SessionId::new(value).map_err(|e| corrupt("session_id", e.to_string()))
                })
                .transpose()?,
            turn_id: turn_id
                .map(|value| TurnId::new(value).map_err(|e| corrupt("turn_id", e.to_string())))
                .transpose()?,
            kind,
            storage_key,
            size: size as u64,
            content_hash,
            mime_type,
            status,
            provenance,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanRow {
    pub rel_path: String,
    pub kind: String,
    pub first_seen_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ArtifactOrphanRepository;

impl ArtifactOrphanRepository {
    pub fn record(
        &self,
        tx: &WriteTx<'_>,
        rel_path: &str,
        kind: &str,
        at: Timestamp,
    ) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO artifact_orphans(rel_path, kind, first_seen_at, resolved_at)
                 VALUES (?1, ?2, ?3, NULL)
                 ON CONFLICT(rel_path) DO UPDATE SET kind = excluded.kind",
                rusqlite::params![rel_path, kind, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn resolve(&self, tx: &WriteTx<'_>, rel_path: &str, at: Timestamp) -> Result<()> {
        tx.raw()
            .execute(
                "UPDATE artifact_orphans SET resolved_at = ?2 WHERE rel_path = ?1",
                rusqlite::params![rel_path, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list(self, conn: &ReadConn<'_>) -> Result<Vec<OrphanRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT rel_path, kind, first_seen_at, resolved_at FROM artifact_orphans
                 ORDER BY first_seen_at, rel_path",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (rel_path, kind, first_seen, resolved) = row.map_err(StorageError::from)?;
            out.push(OrphanRow {
                rel_path,
                kind,
                first_seen_at: parse_timestamp(first_seen)?,
                resolved_at: parse_optional_timestamp(resolved)?,
            });
        }
        Ok(out)
    }

    pub fn unresolved_count(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let count: i64 = conn
            .raw()
            .query_row(
                "SELECT COUNT(*) FROM artifact_orphans WHERE resolved_at IS NULL",
                [],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}
