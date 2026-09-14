//! Minimal consistent backup/restore (G02-11, ADR-004 §6).
//!
//! A backup is consistent by construction:
//! * the database is materialized with `VACUUM INTO`, so commits that live in
//!   the WAL are included and no partial transaction can be captured;
//! * every artifact referenced by metadata is copied and hashed;
//! * a manifest records both hashes so restore can prove integrity.
//!
//! Restore always targets a separate storage root; restoring over an active
//! root is refused.

use crate::persistence::artifacts::ArtifactRepository;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use wind_domain::Timestamp;
use wind_platform::database::sha256_hex;
use wind_platform::database::Storage;
use wind_platform::database::StorageError;
use wind_platform::database::StoragePaths;

pub const MANIFEST_FILE: &str = "manifest.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupArtifactEntry {
    pub artifact_id: String,
    pub storage_key: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupManifest {
    pub backup_id: String,
    pub created_at: Timestamp,
    pub schema_version: u32,
    pub database_size: u64,
    pub database_sha256: String,
    pub artifacts: Vec<BackupArtifactEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReport {
    pub backup_id: String,
    pub path: PathBuf,
    pub database_sha256: String,
    pub artifact_count: usize,
    pub total_artifact_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInspection {
    pub manifest: BackupManifest,
    pub database_present: bool,
    pub database_hash_ok: bool,
    pub artifacts_present: usize,
    pub artifacts_hash_ok: usize,
}

impl BackupInspection {
    pub fn is_intact(&self) -> bool {
        self.database_present
            && self.database_hash_ok
            && self.artifacts_present == self.manifest.artifacts.len()
            && self.artifacts_hash_ok == self.manifest.artifacts.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub runtime_root: PathBuf,
    pub schema_version: u32,
    pub artifacts_restored: usize,
    pub sessions: u64,
    pub events: u64,
}

fn file_sha256(path: &Path) -> Result<String, StorageError> {
    let bytes = fs::read(path).map_err(|error| StorageError::io(path, error))?;
    Ok(sha256_hex(&bytes))
}

fn backup_id() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("bkp_{millis}")
}

/// Create a backup under `<runtime_root>/backups/<backup_id>`.
pub fn create_backup(storage: &Storage) -> Result<BackupReport, StorageError> {
    let backups_dir = storage.paths().backups_dir();
    fs::create_dir_all(&backups_dir).map_err(|error| StorageError::io(&backups_dir, error))?;
    let id = backup_id();
    let dir = backups_dir.join(&id);
    fs::create_dir_all(dir.join("state")).map_err(|error| StorageError::io(&dir, error))?;
    fs::create_dir_all(dir.join("artifacts")).map_err(|error| StorageError::io(&dir, error))?;

    // 1. Consistent database image including WAL commits.
    let db_target = dir.join("state").join("wind.db");
    let connection = Connection::open(storage.database_path()).map_err(StorageError::from)?;
    connection
        .execute(
            "VACUUM INTO ?1",
            rusqlite::params![db_target.to_string_lossy()],
        )
        .map_err(StorageError::from)?;
    drop(connection);

    // 2. Copy every artifact referenced by finalized metadata.
    let artifacts = storage.read(|conn| ArtifactRepository.list_all(conn))?;
    let mut entries = Vec::new();
    let mut total_bytes = 0u64;
    for artifact in &artifacts {
        let source = storage.paths().runtime_root().join(&artifact.storage_key);
        if !source.is_file() {
            return Err(StorageError::Corrupt(format!(
                "artifact {} metadata points to missing file {}",
                artifact.artifact_id, artifact.storage_key
            )));
        }
        let target = dir.join(&artifact.storage_key);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| StorageError::io(parent, error))?;
        }
        fs::copy(&source, &target).map_err(|error| StorageError::io(&source, error))?;
        let hash = file_sha256(&target)?;
        if hash != artifact.content_hash {
            return Err(StorageError::Corrupt(format!(
                "artifact {} content hash mismatch during backup",
                artifact.artifact_id
            )));
        }
        total_bytes += artifact.size;
        entries.push(BackupArtifactEntry {
            artifact_id: artifact.artifact_id.to_string(),
            storage_key: artifact.storage_key.clone(),
            size: artifact.size,
            sha256: hash,
        });
    }

    let db_size = fs::metadata(&db_target)
        .map_err(|error| StorageError::io(&db_target, error))?
        .len();
    let manifest = BackupManifest {
        backup_id: id.clone(),
        created_at: Timestamp::now_utc(),
        schema_version: storage.schema_version(),
        database_size: db_size,
        database_sha256: file_sha256(&db_target)?,
        artifacts: entries,
    };
    let manifest_path = dir.join(MANIFEST_FILE);
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|error| StorageError::Invariant(error.to_string()))?;
    fs::write(&manifest_path, json).map_err(|error| StorageError::io(&manifest_path, error))?;

    tracing::info!(
        component = "wind-storage",
        event = "backup.created",
        artifact_count = manifest.artifacts.len() as u64,
        database_size = manifest.database_size,
        "backup created"
    );
    Ok(BackupReport {
        backup_id: id,
        path: dir,
        database_sha256: manifest.database_sha256,
        artifact_count: manifest.artifacts.len(),
        total_artifact_bytes: total_bytes,
    })
}

