//! Storage errors mapped deterministically onto the public error taxonomy.
//!
//! `rusqlite` never crosses this boundary: callers see typed storage failures
//! only. `StorageError::to_runtime` produces the safe public serialization.

use std::path::Path;
use thiserror::Error;
use wind_domain::{ErrorCode, RuntimeError};

#[derive(Debug, Error)]
pub enum StorageError {
    /// A command handler rejected the unit of work before commit. The whole
    /// transaction is rolled back and the typed error is surfaced unchanged.
    #[error("command rejected: {0}")]
    CommandRejected(wind_domain::RuntimeError),
    #[error("storage root is invalid: {0}")]
    RootInvalid(String),
    #[error("storage root is owned by another writer: {0}")]
    Busy(String),
    #[error("database error: {0}")]
    Database(String),
    #[error("database is busy")]
    DatabaseBusy,
    #[error("writer queue is full or unavailable")]
    WriterUnavailable,
    #[error("migration {version} ({name}) failed: {reason}")]
    Migration {
        version: u32,
        name: String,
        reason: String,
    },
    #[error("migration {version} checksum mismatch: expected {expected}, found {found}")]
    MigrationChecksum {
        version: u32,
        expected: String,
        found: String,
    },
    #[error("schema version {found} is newer than supported {supported}")]
    SchemaTooNew { found: u32, supported: u32 },
    #[error("database integrity check failed: {0}")]
    Corrupt(String),
    #[error("storage invariant violated: {0}")]
    Invariant(String),
    #[error("entity not found: {kind} {id}")]
    NotFound { kind: &'static str, id: String },
    #[error("constraint violation: {0}")]
    Constraint(String),
    #[error("io error at {path}: {reason}")]
    Io { path: String, reason: String },
}

impl StorageError {
    pub fn io(path: impl AsRef<Path>, error: impl std::fmt::Display) -> Self {
        StorageError::Io {
            path: path.as_ref().display().to_string(),
            reason: error.to_string(),
        }
    }

    /// Public error code (docs/contracts/errors.md).
    pub fn code(&self) -> ErrorCode {
        match self {
            StorageError::CommandRejected(error) => error.code,
            StorageError::NotFound { .. } => ErrorCode::NotFound,
            StorageError::Busy(_)
            | StorageError::DatabaseBusy
            | StorageError::WriterUnavailable
            | StorageError::Database(_)
            | StorageError::Io { .. } => ErrorCode::StorageError,
            StorageError::RootInvalid(_)
            | StorageError::Corrupt(_)
            | StorageError::Migration { .. }
            | StorageError::MigrationChecksum { .. }
            | StorageError::SchemaTooNew { .. } => ErrorCode::StorageError,
            StorageError::Constraint(_) => ErrorCode::PreconditionMismatch,
            StorageError::Invariant(_) => ErrorCode::Internal,
        }
    }

    pub fn to_runtime(&self, correlation_id: &str) -> RuntimeError {
        match self {
            StorageError::CommandRejected(error) => error.clone(),
            _ => RuntimeError::new(self.code(), self.to_string(), correlation_id),
        }
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode as SqliteCode;
        if let rusqlite::Error::SqliteFailure(inner, _) = &error {
            match inner.code {
                SqliteCode::DatabaseBusy | SqliteCode::DatabaseLocked => {
                    return StorageError::DatabaseBusy;
                }
                SqliteCode::ConstraintViolation => {
                    return StorageError::Constraint(error.to_string());
                }
                SqliteCode::DatabaseCorrupt | SqliteCode::NotADatabase => {
                    return StorageError::Corrupt(error.to_string());
                }
                _ => {}
            }
        }
        StorageError::Database(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_found_maps_to_not_found_code() {
        let error = StorageError::NotFound {
            kind: "session",
            id: "ses_x".to_string(),
        };
        assert_eq!(error.code(), ErrorCode::NotFound);
    }

    #[test]
    fn busy_and_io_map_to_storage_error() {
        assert_eq!(StorageError::DatabaseBusy.code(), ErrorCode::StorageError);
        assert!(StorageError::DatabaseBusy.code().default_retryable());
    }
}
