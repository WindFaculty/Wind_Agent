//! The production render-engine probe for the Film Studio Shooting surface
//! (desktop/11-film-unreal).
//!
//! [`UnrealEngineProbe`] answers `ShootingView.engineStatus` from real machine
//! facts: `wind_integration_unreal::discover()` locates a locked 5.8.x engine
//! (`UnrealEditor-Cmd.exe` + `Engine/Build/Build.version`), and the project is
//! resolved from `WIND_UNREAL_PROJECT` or a bounded `.uproject` scan of the
//! workspace. Both must exist before the status is `available`, because a
//! render without a project would be refused by the plugin anyway.
//!
//! The verdict is cached for [`PROBE_TTL`] rather than forever: an engine
//! installed or a project created during a session becomes visible without a
//! restart, while a UI that refetches `film_shooting_get` does not rescan the
//! workspace on every poll.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use wind_adapters::film::{RenderEngineProbe, RenderEngineStatus};
use wind_integration_unreal::{discover, UnrealDiscovery, LOCKED_VERSION_LABEL};

/// How long one discovery answer is reused.
pub const PROBE_TTL: Duration = Duration::from_secs(30);

/// How deep the `.uproject` scan walks below the workspace root.
const PROJECT_SCAN_DEPTH: u32 = 3;

/// Directories never scanned for a project.
const SKIP_DIRS: [&str; 5] = [".git", ".wind", "target", "node_modules", ".venv"];

pub struct UnrealEngineProbe {
    workspace_root: PathBuf,
    cached: Mutex<Option<(Instant, RenderEngineStatus)>>,
}

impl UnrealEngineProbe {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            cached: Mutex::new(None),
        }
    }

    fn measure(&self) -> RenderEngineStatus {
        match discover() {
            UnrealDiscovery::Found(install) => match self.resolve_project() {
                Some(project) => RenderEngineStatus::available(
                    format!(
                        "unreal {} at {} (project {})",
                        install.version_label(),
                        install.executable().display(),
                        project.display()
                    ),
                    project.display().to_string(),
                ),
                None => RenderEngineStatus::unavailable(format!(
                    "Unreal {} was found at {}, but no .uproject was resolved: set \
                     WIND_UNREAL_PROJECT or keep the project within {PROJECT_SCAN_DEPTH} \
                     levels of {}",
                    install.version_label(),
                    install.executable().display(),
                    self.workspace_root.display()
                )),
            },
            UnrealDiscovery::Locked { install } => RenderEngineStatus::unavailable(format!(
                "unreal {} at {} is outside the locked {LOCKED_VERSION_LABEL} series",
                install.version_label(),
                install.executable().display()
            )),
            UnrealDiscovery::Absent => RenderEngineStatus::unavailable(
                "no Unreal Engine 5.8 installation was found: no UnrealEditor-Cmd.exe with a \
                 matching Engine/Build/Build.version under C:\\Program Files\\Epic Games, \
                 UNREAL_ENGINE_PATH or PATH",
            ),
        }
    }

    /// `WIND_UNREAL_PROJECT` wins; otherwise the shallowest `.uproject` in the
    /// workspace (sorted, so the answer is deterministic).
    fn resolve_project(&self) -> Option<PathBuf> {
        if let Ok(explicit) = std::env::var("WIND_UNREAL_PROJECT") {
            let path = PathBuf::from(explicit.trim());
            if path.is_file() {
                return Some(path);
            }
        }
        find_uproject(&self.workspace_root, PROJECT_SCAN_DEPTH)
    }
}

impl RenderEngineProbe for UnrealEngineProbe {
    fn probe(&self) -> RenderEngineStatus {
        let mut guard = match self.cached.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some((measured_at, status)) = guard.as_ref() {
            if measured_at.elapsed() < PROBE_TTL {
                return status.clone();
            }
        }
        let status = self.measure();
        *guard = Some((Instant::now(), status.clone()));
        status
    }
}

fn find_uproject(root: &Path, depth: u32) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for entry in &entries {
        if entry.is_file()
            && entry
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("uproject"))
        {
            return Some(entry.clone());
        }
    }
    if depth == 0 {
        return None;
    }
    for entry in &entries {
        if !entry.is_dir() {
            continue;
        }
        let name = entry
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        if let Some(found) = find_uproject(entry, depth - 1) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_project_scan_finds_the_shallowest_sorted_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("nested")).unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join("nested/Film.uproject"), "{}").unwrap();
        std::fs::write(dir.path().join(".git/Hidden.uproject"), "{}").unwrap();
        let found = find_uproject(dir.path(), PROJECT_SCAN_DEPTH).unwrap();
        assert_eq!(found, dir.path().join("nested/Film.uproject"));
    }

    #[test]
    fn the_project_scan_respects_the_depth_bound() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("a/b/c/d");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("Deep.uproject"), "{}").unwrap();
        assert!(find_uproject(dir.path(), 2).is_none());
        assert!(find_uproject(dir.path(), 4).is_some());
    }

    #[test]
    fn a_workspace_without_a_project_is_unavailable_not_a_fake_path() {
        let dir = tempfile::tempdir().unwrap();
        let probe = UnrealEngineProbe::new(dir.path().to_path_buf());
        let status = probe.probe();
        assert!(!status.is_available());
        assert!(status.project_path.is_none());
        assert!(!status.message.unwrap_or_default().is_empty());
    }
}
