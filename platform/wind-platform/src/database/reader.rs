//! Concurrent read connections (G02-01). WAL allows readers to observe only
//! committed state while the single writer is busy.

use super::connection::{open_reader, ConnectionSettings};
use super::error::StorageError;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::Mutex;

/// Opaque read connection token used by repositories.
pub struct ReadConn<'a> {
    pub(crate) connection: &'a Connection,
}

impl<'a> ReadConn<'a> {
    pub(crate) fn new(connection: &'a Connection) -> Self {
        Self { connection }
    }

    /// Underlying SQLite handle (storage adapters and storage integration
    /// tests only).
    pub fn raw(&self) -> &Connection {
        self.connection
    }
}

/// Small idle pool of read-only connections. Readers never block the writer
/// and never see uncommitted mutations.
pub struct ReadPool {
    path: PathBuf,
    settings: ConnectionSettings,
    idle: Mutex<Vec<Connection>>,
    max_idle: usize,
}

impl ReadPool {
    pub fn new(path: PathBuf, settings: ConnectionSettings, max_idle: usize) -> Self {
        Self {
            path,
            settings,
            idle: Mutex::new(Vec::new()),
            max_idle: max_idle.max(1),
        }
    }

    pub fn with_connection<T>(
        &self,
        read: impl FnOnce(&ReadConn<'_>) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let connection = self.checkout()?;
        let result = read(&ReadConn::new(&connection));
        self.checkin(connection);
        result
    }

    fn checkout(&self) -> Result<Connection, StorageError> {
        if let Some(connection) = self.idle.lock().expect("read pool poisoned").pop() {
            return Ok(connection);
        }
        open_reader(&self.path, self.settings)
    }

    fn checkin(&self, connection: Connection) {
        let mut idle = self.idle.lock().expect("read pool poisoned");
        if idle.len() < self.max_idle {
            idle.push(connection);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::connection::Durability;
    use crate::database::migration;
    use crate::database::paths::StoragePaths;

    #[test]
    fn readers_see_only_committed_state() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
        paths.ensure().unwrap();

        let settings = ConnectionSettings {
            durability: Durability::Normal,
            busy_timeout_ms: 1_000,
        };
        let (mut connection, _) =
            crate::database::connection::open_writer(&paths.database_path(), settings).unwrap();
        migration::migrate(&mut connection, None).unwrap();
        drop(connection);
        let pool = ReadPool::new(paths.database_path(), settings, 4);
        let count_before = pool
            .with_connection(|conn| {
                conn.connection
                    .query_row("SELECT COUNT(*) FROM principals", [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(StorageError::from)
            })
            .unwrap();
        assert_eq!(count_before, 0);

        // An open uncommitted write transaction must stay invisible.
        let mut writer = Connection::open(paths.database_path()).unwrap();
        let tx = writer
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx.execute(
            "INSERT INTO principals(principal_id, kind, created_at)
             VALUES ('prn_uncommitted', 'local_user', '2026-09-11T00:00:00Z')",
            [],
        )
        .unwrap();
        let count_during = pool
            .with_connection(|conn| {
                conn.connection
                    .query_row("SELECT COUNT(*) FROM principals", [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(StorageError::from)
            })
            .unwrap();
        assert_eq!(count_during, 0, "reader must not see uncommitted mutation");
        tx.commit().unwrap();
        let count_after = pool
            .with_connection(|conn| {
                conn.connection
                    .query_row("SELECT COUNT(*) FROM principals", [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(StorageError::from)
            })
            .unwrap();
        assert_eq!(count_after, 1);
    }
}
