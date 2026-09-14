//! Read-only storage inspection and integrity verification (G02-01, ADR-004).

use super::error::StorageError;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::time::Duration;

/// Read-only storage inspection for `doctor`: never creates or migrates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageInspection {
    pub database_present: bool,
    pub schema_version: u32,
    pub supported_version: u32,
    pub pending_migrations: u32,
    pub journal_mode: String,
    pub foreign_keys: bool,
    pub integrity_ok: bool,
    pub artifact_metadata_rows: u64,
}

pub fn inspect_storage(
    runtime_root: &Path,
    busy_timeout_ms: u64,
) -> Result<StorageInspection, StorageError> {
    let db_path = runtime_root.join("state").join("wind.db");
    if !db_path.is_file() {
        return Ok(StorageInspection {
            database_present: false,
            schema_version: 0,
            supported_version: super::migration::latest_version(),
            pending_migrations: super::migration::latest_version(),
            journal_mode: "absent".to_string(),
            foreign_keys: false,
            integrity_ok: true,
            artifact_metadata_rows: 0,
        });
    }
    let connection = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(StorageError::from)?;
    connection
        .busy_timeout(Duration::from_millis(busy_timeout_ms))
        .map_err(StorageError::from)?;
    let journal_mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    let foreign_keys: i64 = connection
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    integrity_check(&connection)?;
    let has_versions: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'schema_versions'",
            [],
            |row| row.get(0),
        )
        .map_err(StorageError::from)?;
    let schema_version = if has_versions > 0 {
        let value: Option<i64> = connection
            .query_row("SELECT MAX(version) FROM schema_versions", [], |row| {
                row.get(0)
            })
            .map_err(StorageError::from)?;
        value.unwrap_or(0) as u32
    } else {
        0
    };
    let has_artifacts: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'artifacts'",
            [],
            |row| row.get(0),
        )
        .map_err(StorageError::from)?;
    let artifact_metadata_rows = if has_artifacts > 0 {
        connection
            .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row.get(0))
            .map_err(StorageError::from)?
    } else {
        0
    };
    let supported = super::migration::latest_version();
    Ok(StorageInspection {
        database_present: true,
        schema_version,
        supported_version: supported,
        pending_migrations: supported.saturating_sub(schema_version),
        journal_mode,
        foreign_keys: foreign_keys == 1,
        integrity_ok: true,
        artifact_metadata_rows,
    })
}

/// Full integrity check; any result other than `ok` fails closed.
pub fn integrity_check(connection: &Connection) -> Result<(), StorageError> {
    let result: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    if result == "ok" {
        Ok(())
    } else {
        Err(StorageError::Corrupt(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::connection::{open_writer, ConnectionSettings, Durability};
    use crate::database::paths::StoragePaths;

    #[test]
    fn integrity_check_passes_on_fresh_database() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
        paths.ensure().unwrap();
        let settings = ConnectionSettings {
            durability: Durability::Normal,
            busy_timeout_ms: 5_000,
        };
        let (connection, _) = open_writer(&paths.database_path(), settings).unwrap();
        integrity_check(&connection).unwrap();
    }
}
