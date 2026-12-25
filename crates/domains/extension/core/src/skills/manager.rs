//! Skill manager: staged install store, authored skills, version restore and
//! workspace skill change detection (DES-G5-103, DES-G5-105, SEC-G5-005).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windagent_disk::ProfileRoot;
use windagent_types::{ErrorCode, WorkspaceId};

use windagent_skill::{
    SKILL_FILE_NAME, WORKSPACE_AGENTS_SKILLS_REL, WORKSPACE_CLAUDE_SKILLS_REL,
    render_skill_markdown, validate_skill_description, validate_skill_name,
};

/// Staging entries expire after 30 minutes and on host restart (DES-G5-105, SEC-G5-005).
pub const DEFAULT_STAGING_TTL: Duration = Duration::from_secs(30 * 60);
const ORIGINS_FILE: &str = "origins.json";

#[derive(Debug, Clone)]
pub(super) struct StagedSkill {
    pub(super) staging_root: PathBuf,
    pub(super) skill_dir: PathBuf,
    pub(super) source_url: String,
    pub(super) name: String,
    pub(super) created_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SkillOrigin {
    source_url: String,
    installed_at_ms: i64,
}

/// Summary returned after `skills/confirm_install` succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmedSkillInstall {
    pub name: String,
    pub source_url: String,
    pub replaced: bool,
}

type SkillFingerprint = Vec<(String, u64, u128)>;

/// Host-side manager for staged Git skill installs, authored skills and
/// workspace skill directory change detection.
pub struct SkillManager {
    pub(super) profile_root: ProfileRoot,
    pub(super) staging_ttl: Duration,
    pub(super) allow_file_urls: bool,
    pub(super) staged: Mutex<HashMap<String, StagedSkill>>,
    fingerprints: Mutex<HashMap<WorkspaceId, SkillFingerprint>>,
    /// Serialises every skill-store mutation (upsert, remove, install confirm).
    pub(super) store_lock: Mutex<()>,
    /// Serialises `origins.json` load+modify+save.
    pub(super) origins_lock: Mutex<()>,
}

impl SkillManager {
    /// Creates a new manager and removes any leftover staging directories from
    /// previous host runs (DES-G5-105: staging expires at host start).
    pub fn new(profile_root: ProfileRoot) -> Self {
        let staging_dir = profile_root.skills_staging_dir();
        if staging_dir.exists() {
            let _ = fs::remove_dir_all(&staging_dir);
        }
        Self {
            profile_root,
            staging_ttl: DEFAULT_STAGING_TTL,
            allow_file_urls: false,
            staged: Mutex::new(HashMap::new()),
            fingerprints: Mutex::new(HashMap::new()),
            store_lock: Mutex::new(()),
            origins_lock: Mutex::new(()),
        }
    }

    /// Overrides the staging TTL (used in tests to verify expiry without waiting 30 minutes).
    #[must_use]
    pub fn with_staging_ttl(mut self, ttl: Duration) -> Self {
        self.staging_ttl = ttl;
        self
    }

    /// Enables `file://` Git URLs (strictly for offline tests; production always
    /// keeps this `false` so only `https://` is accepted).
    #[must_use]
    pub fn with_allow_file_urls(mut self, allow: bool) -> Self {
        self.allow_file_urls = allow;
        self
    }

    /// Validates a Git source URL according to DES-G5-105 (`https://` only in
    /// production; `file://` allowed only when explicitly injected by tests).
    /// Whether this manager would download from `url`.
    pub fn accepts_source_url(&self, url: &str) -> bool {
        Self::validate_source_url(url, self.allow_file_urls).is_ok()
    }

