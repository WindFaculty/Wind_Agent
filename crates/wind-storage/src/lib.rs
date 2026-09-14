//! Compatibility bridge (P10).
//!
//! Since P10 the crate no longer owns code: SQLite mechanics live in
//! `wind-platform::database` and the repositories in
//! `wind-adapters::persistence`. Every old import path is re-exported here,
//! explicitly, so callers do not change before P13 removes this crate.

pub use wind_adapters::persistence::{
    require_foreign_key, AgentRepository, AgentRow, AgentRunRepository, AgentRunRow,
    ApprovalDecisionRepository, ApprovalDecisionRow, ApprovalRequestRepository, ApprovalRequestRow,
    ArtifactOrphanRepository, ArtifactRepository, ArtifactRow, CommandIdempotencyRepository,
    EventRepository, EventRow, FileCheckpointRepository, FileCheckpointRow, IdempotencyRow,
    ModelRequestRepository, ModelRequestRow, ModelToolCallRepository, ModelToolCallRow,
    ModelUsageRepository, ModelUsageRow, OrphanRow, PrincipalRepository, PrincipalRow,
    ProcessRegistryRepository, ProcessRegistryRow, SessionRepository, SessionRow,
    SnapshotRepository, SnapshotRow, TaskAttemptRepository, TaskAttemptRow, TaskRepository,
    TaskRow, ToolAttemptRepository, ToolAttemptRow, ToolOperationRepository, ToolOperationRow,
    ToolResultRepository, ToolResultRow, TurnMessageRepository, TurnMessageRow, TurnRepository,
    TurnRow, UsageTotals, VerificationRunRepository, VerificationRunRow, WorkspaceRepository,
    WorkspaceRow,
};
pub use wind_platform::database::{
    canonical_json, configure_reader, configure_writer, crash_if, inspect_storage, integrity_check,
    open_reader, open_writer, payload_hash, sha256_hex, AppliedMigration, BootstrapReport,
    ConnectionSettings, Durability, FaultPoint, Migration, OwnerInfo, OwnershipLock, PragmaReport,
    ReadConn, ReadPool, Storage, StorageError, StorageInspection, StorageOptions, StoragePaths,
    WriteTx, WriterHandle, DEFAULT_RUNTIME_DIR, FAULT_ENV, MIGRATIONS,
};

/// Compatibility module path for the former `wind_storage::bootstrap`.
pub mod bootstrap {
    pub use wind_platform::database::{
        configure_reader, configure_writer, inspect_storage, integrity_check, open_reader,
        open_writer, ConnectionSettings, Durability, PragmaReport, StorageInspection,
    };
}

/// Compatibility module path for the former `wind_storage::backup`.
pub mod backup {
    pub use wind_adapters::persistence::backup::{
        create_backup, inspect_backup, load_manifest, restore_backup, BackupArtifactEntry,
        BackupInspection, BackupManifest, BackupReport, RestoreReport, MANIFEST_FILE,
    };
}

/// Compatibility module path for the former `wind_storage::migration`.
pub mod migration {
    pub use wind_platform::database::migration::{
        applied, checksum, current_version, latest_version, migrate, migration, AppliedMigration,
        Migration, MIGRATIONS, SCHEMA_VERSIONS_TABLE,
    };
}
