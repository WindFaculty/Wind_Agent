//! Sessions: lifecycle rows and state CAS.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_domain::{PrincipalId, SessionId, SessionMode, SessionState, Timestamp, WorkspaceId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub session_id: SessionId,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub state: SessionState,
    pub revision: u64,
    pub mode: SessionMode,
    pub forked_from_session_id: Option<SessionId>,
    pub archived_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SessionRepository;

impl SessionRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &SessionRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO sessions(session_id, principal_id, workspace_id, state, revision, mode,
                                      forked_from_session_id, archived_at, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.session_id.as_str(),
                    row.principal_id.as_str(),
                    row.workspace_id.as_str(),
                    row.state.as_str(),
                    row.revision as i64,
                    row.mode.as_str(),
                    row.forked_from_session_id.as_ref().map(|id| id.as_str()),
                    row.archived_at.map(|ts| ts.to_rfc3339_utc()),
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &SessionId) -> Result<Option<SessionRow>> {
        conn.raw()
            .query_row(
                SESSION_SELECT,
                rusqlite::params![id.as_str()],
                map_session_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn update_lifecycle(
        &self,
        tx: &WriteTx<'_>,
        id: &SessionId,
        state: SessionState,
        archived_at: Option<Timestamp>,
        updated_at: Timestamp,
    ) -> Result<()> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE sessions
                 SET state = ?2, revision = revision + 1, archived_at = ?3, updated_at = ?4
                 WHERE session_id = ?1",
                rusqlite::params![
                    id.as_str(),
                    state.as_str(),
                    archived_at.map(|ts| ts.to_rfc3339_utc()),
                    updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        if changed == 0 {
            return Err(StorageError::NotFound {
                kind: "session",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn list_by_principal(
        &self,
        conn: &ReadConn<'_>,
        principal: &PrincipalId,
        include_archived: bool,
    ) -> Result<Vec<SessionRow>> {
        let sql = if include_archived {
            "SELECT session_id, principal_id, workspace_id, state, revision, mode,
                    forked_from_session_id, archived_at, created_at, updated_at
             FROM sessions WHERE principal_id = ?1 ORDER BY created_at, session_id"
        } else {
            "SELECT session_id, principal_id, workspace_id, state, revision, mode,
                    forked_from_session_id, archived_at, created_at, updated_at
             FROM sessions WHERE principal_id = ?1 AND archived_at IS NULL
             ORDER BY created_at, session_id"
        };
        let mut statement = conn.raw().prepare(sql).map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![principal.as_str()], map_session_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_nonterminal(&self, conn: &ReadConn<'_>) -> Result<Vec<SessionRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT session_id, principal_id, workspace_id, state, revision, mode,
                        forked_from_session_id, archived_at, created_at, updated_at
                 FROM sessions
                 WHERE state IN ('CREATED','ACTIVE','PAUSED')
                 ORDER BY created_at, session_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_session_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn count(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let count: i64 = conn
            .raw()
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

const SESSION_SELECT: &str = "SELECT session_id, principal_id, workspace_id, state, revision, mode,
        forked_from_session_id, archived_at, created_at, updated_at
 FROM sessions WHERE session_id = ?1";

fn map_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<SessionRow>> {
    let session_id: String = row.get(0)?;
    let principal_id: String = row.get(1)?;
    let workspace_id: String = row.get(2)?;
    let state: String = row.get(3)?;
    let revision: i64 = row.get(4)?;
    let mode: String = row.get(5)?;
    let forked_from: Option<String> = row.get(6)?;
    let archived_at: Option<String> = row.get(7)?;
    let created_at: String = row.get(8)?;
    let updated_at: String = row.get(9)?;
    Ok((|| {
        Ok(SessionRow {
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            principal_id: PrincipalId::new(principal_id)
                .map_err(|e| corrupt("principal_id", e.to_string()))?,
            workspace_id: WorkspaceId::new(workspace_id)
                .map_err(|e| corrupt("workspace_id", e.to_string()))?,
            state: state_parse(state, SessionState::parse, "session.state")?,
            revision: revision as u64,
            mode: state_parse(mode, SessionMode::parse, "session.mode")?,
            forked_from_session_id: forked_from
                .map(|value| {
                    SessionId::new(value).map_err(|e| corrupt("session_id", e.to_string()))
                })
                .transpose()?,
            archived_at: parse_optional_timestamp(archived_at)?,
            created_at: parse_timestamp(created_at)?,
            updated_at: parse_timestamp(updated_at)?,
        })
    })())
}
