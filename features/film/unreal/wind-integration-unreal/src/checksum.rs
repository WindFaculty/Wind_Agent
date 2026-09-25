//! SHA-256 helpers for manifest integrity and sequence identity (WP11).

use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::UnrealError;

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Lowercase hex SHA-256 of the file at `path`.
pub fn sha256_file(path: &Path) -> Result<String, UnrealError> {
    let bytes = std::fs::read(path).map_err(|error| UnrealError::Io {
        message: format!("cannot read {}: {error}", path.display()),
    })?;
    Ok(sha256_hex(&bytes))
}
