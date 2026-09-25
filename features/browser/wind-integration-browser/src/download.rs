//! Download path policy and receipt (FND-07).
//!
//! A download is an external effect: it writes bytes to a path. The path is
//! validated against an explicit scope before the backend touches the disk, and
//! the completed download produces a real receipt (destination, byte count and
//! content digest) instead of a synthesized reference.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use wind_kernel::Timestamp;

use crate::backend::Download;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DownloadPolicyError {
    #[error("download destination is empty")]
    Empty,
    #[error("download destination {dest:?} escapes the allowed root")]
    EscapesRoot { dest: String },
    #[error("download extension {extension:?} is not allowed")]
    DisallowedExtension { extension: String },
}

/// Where a download may write and which file extensions are acceptable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadPolicy {
    allowed_root: Option<PathBuf>,
    allowed_extensions: Vec<String>,
}

impl DownloadPolicy {
    /// No root scope: only empty paths and parent-directory traversal are
    /// rejected. Prefer [`DownloadPolicy::scoped`] in production.
    pub fn unscoped() -> Self {
        Self {
            allowed_root: None,
            allowed_extensions: Vec::new(),
        }
    }

    /// Restrict downloads to `root` and, when non-empty, to `extensions`
    /// (compared case-insensitively, with or without the leading dot).
    pub fn scoped(root: impl Into<PathBuf>, extensions: &[&str]) -> Self {
        Self {
            allowed_root: Some(root.into()),
            allowed_extensions: extensions
                .iter()
                .map(|extension| extension.trim_start_matches('.').to_ascii_lowercase())
                .collect(),
        }
    }

    pub fn allowed_root(&self) -> Option<&Path> {
        self.allowed_root.as_deref()
    }

    /// Validate and resolve a destination to an absolute, in-scope path.
    pub fn validate(&self, dest: &str) -> Result<PathBuf, DownloadPolicyError> {
        let trimmed = dest.trim();
        if trimmed.is_empty() {
            return Err(DownloadPolicyError::Empty);
        }
        let candidate = Path::new(trimmed);
        let base = self
            .allowed_root
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            base.join(candidate)
        };
        let resolved = normalize(&joined).ok_or_else(|| DownloadPolicyError::EscapesRoot {
            dest: dest.to_string(),
        })?;

        if let Some(root) = &self.allowed_root {
            let root = normalize(root).unwrap_or_else(|| root.clone());
            if !resolved.starts_with(&root) {
                return Err(DownloadPolicyError::EscapesRoot {
                    dest: dest.to_string(),
                });
            }
        }

        if !self.allowed_extensions.is_empty() {
            let extension = resolved
                .extension()
                .and_then(|value| value.to_str())
                .map(|value| value.to_ascii_lowercase());
            let allowed = extension
                .as_deref()
                .is_some_and(|value| self.allowed_extensions.iter().any(|entry| entry == value));
            if !allowed {
                return Err(DownloadPolicyError::DisallowedExtension {
                    extension: extension.unwrap_or_default(),
                });
            }
        }

        Ok(resolved)
    }
}

impl Default for DownloadPolicy {
    fn default() -> Self {
        Self::scoped(
            std::env::temp_dir().join("windagent-browser-downloads"),
            &[],
        )
    }
}

/// Lexically normalize a path without touching the filesystem. Returns `None`
/// when a parent-directory component would escape the path root.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Some(normalized)
}

/// Terminal status of one download attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DownloadStatus {
    Completed,
}

/// A real download receipt: what was fetched, where it landed, and a digest the
/// caller can verify.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadReceipt {
    pub url: String,
    pub dest: String,
    pub artifact_id: String,
    pub bytes: u64,
    pub sha256: String,
    pub status: DownloadStatus,
    pub observed_at: Timestamp,
}

impl DownloadReceipt {
    /// Build a receipt from a completed download.
    pub fn from_download(url: &str, download: &Download, observed_at: Timestamp) -> Self {
        Self {
            url: url.to_string(),
            dest: download.dest.clone(),
            artifact_id: download.artifact.artifact_id.clone(),
            bytes: download.bytes,
            sha256: download.sha256.clone(),
            status: DownloadStatus::Completed,
            observed_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_policy_rejects_traversal_and_foreign_roots() {
        let policy = DownloadPolicy::scoped("D:/wind/downloads", &["json", "pdf"]);
        assert!(policy.validate("report.json").is_ok());
        assert!(policy.validate("D:/wind/downloads/report.pdf").is_ok());
        assert!(matches!(
            policy.validate("../escape.json"),
            Err(DownloadPolicyError::EscapesRoot { .. })
        ));
        assert!(matches!(
            policy.validate("D:/elsewhere/report.json"),
            Err(DownloadPolicyError::EscapesRoot { .. })
        ));
        assert!(matches!(
            policy.validate("report.exe"),
            Err(DownloadPolicyError::DisallowedExtension { .. })
        ));
        assert!(matches!(
            policy.validate("   "),
            Err(DownloadPolicyError::Empty)
        ));
    }

    #[test]
    fn unscoped_policy_still_blocks_traversal() {
        let policy = DownloadPolicy::unscoped();
        assert!(policy.validate("report.json").is_ok());
        assert!(policy.validate("../../etc/passwd").is_err());
    }

    #[test]
    fn default_policy_is_scoped() {
        let policy = DownloadPolicy::default();
        let root = policy.allowed_root().unwrap();
        assert!(root.ends_with("windagent-browser-downloads"));
        assert!(policy
            .validate(root.join("report.json").to_str().unwrap())
            .is_ok());
        assert!(policy
            .validate(
                root.parent()
                    .unwrap()
                    .join("outside.json")
                    .to_str()
                    .unwrap(),
            )
            .is_err());
    }
}
