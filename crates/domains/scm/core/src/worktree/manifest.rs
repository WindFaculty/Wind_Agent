//! What a worktree was given, recorded beside its folder so that every link can
//! be taken away before the folder is deleted.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windagent_platform::link::unlink_link;

use super::SetupState;
use super::config::{WorktreeConfigWarning, normalize_entry_path};

pub(super) const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WorktreeManifest {
    pub version: u32,
    #[serde(default)]
    pub worktree_id: String,
    #[serde(default)]
    pub main_root: String,
    /// Đường tương đối của các junction/symlink đã tạo trong worktree.
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub copies: Vec<String>,
    #[serde(default)]
    pub setup_state: SetupState,
    #[serde(default)]
    pub setup_log_tail: Option<String>,
    #[serde(default)]
    pub warnings: Vec<WorktreeConfigWarning>,
}

/// Tệp trạng thái nằm cạnh thư mục worktree, ngoài cây worktree để agent
/// không sửa được và để không lọt vào snapshot/diff.
pub fn manifest_path(worktree_path: &Path) -> PathBuf {
    let parent = worktree_path.parent().unwrap_or_else(|| Path::new("."));
    let name = worktree_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("worktree");
    parent.join(format!("{name}.worktree-state.json"))
}

pub(super) fn write_manifest(
    worktree_path: &Path,
    manifest: &WorktreeManifest,
) -> Result<(), String> {
    let path = manifest_path(worktree_path);
    let bytes = serde_json::to_vec_pretty(manifest).map_err(|error| error.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|error| error.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        error.to_string()
    })
}

/// Reads the manifest strictly: `Ok(None)` when the file does not exist,
/// `Err` when it exists but cannot be read or parsed (FIX-3: a corrupt
/// manifest must stop removal instead of skipping the unlink step).
pub(super) fn read_manifest_strict(
    worktree_path: &Path,
) -> Result<Option<WorktreeManifest>, String> {
    let path = manifest_path(worktree_path);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Không đọc được tệp trạng thái worktree {}: {error}",
                path.display()
            ));
        }
    };
    serde_json::from_str::<WorktreeManifest>(&text)
        .map(Some)
        .map_err(|error| {
            format!(
                "Tệp trạng thái worktree {} bị hỏng: {error}",
                path.display()
            )
        })
}

fn read_manifest(worktree_path: &Path) -> Option<WorktreeManifest> {
    read_manifest_strict(worktree_path).ok().flatten()
}

/// Thông tin worktree đọc lại từ tệp trạng thái (cho `open_existing_worktree`).
#[derive(Debug, Clone, Default)]
pub struct WorktreeMeta {
    pub setup_state: SetupState,
    pub setup_log_tail: Option<String>,
    pub warnings: Vec<WorktreeConfigWarning>,
}

pub fn load_meta(worktree_path: &Path) -> WorktreeMeta {
    match read_manifest(worktree_path) {
        Some(manifest) => WorktreeMeta {
            setup_state: manifest.setup_state,
            setup_log_tail: manifest.setup_log_tail,
            warnings: manifest.warnings,
        },
        None => WorktreeMeta::default(),
    }
}

pub(super) fn unlink_manifest_links(worktree_root: &Path) -> Result<Vec<String>, String> {
    let Some(manifest) = read_manifest_strict(worktree_root)? else {
        return Ok(Vec::new());
    };
    let mut removed = Vec::new();
    for rel in &manifest.links {
        // Kiểm tra lại đường trong tệp trạng thái (phòng thủ: không cho `..`
        // hay đường tuyệt đối thoát khỏi cây worktree).
        let Ok(normalized) = normalize_entry_path(rel) else {
            continue;
        };
        let destination = worktree_root.join(&normalized);
        if unlink_link(&destination)
            .map_err(|error| format!("Không gỡ được liên kết {normalized}: {error}"))?
        {
            removed.push(normalized);
        }
    }
    Ok(removed)
}