    pub fn validate_source_url(url: &str, allow_file_urls: bool) -> Result<(), ErrorCode> {
        if url.is_empty()
            || url.starts_with('-')
            || url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(ErrorCode::InvalidParams);
        }
        if let Some(rest) = url.strip_prefix("https://") {
            if rest.is_empty() || rest.starts_with('/') {
                return Err(ErrorCode::InvalidParams);
            }
            return Ok(());
        }
        if allow_file_urls
            && let Some(rest) = url.strip_prefix("file://")
            && !rest.is_empty()
        {
            return Ok(());
        }
        Err(ErrorCode::InvalidParams)
    }

    /// Phase 2 (`skills/confirm_install`): copies the validated staged skill
    /// into `<profile>/skills/installed/<name>/` and records its origin.
    ///
    /// Returns [`ErrorCode::NotFound`] if the staging ID is unknown or expired,
    /// and [`ErrorCode::SkillExists`] when `existing && !replace`.
    pub fn confirm_install(
        &self,
        staging_id: &str,
        replace: bool,
    ) -> Result<ConfirmedSkillInstall, ErrorCode> {
        let _store_guard = self.store_lock.lock().unwrap_or_else(|p| p.into_inner());
        self.sweep_expired();
        let staged_entry = {
            let mut staged = self.staged.lock().map_err(|_| ErrorCode::Internal)?;
            let Some(entry) = staged.get(staging_id) else {
                return Err(ErrorCode::NotFound);
            };
            if entry.created_at.elapsed() >= self.staging_ttl {
                let expired = staged.remove(staging_id);
                if let Some(expired) = expired {
                    let _ = fs::remove_dir_all(&expired.staging_root);
                }
                return Err(ErrorCode::NotFound);
            }
            if self.authored_skill_exists(&entry.name) {
                return Err(ErrorCode::InvalidParams);
            }
            let existing = self.profile_skill_exists(&entry.name);
            if existing && !replace {
                return Err(ErrorCode::SkillExists {
                    name: entry.name.clone(),
                });
            }
            staged.remove(staging_id).ok_or(ErrorCode::NotFound)?
        };

        let existing = self.profile_skill_exists(&staged_entry.name);
        let copy_result = self.install_from_staged_dir(&staged_entry.skill_dir, &staged_entry.name);
        let _ = fs::remove_dir_all(&staged_entry.staging_root);
        copy_result?;

        self.record_origin(&staged_entry.name, &staged_entry.source_url)?;
        Ok(ConfirmedSkillInstall {
            name: staged_entry.name,
            source_url: staged_entry.source_url,
            replaced: existing,
        })
    }

    /// Name of the staged skill for `staging_id`, if still active.
    #[must_use]
    pub fn staged_skill_name(&self, staging_id: &str) -> Option<String> {
        self.staged
            .lock()
            .ok()
            .and_then(|staged| staged.get(staging_id).map(|entry| entry.name.clone()))
    }

    /// Whether an authored skill with `name` exists in the profile store.
    #[must_use]
    pub fn authored_skill_exists(&self, name: &str) -> bool {
        self.profile_root.skills_authored_dir().join(name).exists()
    }

    /// Writes `<profile>/skills/authored/<name>/SKILL.md` atomically
    /// (`skills/upsert`) and returns the full rendered SKILL.md content.
    pub fn upsert_authored(
        &self,
        name: &str,
        description: &str,
        body: &str,
    ) -> Result<String, ErrorCode> {
        self.upsert_authored_with(name, description, body, |_| Ok(()))
    }

    /// Like [`Self::upsert_authored`], also runs `after_write` with the
    /// rendered content while the skill-store mutex is still held, so the DB
    /// version/head update and the file write are one critical section shared
    /// with `skills/restore`.
    pub fn upsert_authored_with<F>(
        &self,
        name: &str,
        description: &str,
        body: &str,
        after_write: F,
    ) -> Result<String, ErrorCode>
    where
        F: FnOnce(&str) -> Result<(), ErrorCode>,
    {
        validate_skill_name(name).map_err(|_| ErrorCode::InvalidParams)?;
        validate_skill_description(description).map_err(|_| ErrorCode::InvalidParams)?;
        if description.contains('\n') || description.contains('\r') {
            return Err(ErrorCode::InvalidParams);
        }

        let _store_guard = self.store_lock.lock().unwrap_or_else(|p| p.into_inner());
        let dir = self.profile_root.skills_authored_dir().join(name);
        let content = render_skill_markdown(name, description, body);
        write_skill_markdown(&dir, &content)?;
        after_write(&content)?;
        Ok(content)
    }

    /// Writes a restored SKILL.md snapshot back to the skill's current store
    /// location (`skills/restore`): authored when present, else installed,
    /// else a new authored skill.
    pub fn restore_content(&self, name: &str, content: &str) -> Result<(), ErrorCode> {
        self.restore_content_with(name, content, || Ok(()), |_| true)?;
        Ok(())
    }

    /// Like [`Self::restore_content`], but writes the file first and then runs
    /// `cas` (the DB head CAS) under the same skill-store mutex used by
    /// `upsert_authored_with`. When `cas` fails or `restored` rejects its
    /// outcome, the previous file content is put back (or the new file is
    /// removed when there was none).
    pub fn restore_content_with<T>(
        &self,
        name: &str,
        content: &str,
        cas: impl FnOnce() -> Result<T, ErrorCode>,
        restored: impl FnOnce(&T) -> bool,
    ) -> Result<T, ErrorCode> {
        validate_skill_name(name).map_err(|_| ErrorCode::InvalidParams)?;
        let _store_guard = self.store_lock.lock().unwrap_or_else(|p| p.into_inner());
        let dir = self.restore_target_dir(name);
        let path = dir.join(SKILL_FILE_NAME);
        let previous = fs::read(&path).ok();
        write_skill_markdown(&dir, content)?;
        let outcome = match cas() {
            Ok(outcome) => outcome,
            Err(error) => {
                let _ = restore_previous_file(&dir, &path, previous);
                return Err(error);
            }
        };
        if !restored(&outcome) {
            restore_previous_file(&dir, &path, previous)?;
        }
        Ok(outcome)
    }

    fn restore_target_dir(&self, name: &str) -> PathBuf {
        let authored = self.profile_root.skills_authored_dir().join(name);
        let installed = self.profile_root.skills_installed_dir().join(name);
        if authored.exists() {
            authored
        } else if installed.exists() {
            installed
        } else {
            authored
        }
    }

    /// Removes an installed or authored skill from the profile store (`skills/remove`).
    ///
    /// Never deletes workspace skills: if `name` exists only in a workspace
    /// skill directory, returns [`ErrorCode::InvalidParams`]. If absent from
    /// both profile and workspaces, returns [`ErrorCode::NotFound`].
    pub fn remove_profile_skill(
        &self,
        name: &str,
        workspace_roots: &[PathBuf],
    ) -> Result<(), ErrorCode> {
        validate_skill_name(name).map_err(|_| ErrorCode::InvalidParams)?;
        let _store_guard = self.store_lock.lock().unwrap_or_else(|p| p.into_inner());
        let installed = self.profile_root.skills_installed_dir().join(name);
        let authored = self.profile_root.skills_authored_dir().join(name);
        let had_installed = installed.exists();
        let had_authored = authored.exists();

        if !had_installed && !had_authored {
            let exists_in_workspace = workspace_roots.iter().any(|root| {
                root.join(WORKSPACE_AGENTS_SKILLS_REL)
                    .join(name)
                    .join(SKILL_FILE_NAME)
                    .is_file()
                    || root
                        .join(WORKSPACE_CLAUDE_SKILLS_REL)
                        .join(name)
                        .join(SKILL_FILE_NAME)
                        .is_file()
            });
            if exists_in_workspace {
                return Err(ErrorCode::InvalidParams);
            }
            return Err(ErrorCode::NotFound);
        }

        if had_installed {
            fs::remove_dir_all(&installed).map_err(|_| ErrorCode::Internal)?;
        }
        if had_authored {
            fs::remove_dir_all(&authored).map_err(|_| ErrorCode::Internal)?;
        }
        let _ = self.remove_origin(name);
        Ok(())
    }

    /// Detects file changes in a workspace's `.agents/skills` and `.claude/skills`
    /// directories since the previous observation for `workspace_id`.
    ///
    /// Returns `true` when an existing baseline changed (so the caller should
    /// emit `skills/changed` and invalidate active session caches).
    pub fn check_workspace_changed(
        &self,
        workspace_id: &WorkspaceId,
        workspace_root: &Path,
    ) -> bool {
        let current = compute_workspace_skills_fingerprint(workspace_root);
        let Ok(mut map) = self.fingerprints.lock() else {
            return false;
        };
        match map.get(workspace_id) {
            Some(previous) if previous == &current => false,
            Some(_) => {
                map.insert(workspace_id.clone(), current);
                true
            }
            None => {
                map.insert(workspace_id.clone(), current);
                false
            }
        }
    }

    /// Deletes all expired staging directories and removes their entries.
    pub fn sweep_expired(&self) {
        let expired: Vec<PathBuf> = {
            let Ok(mut staged) = self.staged.lock() else {
                return;
            };
            let mut dirs = Vec::new();
            staged.retain(|_, entry| {
                if entry.created_at.elapsed() >= self.staging_ttl {
                    dirs.push(entry.staging_root.clone());
                    false
                } else {
                    true
                }
            });
            dirs
        };
        for dir in expired {
            let _ = fs::remove_dir_all(dir);
        }
    }

    /// Returns the number of currently active (non-expired) staging entries.
    #[must_use]
    pub fn active_staging_count(&self) -> usize {
        self.sweep_expired();
        self.staged.lock().map(|map| map.len()).unwrap_or(0)
    }

    fn profile_skill_exists(&self, name: &str) -> bool {
        self.profile_root.skills_installed_dir().join(name).exists()
            || self.profile_root.skills_authored_dir().join(name).exists()
    }

    fn install_from_staged_dir(&self, skill_dir: &Path, name: &str) -> Result<(), ErrorCode> {
        let installed_root = self.profile_root.skills_installed_dir();
        fs::create_dir_all(&installed_root).map_err(|_| ErrorCode::Internal)?;
        let temp_dir = installed_root.join(format!(".tmp-{}", uuid::Uuid::new_v4().simple()));
        if let Err(error) = copy_tree_no_git(skill_dir, &temp_dir) {
            let _ = fs::remove_dir_all(&temp_dir);
            return Err(error);
        }
        let target_dir = installed_root.join(name);
        let backup_dir = installed_root.join(format!(
            ".tmp-backup-{}-{}",
            name,
            uuid::Uuid::new_v4().simple()
        ));
        swap_tree_into_place(&temp_dir, &target_dir, &backup_dir, &|from, to| {
            fs::rename(from, to)
        })
    }

    fn origins_path(&self) -> PathBuf {
        self.profile_root.skills_dir().join(ORIGINS_FILE)
    }

    fn load_origins(&self) -> BTreeMap<String, SkillOrigin> {
        fs::read_to_string(self.origins_path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save_origins(&self, origins: &BTreeMap<String, SkillOrigin>) -> Result<(), ErrorCode> {
        fs::create_dir_all(self.profile_root.skills_dir()).map_err(|_| ErrorCode::Internal)?;
        let path = self.origins_path();
        let temp = path.with_file_name(format!(
            "{ORIGINS_FILE}.tmp-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let encoded = serde_json::to_string_pretty(origins).map_err(|_| ErrorCode::Internal)?;
        fs::write(&temp, encoded).map_err(|_| ErrorCode::Internal)?;
        windagent_platform::fs::move_file(&temp, &path, true).map_err(|_| {
            let _ = fs::remove_file(&temp);
            ErrorCode::Internal
        })?;
        Ok(())
    }

    fn record_origin(&self, name: &str, source_url: &str) -> Result<(), ErrorCode> {
        let _origins_guard = self.origins_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut origins = self.load_origins();
        origins.insert(
            name.to_string(),
            SkillOrigin {
                source_url: source_url.to_string(),
                installed_at_ms: windagent_clock::now_ms(),
            },
        );
        self.save_origins(&origins)
    }

    fn remove_origin(&self, name: &str) -> Result<(), ErrorCode> {
        let _origins_guard = self.origins_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut origins = self.load_origins();
        if origins.remove(name).is_some() {
            self.save_origins(&origins)?;
        }
        Ok(())
    }
}

fn write_skill_markdown(dir: &Path, content: &str) -> Result<(), ErrorCode> {
    write_skill_bytes(dir, content.as_bytes())
}

fn write_skill_bytes(dir: &Path, bytes: &[u8]) -> Result<(), ErrorCode> {
    fs::create_dir_all(dir).map_err(|_| ErrorCode::Internal)?;
    let target = dir.join(SKILL_FILE_NAME);
    let temp = dir.join(format!(
        "{SKILL_FILE_NAME}.tmp-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::write(&temp, bytes).map_err(|_| ErrorCode::Internal)?;
    windagent_platform::fs::move_file(&temp, &target, true).map_err(|_| {
        let _ = fs::remove_file(&temp);
        ErrorCode::Internal
    })?;
    Ok(())
}

/// Restores the file content captured before a speculative restore write.
/// When there was no previous file, removes the newly written file and the
/// directory if it is now empty.
fn restore_previous_file(
    dir: &Path,
    path: &Path,
    previous: Option<Vec<u8>>,
) -> Result<(), ErrorCode> {
    match previous {
        Some(bytes) => write_skill_bytes(dir, &bytes),
        None => {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(ErrorCode::Internal),
            }
            let _ = fs::remove_dir(dir);
            Ok(())
        }
    }
}

/// Atomically puts `temp_dir` at `target_dir`: renames any existing target to
/// `backup_dir`, renames the new tree into place, then deletes the backup. If
/// the second rename fails, the backup is renamed back and only the new temp
/// tree is deleted.
fn swap_tree_into_place(
    temp_dir: &Path,
    target_dir: &Path,
    backup_dir: &Path,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), ErrorCode> {
    let had_target = target_dir.exists();
    if had_target && rename(target_dir, backup_dir).is_err() {
        let _ = fs::remove_dir_all(temp_dir);
        return Err(ErrorCode::Internal);
    }
    if rename(temp_dir, target_dir).is_err() {
        let _ = fs::remove_dir_all(temp_dir);
        if had_target {
            let _ = rename(backup_dir, target_dir);
        }
        return Err(ErrorCode::Internal);
    }
    if had_target {
        let _ = fs::remove_dir_all(backup_dir);
    }
    Ok(())
}

fn copy_tree_no_git(src: &Path, dst: &Path) -> Result<(), ErrorCode> {
    fs::create_dir_all(dst).map_err(|_| ErrorCode::Internal)?;
    let read_dir = fs::read_dir(src).map_err(|_| ErrorCode::Internal)?;
    for entry in read_dir.flatten() {
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let src_path = entry.path();
        if windagent_platform::fs::is_reparse_point(&src_path) {
            return Err(ErrorCode::InvalidParams);
        }
        let meta = fs::symlink_metadata(&src_path).map_err(|_| ErrorCode::Internal)?;
        if meta.file_type().is_symlink() {
            return Err(ErrorCode::InvalidParams);
        }
        let dst_path = dst.join(&name);
        if meta.is_dir() {
            copy_tree_no_git(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|_| ErrorCode::Internal)?;
        }
    }
    Ok(())
}

fn compute_workspace_skills_fingerprint(workspace_root: &Path) -> SkillFingerprint {
    let mut fp = Vec::new();
    for rel_base in [WORKSPACE_AGENTS_SKILLS_REL, WORKSPACE_CLAUDE_SKILLS_REL] {
        let base = workspace_root.join(rel_base);
        let Ok(read_dir) = fs::read_dir(&base) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let folder = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let skill_md = path.join(SKILL_FILE_NAME);
            if let Ok(meta) = fs::metadata(&skill_md) {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                fp.push((
                    format!("{rel_base}/{folder}/{SKILL_FILE_NAME}"),
                    meta.len(),
                    mtime,
                ));
            }
        }
    }
    fp.sort();
    fp
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn swap_replaces_old_tree_and_removes_backup_on_success() {
        let root = tempfile::tempdir().expect("temp root");
        let target = root.path().join("skill");
        let temp = root.path().join("temp");
        let backup = root.path().join("backup");
        for (dir, body) in [(&target, "OLD"), (&temp, "NEW")] {
            fs::create_dir_all(dir).expect("create tree");
            fs::write(dir.join(SKILL_FILE_NAME), body).expect("write");
        }
        swap_tree_into_place(&temp, &target, &backup, &|from, to| fs::rename(from, to))
            .expect("swap succeeds");
        assert_eq!(
            fs::read_to_string(target.join(SKILL_FILE_NAME)).expect("read target"),
            "NEW"
        );
        assert!(!temp.exists() && !backup.exists());
    }
    #[test]
    fn swap_keeps_old_tree_when_final_rename_fails() {
        let root = tempfile::tempdir().expect("temp root");
        let target = root.path().join("skill");
        let temp = root.path().join("temp");
        let backup = root.path().join("backup");
        for (dir, body) in [(&target, "OLD"), (&temp, "NEW")] {
            fs::create_dir_all(dir).expect("create tree");
            fs::write(dir.join(SKILL_FILE_NAME), body).expect("write");
        }
        let calls = Cell::new(0usize);
        let result = swap_tree_into_place(&temp, &target, &backup, &|from, to| {
            let call = calls.get();
            calls.set(call + 1);
            if call == 1 {
                Err(std::io::Error::other("injected rename failure"))
            } else {
                fs::rename(from, to)
            }
        });
        assert_eq!(result, Err(ErrorCode::Internal));
        assert_eq!(
            fs::read_to_string(target.join(SKILL_FILE_NAME)).expect("read target"),
            "OLD",
            "old installed skill must be kept"
        );
        assert!(!temp.exists(), "only the new temp tree is deleted");
        assert!(!backup.exists());
    }
}
