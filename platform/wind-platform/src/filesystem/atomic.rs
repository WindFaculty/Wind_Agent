//! Atomic file replacement: the destination either keeps its old bytes or
//! receives the complete new content. Never leaves a partial file behind under
//! the target name. Moved from `wind-workspace` at P09.

use crate::filesystem::FileOperationError;
use std::path::Path;

/// Replace `path` with `bytes` through a temporary file in the same directory.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FileOperationError> {
    let parent = path
        .parent()
        .ok_or_else(|| FileOperationError::AbsoluteOrRooted(path.display().to_string()))?;
    std::fs::create_dir_all(parent).map_err(|error| {
        FileOperationError::Io(format!("cannot create {}: {error}", parent.display()))
    })?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let unique = format!(
        ".{file_name}.wind-tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    );
    let temp = parent.join(unique);
    std::fs::write(&temp, bytes).map_err(|error| {
        FileOperationError::Io(format!("cannot write {}: {error}", temp.display()))
    })?;
    match std::fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            Err(FileOperationError::Io(format!(
                "cannot replace {}: {error}",
                path.display()
            )))
        }
    }
}
