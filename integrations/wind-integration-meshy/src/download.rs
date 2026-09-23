//! Downloading and materializing asset bytes.
//!
//! Expired signed CDN URLs are recovered by re-reading task status, never by
//! re-rendering the asset: the create request is never issued here.

use std::path::{Path, PathBuf};

use crate::error::MeshyError;
use crate::hash::sha256_hex;
use crate::manifest::{AssetFile, AssetFileRole};
use crate::transport::{AssetFetcher, AssetUrl, FetchError, MeshyTransport, TaskStatus};

/// Result of materializing one task's outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub files: Vec<AssetFile>,
    /// How many times the task was re-polled to refresh expired URLs.
    pub refreshes: u32,
}

/// Writes asset bytes under a storage root and hashes them.
#[derive(Debug, Clone)]
pub struct AssetDownloader {
    root: PathBuf,
}

impl AssetDownloader {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Download every output of `status`, refreshing expired URLs once per
    /// occurrence. Returns the hashed file records.
    pub fn materialize(
        &self,
        asset_id: &str,
        task_id: &str,
        status: &TaskStatus,
        transport: &dyn MeshyTransport,
        fetcher: &dyn AssetFetcher,
    ) -> Result<DownloadOutcome, MeshyError> {
        let mut urls = status.download_urls();
        if urls.is_empty() {
            return Err(MeshyError::InvalidResponse {
                message: format!("task {task_id} succeeded without any download URL"),
            });
        }

        let mut files = Vec::new();
        let mut refreshes = 0_u32;
        let mut index = 0_usize;
        while index < urls.len() {
            let entry = urls[index].clone();
            match fetcher.fetch(&entry.url) {
                Ok(bytes) => {
                    files.push(self.write_file(asset_id, task_id, &entry, &bytes)?);
                    index += 1;
                }
                Err(error) if error.is_expired() && refreshes == 0 => {
                    refreshes += 1;
                    let fresh = transport.poll(task_id)?;
                    let fresh_urls = fresh.download_urls();
                    if fresh_urls.is_empty() {
                        return Err(MeshyError::Download {
                            url: entry.url,
                            message: "refreshed task status has no download URLs".to_string(),
                        });
                    }
                    urls = fresh_urls;
                }
                Err(error) => {
                    return Err(MeshyError::Download {
                        url: entry.url,
                        message: describe(&error),
                    });
                }
            }
        }

        Ok(DownloadOutcome { files, refreshes })
    }

    fn write_file(
        &self,
        asset_id: &str,
        task_id: &str,
        entry: &AssetUrl,
        bytes: &[u8],
    ) -> Result<AssetFile, MeshyError> {
        let file_name = format!("{}.{}", entry.role, extension_of(&entry.url));
        let dir = self.root.join(asset_id).join(task_id);
        std::fs::create_dir_all(&dir).map_err(|error| MeshyError::Io {
            message: format!("cannot create {}: {error}", dir.display()),
        })?;
        let path = dir.join(&file_name);
        std::fs::write(&path, bytes).map_err(|error| MeshyError::Io {
            message: format!("cannot write {}: {error}", path.display()),
        })?;
        Ok(AssetFile {
            role: role_of(&entry.role),
            relative_path: format!("{asset_id}/{task_id}/{file_name}"),
            sha256: sha256_hex(bytes),
            bytes: bytes.len() as u64,
        })
    }
}

fn role_of(role: &str) -> AssetFileRole {
    if role.starts_with("model") {
        AssetFileRole::Model
    } else if role.starts_with("texture") {
        AssetFileRole::Texture
    } else {
        AssetFileRole::Thumbnail
    }
}

fn extension_of(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let candidate = without_query
        .rsplit('/')
        .next()
        .and_then(|last| last.rsplit_once('.'))
        .map(|(_, ext)| ext)
        .unwrap_or("bin");
    let sanitized: String = candidate
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(5)
        .collect();
    if sanitized.is_empty() {
        "bin".to_string()
    } else {
        sanitized.to_lowercase()
    }
}

fn describe(error: &FetchError) -> String {
    match error {
        FetchError::Expired { status } => {
            format!("URL still expired after refresh (HTTP {status})")
        }
        FetchError::NotFound => "object not found (HTTP 404)".to_string(),
        FetchError::Transport { message } => message.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_is_sanitized() {
        assert_eq!(extension_of("https://x/y/model.glb?token=1"), "glb");
        assert_eq!(extension_of("https://x/y/model"), "bin");
    }

    #[test]
    fn roles_are_classified() {
        assert_eq!(role_of("model_0"), AssetFileRole::Model);
        assert_eq!(role_of("texture_1"), AssetFileRole::Texture);
        assert_eq!(role_of("thumbnail"), AssetFileRole::Thumbnail);
    }
}
