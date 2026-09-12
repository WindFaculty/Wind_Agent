//! Durable storage kernel (G02-01/02/03).
//!
//! Responsibilities:
//! * resolve and create the storage root layout;
//! * acquire single-writer ownership before opening the database;
//! * verify pragmas and integrity, then apply forward-only migrations;
//! * expose a bounded writer queue (unit of work) and a read pool;
//! * own every SQL statement through typed repositories.
//!
//! Authority: SQLite is the only authority for identity, state, lifecycle,
//! sequence, metadata and provenance. Repositories never commit on their own.

pub mod backup;
pub mod bootstrap;
pub mod error;
pub mod fault;
pub mod hash;
pub mod migration;
pub mod ownership;
pub mod paths;
pub mod reader;
pub mod repository;
pub mod tool_repository;
pub mod writer;

pub use bootstrap::{
    configure_reader, configure_writer, inspect_storage, integrity_check, open_reader, open_writer,
    ConnectionSettings, Durability, PragmaReport, StorageInspection,
};
pub use error::StorageError;
pub use fault::{crash_if, FaultPoint, FAULT_ENV};
pub use hash::{canonical_json, payload_hash, sha256_hex};
pub use migration::{AppliedMigration, Migration, MIGRATIONS};
pub use ownership::{OwnerInfo, OwnershipLock};
pub use paths::{StoragePaths, DEFAULT_RUNTIME_DIR};
pub use reader::{ReadConn, ReadPool};
pub use repository::*;
pub use tool_repository::*;
pub use writer::{WriteTx, WriterHandle};

use std::path::PathBuf;

/// Options resolved by the composition root from validated configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageOptions {
    pub durability: Durability,
    pub busy_timeout_ms: u64,
    pub writer_queue_size: u32,
    pub enqueue_timeout_ms: u64,
}

