//! Artifact and backup facade: atomic writes, integrity inspection, orphan
//! reconciliation and database+artifact backup/restore.

use crate::bootstrap::error::AppError;
use crate::composition::core_modules::RuntimeCore;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wind_adapters::filesystem::{ArtifactInspection, ArtifactView, OrphanScanReport, WriteRequest};
use wind_adapters::persistence::backup::{self, BackupInspection, BackupReport, RestoreReport};
use wind_kernel::{ArtifactId, SessionId, TurnId};

/// Runtime facade for artifacts and backups.
pub struct ArtifactFacade {
    core: Arc<RuntimeCore>,
}

impl ArtifactFacade {
    pub(crate) fn new(core: Arc<RuntimeCore>) -> Self {
        Self { core }
    }

    /// Finalize an artifact (atomic write + metadata + durable event).
    pub fn put(
        &self,
        session_id: &SessionId,
        turn_id: Option<TurnId>,
        kind: &str,
        mime_type: Option<&str>,
        provenance: Option<&str>,
        bytes: Vec<u8>,
    ) -> Result<ArtifactView, AppError> {
        Ok(self.core.artifacts.write(WriteRequest {
            session_id: session_id.clone(),
            turn_id,
            kind: kind.to_string(),
            mime_type: mime_type.map(str::to_string),
            provenance: provenance.map(str::to_string),
            correlation_id: self.core.correlation_id.clone(),
            bytes,
        })?)
    }

    pub fn inspect(&self, artifact_id: &ArtifactId) -> Result<ArtifactInspection, AppError> {
        Ok(self.core.artifacts.inspect(artifact_id)?)
    }

    pub fn scan_orphans(&self) -> Result<OrphanScanReport, AppError> {
        Ok(self.core.artifacts.scan_orphans()?)
    }

    pub fn backup_create(&self) -> Result<BackupReport, AppError> {
        Ok(backup::create_backup(&self.core.storage)?)
    }

    pub fn backup_inspect(&self, backup_dir: &Path) -> Result<BackupInspection, AppError> {
        Ok(backup::inspect_backup(backup_dir)?)
    }

    pub fn backup_restore(
        &self,
        backup_dir: &Path,
        target_runtime_root: &Path,
        overwrite: bool,
    ) -> Result<RestoreReport, AppError> {
        Ok(backup::restore_backup(
            backup_dir,
            target_runtime_root,
            overwrite,
        )?)
    }

    /// Existing backup directories under the runtime root, oldest first.
    pub fn latest_backups(&self) -> Result<Vec<PathBuf>, AppError> {
        let dir = self.core.storage.paths().backups_dir();
        let mut entries = Vec::new();
        if let Ok(read) = std::fs::read_dir(&dir) {
            for entry in read.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join(backup::MANIFEST_FILE).is_file() {
                    entries.push(path);
                }
            }
        }
        entries.sort();
        Ok(entries)
    }
}
