//! Workspaces: roots owned by a principal.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_domain::{PrincipalId, Timestamp, WorkspaceId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRow {
    pub workspace_id: WorkspaceId,
    pub principal_id: PrincipalId,
    pub canonical_root: String,
    pub created_at: Timestamp,
    pub archived_at: Option<Timestamp>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct WorkspaceRepository;

impl WorkspaceRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &WorkspaceRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at, archived_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    row.workspace_id.as_str(),
                    row.principal_id.as_str(),
                    row.canonical_root,
                    row.created_at.to_rfc3339_utc(),
                    row.archived_at.map(|ts| ts.to_rfc3339_utc())
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &WorkspaceId) -> Result<Option<WorkspaceRow>> {
        conn.raw()
            .query_row(
                "SELECT workspace_id, principal_id, canonical_root, created_at, archived_at
                 FROM workspaces WHERE workspace_id = ?1",
                rusqlite::params![id.as_str()],
                map_workspace_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn find_by_root(
        &self,
        conn: &ReadConn<'_>,
        canonical_root: &str,
    ) -> Result<Option<WorkspaceRow>> {
        conn.raw()
            .query_row(
                "SELECT workspace_id, principal_id, canonical_root, created_at, archived_at
                 FROM workspaces WHERE canonical_root = ?1",
                rusqlite::params![canonical_root],
                map_workspace_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list(&self, conn: &ReadConn<'_>, principal: &PrincipalId) -> Result<Vec<WorkspaceRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT workspace_id, principal_id, canonical_root, created_at, archived_at
                 FROM workspaces WHERE principal_id = ?1 ORDER BY created_at, workspace_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![principal.as_str()], map_workspace_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_workspace_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<WorkspaceRow>> {
    let id: String = row.get(0)?;
    let principal: String = row.get(1)?;
    let canonical_root: String = row.get(2)?;
    let created_at: String = row.get(3)?;
    let archived_at: Option<String> = row.get(4)?;
    Ok((|| {
        Ok(WorkspaceRow {
            workspace_id: WorkspaceId::new(id)
                .map_err(|e| corrupt("workspace_id", e.to_string()))?,
            principal_id: PrincipalId::new(principal)
                .map_err(|e| corrupt("principal_id", e.to_string()))?,
            canonical_root,
            created_at: parse_timestamp(created_at)?,
            archived_at: parse_optional_timestamp(archived_at)?,
        })
    })())
}