impl Default for StorageOptions {
    fn default() -> Self {
        Self {
            durability: Durability::Normal,
            busy_timeout_ms: 5_000,
            writer_queue_size: 1_024,
            enqueue_timeout_ms: 250,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapReport {
    pub schema_version: u32,
    pub applied_migrations: Vec<u32>,
    pub pragma: PragmaReport,
    pub integrity_check_passed: bool,
}

/// Open storage handle: one writer, many readers, one ownership lock.
pub struct Storage {
    paths: StoragePaths,
    writer: WriterHandle,
    readers: ReadPool,
    ownership: OwnershipLock,
    report: BootstrapReport,
}

impl Storage {
    /// Open (bootstrap if needed) a storage root. Fails closed on ownership
    /// conflicts, corrupt databases, invalid roots and failed migrations.
    pub fn open(
        paths: StoragePaths,
        options: StorageOptions,
        owner: OwnerInfo,
    ) -> Result<Self, StorageError> {
        paths.ensure()?;
        let ownership = OwnershipLock::acquire(&paths.ownership_path(), owner)?;
        let settings = ConnectionSettings {
            durability: options.durability,
            busy_timeout_ms: options.busy_timeout_ms,
        };

        // Bootstrap connection: pragmas, integrity, migration, then close.
        let (mut connection, pragma) = open_writer(&paths.database_path(), settings)?;
        integrity_check(&connection)?;
        let applied = migration::migrate(&mut connection, None)?;
        let schema_version = migration::current_version(&connection)?;
        drop(connection);

        let applied_versions = applied.iter().map(|m| m.version).collect::<Vec<_>>();
        for version in &applied_versions {
            tracing::info!(
                component = "wind-storage",
                event = "migration.applied",
                migration_version = *version as u64,
                "migration applied"
            );
        }

        let writer = WriterHandle::start(
            &paths.database_path(),
            settings,
            options.writer_queue_size,
            options.enqueue_timeout_ms,
        )?;
        let readers = ReadPool::new(paths.database_path(), settings, 4);
        let report = BootstrapReport {
            schema_version,
            applied_migrations: applied_versions,
            pragma,
            integrity_check_passed: true,
        };
        tracing::info!(
            component = "wind-storage",
            event = "storage.opened",
            migration_version = schema_version as u64,
            path = %paths.runtime_root().display()
        );
        Ok(Self {
            paths,
            writer,
            readers,
            ownership,
            report,
        })
    }

    pub fn paths(&self) -> &StoragePaths {
        &self.paths
    }

    pub fn report(&self) -> &BootstrapReport {
        &self.report
    }

    pub fn schema_version(&self) -> u32 {
        self.report.schema_version
    }

    pub fn owner(&self) -> &OwnerInfo {
        self.ownership.owner()
    }

    pub fn queue_depth(&self) -> usize {
        self.writer.queue_depth()
    }

    pub fn writer_committed(&self) -> usize {
        self.writer.committed_transactions()
    }

    pub fn writer_failed(&self) -> usize {
        self.writer.failed_transactions()
    }

    pub fn writer_busy_count(&self) -> usize {
        self.writer.db_busy_count()
    }

    /// Run a unit of work. Nothing outside the closure observes partial state.
    pub fn commit<T, F>(&self, work: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce(&WriteTx<'_>) -> Result<T, StorageError> + Send + 'static,
    {
        self.writer.commit(work)
    }

    /// Run a read-only closure against a pooled connection.
    pub fn read<T, F>(&self, read: F) -> Result<T, StorageError>
    where
        F: FnOnce(&ReadConn<'_>) -> Result<T, StorageError>,
    {
        self.readers.with_connection(read)
    }

    pub fn database_path(&self) -> PathBuf {
        self.paths.database_path()
    }

    /// Stop the writer and release ownership. Idempotent.
    pub fn shutdown(&self) {
        self.writer.shutdown();
    }
}

impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage")
            .field("runtime_root", &self.paths.runtime_root())
            .field("schema_version", &self.report.schema_version)
            .field("queue_depth", &self.queue_depth())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_domain::{PrincipalId, Timestamp};

    fn open(root: &std::path::Path) -> Storage {
        let paths = StoragePaths::from_workspace(root, DEFAULT_RUNTIME_DIR).unwrap();
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("test-generation"),
        )
        .unwrap()
    }

    #[test]
    fn open_bootstraps_and_reopens_without_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let first = open(dir.path());
        assert_eq!(first.schema_version(), migration::latest_version());
        first
            .commit(|tx| {
                PrincipalRepository.upsert(
                    tx,
                    &PrincipalRow {
                        principal_id: PrincipalId::new("prn_a").unwrap(),
                        kind: "local_user".to_string(),
                        display_name: None,
                        created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    },
                )
            })
            .unwrap();
        first.shutdown();
        drop(first);

        let second = open(dir.path());
        let count = second
            .read(|conn| {
                let row = PrincipalRepository.get(conn, &PrincipalId::new("prn_a").unwrap())?;
                Ok(row.is_some())
            })
            .unwrap();
        assert!(count);
        assert!(second.report().applied_migrations.is_empty());
    }

    #[test]
    fn second_writer_is_busy() {
        let dir = tempfile::tempdir().unwrap();
        let first = open(dir.path());
        let paths = StoragePaths::from_workspace(dir.path(), DEFAULT_RUNTIME_DIR).unwrap();
        let second = Storage::open(paths, StorageOptions::default(), OwnerInfo::new("second"));
        assert!(matches!(second, Err(StorageError::Busy(_))));
        drop(first);
    }

    #[test]
    fn foreign_key_violation_is_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open(dir.path());
        let result = storage.commit(|tx| {
            SessionRepository.insert(
                tx,
                &SessionRow {
                    session_id: wind_domain::SessionId::new("ses_orphan").unwrap(),
                    principal_id: PrincipalId::new("prn_missing").unwrap(),
                    workspace_id: wind_domain::WorkspaceId::new("wsp_missing").unwrap(),
                    state: wind_domain::SessionState::Created,
                    revision: 0,
                    mode: wind_domain::SessionMode::New,
                    forked_from_session_id: None,
                    archived_at: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    updated_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )
        });
        assert!(matches!(result, Err(StorageError::Constraint(_))));
    }
}
