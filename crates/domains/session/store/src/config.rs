//! Settings of one session that outlive the host process: how the agent gets
//! permission and how many workers may run at the same time.
//!
//! They are not in the session log: they are about the host the session runs
//! on, and changing them is not history.

use std::sync::Arc;

use windagent_db::rusqlite::{OptionalExtension, params};
use windagent_db::{Db, DbResult, Migration};
use windagent_setting_api::HostPermissionMode;
use windagent_types::SessionId;

const MIGRATIONS: &[Migration] = &[Migration::sql(
    1,
    "
CREATE TABLE session_config (
    session_id TEXT PRIMARY KEY,
    permission TEXT,
    max_workers INTEGER
) WITHOUT ROWID;
",
)];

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

pub struct SessionConfigStore {
    db: Arc<Db>,
}

impl SessionConfigStore {
    pub fn open(db: Arc<Db>) -> DbResult<Self> {
        db.migrate("session_config", MIGRATIONS)?;
        Ok(Self { db })
    }

    /// The default when nothing was saved for this session.
    pub fn load(&self, id: &SessionId) -> DbResult<SessionConfig> {
        self.db.read(|conn| {
            let config = conn
                .query_row(
                    "SELECT permission, max_workers FROM session_config WHERE session_id=?1",
                    [id.as_str()],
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
        })
    }

    pub fn save(&self, id: &SessionId, config: SessionConfig) -> DbResult<()> {
        self.db.read(|conn| {
            conn.execute(
                "INSERT INTO session_config (session_id, permission, max_workers) \
                 VALUES (?1, ?2, ?3) \
                 ON CONFLICT(session_id) DO UPDATE SET \
                 permission=excluded.permission, max_workers=excluded.max_workers",
                params![
                    id.as_str(),
                    config.permission.map(SessionPermission::as_str),
                    config.max_workers
                ],
            )?;
            Ok(())
        })
    }

    pub fn delete(&self, id: &SessionId) -> DbResult<()> {
        self.db.read(|conn| {
            conn.execute(
                "DELETE FROM session_config WHERE session_id=?1",
                [id.as_str()],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_is_kept_changed_and_deleted_per_session() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(dir.path().join("library.db")).unwrap());
        let store = SessionConfigStore::open(db).unwrap();
        let (one, two) = (SessionId::from("ses-1"), SessionId::from("ses-2"));
        assert_eq!(store.load(&one).unwrap(), SessionConfig::default());

        let first = SessionConfig {
            permission: Some(SessionPermission::ReadOnly),
            max_workers: None,
        };
        store.save(&one, first).unwrap();
        store.save(&two, SessionConfig::default()).unwrap();
        let both = store.load(&one).unwrap().with(SessionConfig {
            permission: None,
            max_workers: Some(2),
        });
        store.save(&one, both).unwrap();
        let loaded = store.load(&one).unwrap();
        assert_eq!(loaded.permission, Some(SessionPermission::ReadOnly));
        assert_eq!(loaded.max_workers, Some(2));
        assert_eq!(store.load(&two).unwrap(), SessionConfig::default());

        store.delete(&one).unwrap();
        assert_eq!(store.load(&one).unwrap(), SessionConfig::default());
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
