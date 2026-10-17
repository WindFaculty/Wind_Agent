//! Disk measurement for the Storage section: real byte/file counts for every
//! product root plus the volume the data drive sits on.
//!
//! Split out of `settings_catalog.rs` to keep that file under the 1000-line
//! gate in `tests/architecture/file_size.rs`.

use super::*;
use wind_platform::filesystem::space::volume_bytes;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageRoot {
    pub key: String,
    pub label: String,
    pub path: String,
    /// `None` when the root does not exist or cannot be read — never `0`.
    pub bytes: Option<u64>,
    pub files: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageReport {
    pub roots: Vec<StorageRoot>,
    pub disk_free_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
    pub measured_at: u64,
}

impl AppCore {
    /// Real disk usage for every product storage root, plus the volume the
    /// data drive sits on. A root that does not exist reports `null`, never 0.
    pub fn settings_storage_report(&self) -> StorageReport {
        let roots: Vec<StorageRoot> = self
            .storage_roots()
            .into_iter()
            .map(|root| {
                let path = root.path;
                let (bytes, files) =
                    dir_usage(&path).map_or((None, None), |(b, f)| (Some(b), Some(f)));
                StorageRoot {
                    key: root.key,
                    label: root.label,
                    path: path.display().to_string(),
                    bytes,
                    files,
                }
            })
            .collect();
        let drive = self.data_drive();
        let (disk_free_bytes, disk_total_bytes) = match volume_bytes(&drive) {
            Some((available, total)) => (Some(available), Some(total)),
            None => (None, None),
        };
        StorageReport {
            roots,
            disk_free_bytes,
            disk_total_bytes,
            measured_at: now_ms(),
        }
    }

    /// The real roots this installation writes to. `recordings` follows the
    /// capture plugin's own resolution (`wind-capture-plugin.rs:174-187`).
    pub(super) fn storage_roots(&self) -> Vec<StorageRootSpec> {
        let layout = ChannelLayout::for_channel(self.channel, &self.base_dir.display().to_string());
        let mut roots = Vec::new();
        if let Some(workspace) = &self.settings.workspace_root {
            roots.push(StorageRootSpec {
                key: "runtime-data".to_string(),
                label: "Runtime data (host)".to_string(),
                path: Path::new(workspace).join(".wind"),
            });
            roots.push(StorageRootSpec {
                key: "assets".to_string(),
                label: "Asset library".to_string(),
                path: Path::new(workspace).join("assets"),
            });
        }
        roots.push(StorageRootSpec {
            key: "desktop-data".to_string(),
            label: "Desktop app data".to_string(),
            path: self.app_data_dir.clone(),
        });
        roots.push(StorageRootSpec {
            key: "artifacts".to_string(),
            label: "Channel artifacts".to_string(),
            path: PathBuf::from(layout.artifact_root),
        });
        roots.push(StorageRootSpec {
            key: "recordings".to_string(),
            label: "Recording output".to_string(),
            path: recordings_root(&self.base_dir),
        });
        roots
    }

    fn data_drive(&self) -> PathBuf {
        if let Some(workspace) = &self.settings.workspace_root {
            let runtime_root = Path::new(workspace).join(".wind");
            if runtime_root.exists() {
                return runtime_root;
            }
            if Path::new(workspace).exists() {
                return PathBuf::from(workspace);
            }
        }
        self.base_dir.clone()
    }
}

pub(super) struct StorageRootSpec {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) path: PathBuf,
}

fn recordings_root(base: &Path) -> PathBuf {
    std::env::var("WIND_CAPTURE_DIR")
        .ok()
        .filter(|dir| !dir.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| base.join("recordings"))
}

/// Recursive byte/file count. `None` when the root does not exist or its top
/// level cannot be read even once — an unreadable root is not "0 bytes".
/// Unreadable entries below the top level are skipped (best-effort walk).
fn dir_usage(root: &Path) -> Option<(u64, u64)> {
    if !root.is_dir() || fs::read_dir(root).is_err() {
        return None;
    }
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                if let Ok(metadata) = entry.metadata() {
                    bytes = bytes.saturating_add(metadata.len());
                    files += 1;
                }
            }
        }
    }
    Some((bytes, files))
}
