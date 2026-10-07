//! Generic SQLite database mechanics (P10).
//!
//! Platform owns *how* a database root is opened, migrated, locked, written
//! and read. It never knows what a `Turn`, `Session`, `ToolCall` or model
//! request is: repositories and their SQL live in the persistence adapters
//! (`wind-adapters::persistence`).

pub mod connection;
pub mod error;
pub mod fault;
pub mod hash;
pub mod integrity;
pub mod migration;
pub mod migrations;
pub mod ownership;
pub mod paths;
pub mod reader;
pub mod store;
pub mod transaction;

pub use connection::{
    configure_reader, configure_writer, open_reader, open_writer, ConnectionSettings, Durability,
    PragmaReport,
};
pub use error::StorageError;
pub use fault::{configured_fault_point, crash_if, FaultPoint, FAULT_ENV};
pub use hash::{canonical_json, payload_hash, sha256_hex};
pub use integrity::{inspect_storage, integrity_check, StorageInspection};
pub use migration::{migration, AppliedMigration, Migration, MIGRATIONS};
pub use ownership::{OwnerInfo, OwnershipLock};
pub use paths::{StoragePaths, DEFAULT_RUNTIME_DIR};
pub use reader::{ReadConn, ReadPool};
pub use store::{BootstrapReport, Storage, StorageOptions};
pub use transaction::{WriteTx, WriterHandle};
