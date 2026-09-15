//! Storage root layout (G02-01).
//!
//! The caller resolves the workspace first and only then derives the storage
//! root; a random `cwd` never becomes authority. The layout is created exactly
//! once per root and reopened idempotently.

use super::error::StorageError;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_RUNTIME_DIR: &str = ".wind";

/// Concrete directories under the storage root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePaths {
    runtime_root: PathBuf,
}

impl StoragePaths {
    /// Resolve a storage root from an already-resolved runtime root. This is a
    /// pure path operation: `ensure()` performs creation.
    pub fn resolve(runtime_root: impl Into<PathBuf>) -> Result<Self, StorageError> {
        let runtime_root = runtime_root.into();
        if runtime_root.as_os_str().is_empty() {
            return Err(StorageError::RootInvalid(
                "runtime root must not be empty".to_string(),
            ));
        }
        if runtime_root.exists() && !runtime_root.is_dir() {
            return Err(StorageError::RootInvalid(format!(
                "{} exists but is not a directory",
                runtime_root.display()
            )));
        }
        Ok(Self { runtime_root })
    }

    /// Resolve `<workspace>/.wind` (or a custom relative runtime subdirectory).
    pub fn from_workspace(
        workspace_root: impl AsRef<Path>,
        runtime_subdir: &str,
    ) -> Result<Self, StorageError> {
        let subdir = runtime_subdir.trim();
        if subdir.is_empty() {
            return Err(StorageError::RootInvalid(
                "runtime subdirectory must not be empty".to_string(),
            ));
        }
        Self::resolve(workspace_root.as_ref().join(subdir))
    }

    pub fn runtime_root(&self) -> &Path {
        &self.runtime_root
    }

    pub fn state_dir(&self) -> PathBuf {
        self.runtime_root.join("state")
    }

    pub fn database_path(&self) -> PathBuf {
        self.state_dir().join("wind.db")
    }

    pub fn ownership_path(&self) -> PathBuf {
        self.runtime_root.join("runtime").join("writer.lock.db")
    }

    pub fn artifacts_dir(&self) -> PathBuf {
        self.runtime_root.join("artifacts")
    }

    pub fn intelligence_dir(&self) -> PathBuf {
        self.runtime_root.join("intelligence")
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.runtime_root.join("snapshots")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.runtime_root.join("backups")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.runtime_root.join("tmp")
    }

    pub fn quarantine_dir(&self) -> PathBuf {
        self.runtime_root.join("quarantine")
    }

    /// Create every directory and fail closed when the location is unusable
    /// (read-only, a file, or denied).
    pub fn ensure(&self) -> Result<(), StorageError> {
        if self.runtime_root.exists() && !self.runtime_root.is_dir() {
            return Err(StorageError::RootInvalid(format!(
                "{} exists but is not a directory",
                self.runtime_root.display()
            )));
        }
        for dir in [
            self.runtime_root.clone(),
            self.state_dir(),
            self.intelligence_dir(),
            self.artifacts_dir(),
            self.snapshots_dir(),
            self.backups_dir(),
            self.tmp_dir(),
            self.runtime_root.join("runtime"),
            self.quarantine_dir(),
        ] {
            fs::create_dir_all(&dir).map_err(|error| {
                StorageError::RootInvalid(format!(
                    "cannot create storage directory {}: {error}",
                    dir.display()
                ))
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_rejects_empty_and_file_roots() {
        assert!(StoragePaths::resolve("").is_err());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        fs::write(&file, b"x").unwrap();
        assert!(StoragePaths::resolve(&file).is_err());
    }

    #[test]
    fn ensure_creates_layout_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_workspace(dir.path(), DEFAULT_RUNTIME_DIR).unwrap();
        paths.ensure().unwrap();
        paths.ensure().unwrap();
        assert!(paths.database_path().starts_with(paths.state_dir()));
        assert!(paths.state_dir().is_dir());
        assert!(paths.intelligence_dir().is_dir());
        assert!(paths.artifacts_dir().is_dir());
        assert!(paths.snapshots_dir().is_dir());
        assert!(paths.backups_dir().is_dir());
        assert!(paths.tmp_dir().is_dir());
        assert!(paths.runtime_root().join("runtime").is_dir());
        assert!(paths.quarantine_dir().is_dir());
    }
}