pub fn load_manifest(backup_dir: &Path) -> Result<BackupManifest, StorageError> {
    let path = backup_dir.join(MANIFEST_FILE);
    let text = fs::read_to_string(&path).map_err(|error| StorageError::io(&path, error))?;
    serde_json::from_str(&text).map_err(|error| {
        StorageError::Corrupt(format!(
            "invalid backup manifest {}: {error}",
            path.display()
        ))
    })
}

/// Verify a backup without restoring it. A damaged backup is rejected.
pub fn inspect_backup(backup_dir: &Path) -> Result<BackupInspection, StorageError> {
    let manifest = load_manifest(backup_dir)?;
    let db = backup_dir.join("state").join("wind.db");
    let database_present = db.is_file();
    let database_hash_ok = database_present && file_sha256(&db)? == manifest.database_sha256;
    let mut artifacts_present = 0;
    let mut artifacts_hash_ok = 0;
    for entry in &manifest.artifacts {
        let path = backup_dir.join(&entry.storage_key);
        if path.is_file() {
            artifacts_present += 1;
            if file_sha256(&path)? == entry.sha256 {
                artifacts_hash_ok += 1;
            }
        }
    }
    Ok(BackupInspection {
        manifest,
        database_present,
        database_hash_ok,
        artifacts_present,
        artifacts_hash_ok,
    })
}

/// Restore a verified backup into a separate storage root.
///
/// `overwrite` must be explicit; an existing database is never replaced
/// silently (ownership of the active root is not this function's business).
pub fn restore_backup(
    backup_dir: &Path,
    runtime_root: &Path,
    overwrite: bool,
) -> Result<RestoreReport, StorageError> {
    let inspection = inspect_backup(backup_dir)?;
    if !inspection.is_intact() {
        return Err(StorageError::Corrupt(format!(
            "backup {} failed integrity verification",
            backup_dir.display()
        )));
    }
    let paths = StoragePaths::resolve(runtime_root)?;
    paths.ensure()?;
    let db_target = paths.database_path();
    if db_target.exists() && !overwrite {
        return Err(StorageError::Busy(format!(
            "{} already contains a database; restore refuses to overwrite",
            runtime_root.display()
        )));
    }

    let db_source = backup_dir.join("state").join("wind.db");
    fs::copy(&db_source, &db_target).map_err(|error| StorageError::io(&db_target, error))?;
    for entry in &inspection.manifest.artifacts {
        let source = backup_dir.join(&entry.storage_key);
        let target = runtime_root.join(&entry.storage_key);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| StorageError::io(parent, error))?;
        }
        fs::copy(&source, &target).map_err(|error| StorageError::io(&target, error))?;
        let hash = file_sha256(&target)?;
        if hash != entry.sha256 {
            return Err(StorageError::Corrupt(format!(
                "restored artifact {} failed hash verification",
                entry.artifact_id
            )));
        }
    }

    // Validate the restored database: integrity, schema and metadata resolve.
    let connection = Connection::open(&db_target).map_err(StorageError::from)?;
    wind_platform::database::integrity_check(&connection)?;
    let schema_version = wind_platform::database::migration::current_version(&connection)?;
    if schema_version > wind_platform::database::migration::latest_version() {
        return Err(StorageError::SchemaTooNew {
            found: schema_version,
            supported: wind_platform::database::migration::latest_version(),
        });
    }
    let mut missing = Vec::new();
    {
        let mut statement = connection
            .prepare("SELECT artifact_id, storage_key FROM artifacts")
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(StorageError::from)?;
        for row in rows {
            let (artifact_id, storage_key) = row.map_err(StorageError::from)?;
            if !runtime_root.join(&storage_key).is_file() {
                missing.push(format!("{artifact_id} -> {storage_key}"));
            }
        }
    }
    if !missing.is_empty() {
        return Err(StorageError::Corrupt(format!(
            "restored artifact metadata has no file: {}",
            missing.join(", ")
        )));
    }
    let sessions: i64 = connection
        .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    let events: i64 = connection
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .map_err(StorageError::from)?;
    drop(connection);

    tracing::info!(
        component = "wind-storage",
        event = "backup.restored",
        migration_version = schema_version as u64,
        artifact_count = inspection.manifest.artifacts.len() as u64,
        "backup restored"
    );
    Ok(RestoreReport {
        runtime_root: runtime_root.to_path_buf(),
        schema_version,
        artifacts_restored: inspection.manifest.artifacts.len(),
        sessions: sessions as u64,
        events: events as u64,
    })
}
