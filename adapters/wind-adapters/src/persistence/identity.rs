//! Principals: the local identity rows.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_domain::{PrincipalId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrincipalRow {
    pub principal_id: PrincipalId,
    pub kind: String,
    pub display_name: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PrincipalRepository;

impl PrincipalRepository {
    pub fn upsert(&self, tx: &WriteTx<'_>, row: &PrincipalRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO principals(principal_id, kind, display_name, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(principal_id) DO UPDATE SET
                   kind = excluded.kind,
                   display_name = excluded.display_name",
                rusqlite::params![
                    row.principal_id.as_str(),
                    row.kind,
                    row.display_name,
                    row.created_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &PrincipalId) -> Result<Option<PrincipalRow>> {
        conn.raw()
            .query_row(
                "SELECT principal_id, kind, display_name, created_at FROM principals WHERE principal_id = ?1",
                rusqlite::params![id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(|(id, kind, display_name, created_at)| {
                Ok(PrincipalRow {
                    principal_id: PrincipalId::new(id)
                        .map_err(|e| corrupt("principal_id", e.to_string()))?,
                    kind,
                    display_name,
                    created_at: parse_timestamp(created_at)?,
                })
            })
            .transpose()
    }
}
