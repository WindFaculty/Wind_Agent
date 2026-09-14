//! Single-writer ownership for a storage root (G02-01 §Connection model).
//!
//! Ownership is an OS-level SQLite `BEGIN EXCLUSIVE` on a dedicated lock
//! database kept open for the process lifetime. A crashed process releases the
//! lock automatically when the OS closes its handles, so stale PID files are
//! never trusted for takeover.

use super::error::StorageError;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wind_kernel::Timestamp;

/// Identity of the runtime that owns the storage root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerInfo {
    pub pid: u32,
    pub started_at: Timestamp,
    pub generation: String,
}

impl OwnerInfo {
    pub fn new(generation: impl Into<String>) -> Self {
        Self {
            pid: std::process::id(),
            started_at: Timestamp::now_utc(),
            generation: generation.into(),
        }
    }
}

/// Held lock. Dropping it releases ownership.
pub struct OwnershipLock {
    // A `Mutex` also makes the lock `Sync`; the connection is never queried
    // while the process lives, it only pins the exclusive OS lock.
    _connection: std::sync::Mutex<Connection>,
    path: PathBuf,
    owner: OwnerInfo,
}

impl OwnershipLock {
    /// Acquire exclusive writer ownership, failing fast (`Busy`) when another
    /// runtime already owns the root.
    pub fn acquire(path: &Path, owner: OwnerInfo) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| StorageError::io(parent, error))?;
        }
        let connection = Connection::open(path).map_err(|error| StorageError::io(path, error))?;
        connection
            .busy_timeout(Duration::from_millis(0))
            .map_err(StorageError::from)?;
        connection
            .pragma_update(None, "locking_mode", "EXCLUSIVE")
            .map_err(StorageError::from)?;
        match connection.execute_batch("BEGIN EXCLUSIVE") {
            Ok(()) => {}
            Err(error) => {
                let mapped = StorageError::from(error);
                if matches!(
                    mapped,
                    StorageError::DatabaseBusy | StorageError::Database(_)
                ) {
                    return Err(StorageError::Busy(format!(
                        "another runtime owns {}",
                        path.display()
                    )));
                }
                return Err(mapped);
            }
        }
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS owner(
                   pid INTEGER NOT NULL,
                   started_at TEXT NOT NULL,
                   generation TEXT NOT NULL
                 );
                 DELETE FROM owner;",
            )
            .map_err(StorageError::from)?;
        connection
            .execute(
                "INSERT INTO owner(pid, started_at, generation) VALUES (?1, ?2, ?3)",
                rusqlite::params![
                    owner.pid as i64,
                    owner.started_at.to_rfc3339_utc(),
                    owner.generation
                ],
            )
            .map_err(StorageError::from)?;
        // Commit the owner record while staying in exclusive locking mode: the
        // file locks are retained until the connection closes, but the record
        // is no longer part of an uncommitted transaction (and therefore
        // survives a clean shutdown / is rolled back only on process death).
        connection
            .execute_batch("COMMIT")
            .map_err(StorageError::from)?;
        connection
            .execute_batch("BEGIN EXCLUSIVE")
            .map_err(StorageError::from)?;
        Ok(Self {
            _connection: std::sync::Mutex::new(connection),
            path: path.to_path_buf(),
            owner,
        })
    }

    pub fn owner(&self) -> &OwnerInfo {
        &self.owner
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Best-effort owner read; returns `None` whenever the root is locked.
    pub fn read_owner(path: &Path) -> Option<OwnerInfo> {
        let connection = Connection::open(path).ok()?;
        connection.busy_timeout(Duration::from_millis(50)).ok()?;
        connection
            .query_row(
                "SELECT pid, started_at, generation FROM owner LIMIT 1",
                [],
                |row| {
                    let pid: i64 = row.get(0)?;
                    let started_at: String = row.get(1)?;
                    let generation: String = row.get(2)?;
                    Ok((pid, started_at, generation))
                },
            )
            .ok()
            .map(|(pid, started_at, generation)| OwnerInfo {
                pid: pid as u32,
                started_at: Timestamp::parse(&started_at)
                    .unwrap_or_else(|_| Timestamp::from_unix_seconds(0).unwrap()),
                generation,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_is_busy_until_release() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime/writer.lock.db");
        let first = OwnershipLock::acquire(&path, OwnerInfo::new("gen-1")).unwrap();
        let second = OwnershipLock::acquire(&path, OwnerInfo::new("gen-2"));
        assert!(matches!(second, Err(StorageError::Busy(_))));
        drop(first);
        let owner = OwnershipLock::read_owner(&path).expect("owner record readable after release");
        assert_eq!(owner.generation, "gen-1");
        let third = OwnershipLock::acquire(&path, OwnerInfo::new("gen-3")).unwrap();
        assert_eq!(third.owner().generation, "gen-3");
    }
}
