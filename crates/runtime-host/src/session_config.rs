//! Settings of one session that outlive the host process: how the agent gets
//! permission and how many workers may run at the same time.
//!
//! They sit in the scheduler's SQLite file, not in the session log: they are
//! about the host the session runs on, and changing them is not history.

use rusqlite::{Connection, OptionalExtension, params};
use windagent_setting_api::HostPermissionMode;
use windagent_types::SessionId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPermission {
    /// The safety model allows or blocks every action.
    Auto,
    /// Risky actions wait for the user.
    Ask,
    /// Actions that change anything are refused.
    ReadOnly,
}

impl SessionPermission {
    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::ReadOnly => "read_only",
        }
    }

    /// A value written by a newer host is read as the strictest one.
    fn parse(text: &str) -> Self {
        match text {
            "auto" => Self::Auto,
            "ask" => Self::Ask,
            _ => Self::ReadOnly,
        }
    }

    /// Mode of the safety guard. What a read-only session may still do, such
    /// as reading outside the workspace, asks first.
    #[must_use]
    pub fn host_mode(self) -> HostPermissionMode {
        match self {
            Self::Auto => HostPermissionMode::Auto,
            Self::Ask | Self::ReadOnly => HostPermissionMode::Ask,
        }
    }
}

impl From<HostPermissionMode> for SessionPermission {
    fn from(mode: HostPermissionMode) -> Self {
        match mode {
            HostPermissionMode::Auto => Self::Auto,
            HostPermissionMode::Ask => Self::Ask,
            HostPermissionMode::ReadOnly => Self::ReadOnly,
        }
    }
}

/// `None` follows the host settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionConfig {
    pub permission: Option<SessionPermission>,
    pub max_workers: Option<u32>,
}

impl SessionConfig {
    /// This config with the given fields of `change` taken over.
    #[must_use]
    pub fn with(self, change: Self) -> Self {
        Self {
            permission: change.permission.or(self.permission),
            max_workers: change.max_workers.or(self.max_workers),
        }
    }
}

pub(crate) fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_config (
            session_id TEXT PRIMARY KEY,
            permission TEXT,
            max_workers INTEGER
        ) WITHOUT ROWID;",
    )?;
    Ok(())
}

pub(crate) fn load(conn: &Connection, id: &SessionId) -> rusqlite::Result<SessionConfig> {
    let config = conn
        .query_row(
            "SELECT permission, max_workers FROM session_config WHERE session_id=?1",
            params![id.as_str()],
            |row| {
                let permission: Option<String> = row.get(0)?;
                Ok(SessionConfig {
                    permission: permission.as_deref().map(SessionPermission::parse),
                    max_workers: row.get(1)?,
                })
            },
        )
        .optional()?;
    Ok(config.unwrap_or_default())
}

pub(crate) fn save(
    conn: &Connection,
    id: &SessionId,
    config: SessionConfig,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO session_config (session_id, permission, max_workers) VALUES (?1, ?2, ?3)
         ON CONFLICT(session_id) DO UPDATE SET
            permission=excluded.permission, max_workers=excluded.max_workers",
        params![
            id.as_str(),
            config.permission.map(SessionPermission::as_str),
            config.max_workers
        ],
    )?;
    Ok(())
}

pub(crate) fn delete(conn: &Connection, id: &SessionId) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM session_config WHERE session_id=?1",
        params![id.as_str()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_is_kept_changed_and_deleted_per_session() {
        let conn = Connection::open_in_memory().unwrap();
        ensure_schema(&conn).unwrap();
        ensure_schema(&conn).unwrap();
        let (one, two) = (SessionId::from("ses-1"), SessionId::from("ses-2"));
        assert_eq!(load(&conn, &one).unwrap(), SessionConfig::default());

        let first = SessionConfig {
            permission: Some(SessionPermission::ReadOnly),
            max_workers: None,
        };
        save(&conn, &one, first).unwrap();
        save(&conn, &two, SessionConfig::default()).unwrap();
        let both = load(&conn, &one).unwrap().with(SessionConfig {
            permission: None,
            max_workers: Some(2),
        });
        save(&conn, &one, both).unwrap();
        let loaded = load(&conn, &one).unwrap();
        assert_eq!(loaded.permission, Some(SessionPermission::ReadOnly));
        assert_eq!(loaded.max_workers, Some(2));
        assert_eq!(load(&conn, &two).unwrap(), SessionConfig::default());

        delete(&conn, &one).unwrap();
        assert_eq!(load(&conn, &one).unwrap(), SessionConfig::default());
    }

    #[test]
    fn an_unknown_permission_is_read_as_the_strictest() {
        for permission in [
            SessionPermission::Auto,
            SessionPermission::Ask,
            SessionPermission::ReadOnly,
        ] {
            assert_eq!(SessionPermission::parse(permission.as_str()), permission);
        }
        assert_eq!(
            SessionPermission::parse("from_the_future"),
            SessionPermission::ReadOnly
        );
    }
}
