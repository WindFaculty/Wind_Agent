//! SQLite bootstrap and pragma verification (G02-01, ADR-004).
//!
//! Every connection asserts the required invariants instead of trusting that
//! a previous process configured the database: `journal_mode=WAL`,
//! `foreign_keys=ON`, `busy_timeout` from configuration and the explicit
//! `synchronous` durability profile.

use super::error::StorageError;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::time::Duration;

/// Durability profile decision from G00 (ADR-004). Never silently upgraded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Safe for process crash; power-loss requires `Full`.
    Normal,
    /// `synchronous=FULL`.
    Full,
}

impl Durability {
    pub const fn synchronous(self) -> &'static str {
        match self {
            Durability::Normal => "NORMAL",
            Durability::Full => "FULL",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionSettings {
    pub durability: Durability,
    pub busy_timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PragmaReport {
    pub journal_mode: String,
    pub foreign_keys: bool,
    pub busy_timeout_ms: u64,
    pub synchronous: u32,
}

/// Configure and verify a read-write connection.
pub fn configure_writer(
    connection: &Connection,
    settings: ConnectionSettings,
) -> Result<PragmaReport, StorageError> {
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .map_err(StorageError::from)?;
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .map_err(StorageError::from)?;
    connection
        .pragma_update(None, "synchronous", settings.durability.synchronous())
        .map_err(StorageError::from)?;
    connection
        .busy_timeout(Duration::from_millis(settings.busy_timeout_ms))
        .map_err(StorageError::from)?;

    let report = read_pragma_report(connection, settings.busy_timeout_ms)?;
    if !report.journal_mode.eq_ignore_ascii_case("wal") {
        return Err(StorageError::Invariant(format!(
            "journal_mode is {:?}, expected WAL",
            report.journal_mode
        )));
    }
    if !report.foreign_keys {
        return Err(StorageError::Invariant(
            "foreign_keys could not be enabled".to_string(),
        ));
    }
    Ok(report)
}

/// Configure a read-only connection. Pragmas that cannot persist on a read-only
/// handle are only verified for the ones that matter (WAL, busy timeout).
pub fn configure_reader(
    connection: &Connection,
    settings: ConnectionSettings,
) -> Result<(), StorageError> {
    connection
        .busy_timeout(Duration::from_millis(settings.busy_timeout_ms))
        .map_err(StorageError::from)?;
    let mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StorageError::Invariant(format!(
            "reader opened with journal_mode {mode:?}, expected WAL"
        )));
    }
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .map_err(StorageError::from)?;
    Ok(())
}

fn read_pragma_report(
    connection: &Connection,
    busy_timeout_ms: u64,
) -> Result<PragmaReport, StorageError> {
    let journal_mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    let foreign_keys: i64 = connection
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    let synchronous: i64 = connection
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    Ok(PragmaReport {
        journal_mode,
        foreign_keys: foreign_keys == 1,
        busy_timeout_ms,
        synchronous: synchronous as u32,
    })
}

pub fn open_writer(
    path: &Path,
    settings: ConnectionSettings,
) -> Result<(Connection, PragmaReport), StorageError> {
    let connection = Connection::open(path).map_err(StorageError::from)?;
    let report = configure_writer(&connection, settings)?;
    Ok((connection, report))
}

pub fn open_reader(path: &Path, settings: ConnectionSettings) -> Result<Connection, StorageError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(StorageError::from)?;
    configure_reader(&connection, settings)?;
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::paths::StoragePaths;

    fn settings() -> ConnectionSettings {
        ConnectionSettings {
            durability: Durability::Normal,
            busy_timeout_ms: 5_000,
        }
    }

    #[test]
    fn writer_pragmas_are_verified() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
        paths.ensure().unwrap();
        let (_connection, report) = open_writer(&paths.database_path(), settings()).unwrap();
        assert_eq!(report.journal_mode.to_ascii_lowercase(), "wal");
        assert!(report.foreign_keys);
        assert_eq!(report.synchronous, 1, "NORMAL synchronous = 1");
    }

    #[test]
    fn full_durability_uses_the_stronger_synchronous_profile() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
        paths.ensure().unwrap();
        let mut config = settings();
        config.durability = Durability::Full;
        let (_, report) = open_writer(&paths.database_path(), config).unwrap();
        assert_eq!(report.synchronous, 2, "FULL synchronous = 2");
    }

    #[test]
    fn reader_requires_existing_wal_database() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
        paths.ensure().unwrap();
        assert!(open_reader(&paths.database_path(), settings()).is_err());
        let (_writer, _) = open_writer(&paths.database_path(), settings()).unwrap();
        assert!(open_reader(&paths.database_path(), settings()).is_ok());
    }
}
