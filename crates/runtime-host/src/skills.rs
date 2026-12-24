//! Host-owned Agent Skills store, two-phase Git installer with staging TTL,
//! authored skill persistence and workspace change detection
//! (DES-G5-103, DES-G5-105, SEC-G5-005).

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windagent_agent::skills::{
    MAX_PREVIEW_TEXT_BYTES, SKILL_FILE_NAME, WORKSPACE_AGENTS_SKILLS_REL,
    WORKSPACE_CLAUDE_SKILLS_REL, is_binary_bytes, is_script_file, parse_skill_markdown,
    render_skill_markdown, validate_skill_description, validate_skill_name,
};
use windagent_extension_api::{SkillInstallPreview, SkillPreviewFile};
use windagent_store::ProfileRoot;
use windagent_types::{ErrorCode, SafeU64, WorkspaceId};

/// Staging entries expire after 30 minutes and on host restart (DES-G5-105, SEC-G5-005).
pub const DEFAULT_STAGING_TTL: Duration = Duration::from_secs(30 * 60);
/// Upper bound for a single `git clone` during `skills/install`.
const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(60);
/// Safety limit on total bytes of files inside a single staged skill.
const MAX_STAGED_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Safety limit on total file count inside a single staged skill.
const MAX_STAGED_FILES: usize = 500;
const ORIGINS_FILE: &str = "origins.json";

#[derive(Debug, Clone)]
struct StagedSkill {
    staging_root: PathBuf,
    skill_dir: PathBuf,
    source_url: String,
    name: String,
    created_at: Instant,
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
    profile_root: ProfileRoot,
    staging_ttl: Duration,
    allow_file_urls: bool,
    staged: Mutex<HashMap<String, StagedSkill>>,
    fingerprints: Mutex<HashMap<WorkspaceId, SkillFingerprint>>,
    /// Serialises every skill-store mutation (upsert, remove, install confirm).
    store_lock: Mutex<()>,
    /// Serialises `origins.json` load+modify+save.
    origins_lock: Mutex<()>,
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

    /// Phase 1 (`skills/install`): clones into host staging with `depth 1`, no
    /// hooks and `GIT_TERMINAL_PROMPT=0`, validates the candidate skill, and
    /// returns the full preview without copying into the store or enabling.
    pub async fn install_preview(
        &self,
        source_url: &str,
    ) -> Result<SkillInstallPreview, ErrorCode> {
        self.install_preview_with_policy(source_url, self.allow_file_urls)
            .await
    }

    /// Injectable-policy variant of [`Self::install_preview`] for offline tests.
    pub async fn install_preview_with_policy(
        &self,
        source_url: &str,
        allow_file_urls: bool,
    ) -> Result<SkillInstallPreview, ErrorCode> {
        self.sweep_expired();
        Self::validate_source_url(source_url, allow_file_urls)?;

        let staging_id = format!("stg-{}", uuid::Uuid::new_v4().simple());
        let staging_root = self.profile_root.skills_staging_dir().join(&staging_id);
        let empty_hooks = staging_root.join("empty-hooks");
        let repo_dir = staging_root.join("repo");

        fs::create_dir_all(&empty_hooks).map_err(|_| ErrorCode::Internal)?;
        let empty_gitconfig = staging_root.join("empty.gitconfig");
        fs::write(&empty_gitconfig, b"").map_err(|_| ErrorCode::Internal)?;

        let clone_result = clone_shallow_no_hooks(
            source_url,
            &repo_dir,
            &empty_hooks,
            &empty_gitconfig,
            allow_file_urls && source_url.starts_with("file://"),
        )
        .await;
        if let Err(error) = clone_result {
            let _ = fs::remove_dir_all(&staging_root);
            return Err(error);
        }

        let inspect_repo = repo_dir.clone();
        let profile_root = self.profile_root.clone();
        let inspected =
            tokio::task::spawn_blocking(move || inspect_staged_repo(&inspect_repo, &profile_root))
                .await
                .map_err(|_| ErrorCode::Internal)?;

        let inspected = match inspected {
            Ok(inspected) => inspected,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(error);
            }
        };

        let preview = SkillInstallPreview {
            staging_id: staging_id.clone(),
            name: inspected.name.clone(),
            description: inspected.description.clone(),
            existing: inspected.existing,
            files: inspected.files,
        };

        let entry = StagedSkill {
            staging_root,
            skill_dir: inspected.skill_dir,
            source_url: source_url.to_string(),
            name: inspected.name,
            created_at: Instant::now(),
        };
        if let Ok(mut staged) = self.staged.lock() {
            staged.insert(staging_id, entry);
        }

        Ok(preview)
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
                installed_at_ms: windagent_store::now_ms(),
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

struct InspectedSkill {
    skill_dir: PathBuf,
    name: String,
    description: String,
    existing: bool,
    files: Vec<SkillPreviewFile>,
}

async fn clone_shallow_no_hooks(
    source_url: &str,
    repo_dir: &Path,
    empty_hooks_dir: &Path,
    empty_gitconfig: &Path,
    is_local_file_test: bool,
) -> Result<(), ErrorCode> {
    let args = clone_args(source_url, repo_dir, empty_hooks_dir, is_local_file_test);
    let inherited: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    let env = clone_env(empty_gitconfig, &inherited);
    let spec = crate::supervisor::resolve_command_spec("git", &args, None, None, &env)
        .map_err(|_| ErrorCode::DownloadFailed)?;
    tokio::task::spawn_blocking(move || run_clone_in_job(&spec, &env))
        .await
        .map_err(|_| ErrorCode::DownloadFailed)?
}

fn clone_args(
    source_url: &str,
    repo_dir: &Path,
    empty_hooks_dir: &Path,
    is_local_file_test: bool,
) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    for config in [
        format!("core.hooksPath={}", empty_hooks_dir.display()),
        "core.symlinks=false".to_string(),
        "core.autocrlf=false".to_string(),
        "core.fsmonitor=false".to_string(),
        "submodule.recurse=false".to_string(),
        "protocol.allow=never".to_string(),
        "filter.lfs.smudge=".to_string(),
        "filter.lfs.process=".to_string(),
        "filter.lfs.required=false".to_string(),
    ] {
        args.push("-c".to_string());
        args.push(config);
    }
    args.push("-c".to_string());
    args.push(if is_local_file_test {
        "protocol.file.allow=always".to_string()
    } else {
        "protocol.https.allow=always".to_string()
    });
    args.extend(
        [
            "clone",
            "--depth",
            "1",
            "--no-tags",
            "--single-branch",
            "--",
            source_url,
            &repo_dir.display().to_string(),
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    args
}

/// Mirrors `checkpoints.rs` `base_git_cmd` environment isolation (SEC-G5-005):
/// system/global config disabled, host `GIT_*` location/config variables removed.
fn clone_env(
    empty_gitconfig: &Path,
    inherited: &[(OsString, OsString)],
) -> Vec<(OsString, OsString)> {
    const REMOVE: &[&str] = &[
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
    ];
    let mut env: Vec<(OsString, OsString)> = inherited
        .iter()
        .filter(|(key, _)| {
            let name = key.to_string_lossy();
            !REMOVE
                .iter()
                .any(|removed| name.eq_ignore_ascii_case(removed))
                && !name.eq_ignore_ascii_case("GIT_CONFIG")
                && !name.to_ascii_lowercase().starts_with("git_config_")
        })
        .cloned()
        .collect();
    set_clone_env(&mut env, "GIT_CONFIG_NOSYSTEM", "1");
    set_clone_env(
        &mut env,
        "GIT_CONFIG_GLOBAL",
        &empty_gitconfig.to_string_lossy(),
    );
    set_clone_env(&mut env, "GIT_ATTR_NOSYSTEM", "1");
    set_clone_env(&mut env, "GIT_TERMINAL_PROMPT", "0");
    set_clone_env(&mut env, "GCM_INTERACTIVE", "never");
    set_clone_env(&mut env, "GIT_ASKPASS", "");
    set_clone_env(&mut env, "SSH_ASKPASS", "");
    env
}

fn set_clone_env(env: &mut Vec<(OsString, OsString)>, name: &str, value: &str) {
    env.retain(|(key, _)| !key.to_string_lossy().eq_ignore_ascii_case(name));
    env.push((OsString::from(name), OsString::from(value)));
}

/// Spawns the clone inside a kill-on-close Job Object (the same mechanism the
/// supervisor uses) so git's helper processes die with it on timeout.
fn run_clone_in_job(
    spec: &windagent_platform::job::CommandSpec,
    env: &[(OsString, OsString)],
) -> Result<(), ErrorCode> {
    use windagent_platform::job::{Job, JobLimits};
    let job = Job::create(JobLimits {
        kill_on_close: true,
        active_process_limit: Some(windagent_platform::sandbox::ACTIVE_PROCESS_LIMIT),
        job_memory_limit_bytes: None,
        ui_restrictions: true,
    })
    .map_err(|_| ErrorCode::DownloadFailed)?;
    let mut child = windagent_platform::job::spawn_in_job_piped(spec, &job, Some(env))
        .map_err(|_| ErrorCode::DownloadFailed)?;

    let mut drains = Vec::new();
    for mut pipe in [child.take_stdout(), child.take_stderr()]
        .into_iter()
        .flatten()
    {
        drains.push(std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }));
    }

    let deadline = Instant::now() + GIT_CLONE_TIMEOUT;
    let result = loop {
        match child.try_wait() {
            Ok(Some(0)) => break Ok(()),
            Ok(Some(_)) => break Err(ErrorCode::DownloadFailed),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = job.terminate(1);
                    break Err(ErrorCode::Timeout);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break Err(ErrorCode::DownloadFailed),
        }
    };
    drop(job);
    for drain in drains {
        let _ = drain.join();
    }
    result
}

fn inspect_staged_repo(
    repo_dir: &Path,
    profile_root: &ProfileRoot,
) -> Result<InspectedSkill, ErrorCode> {
    let (skill_dir, parsed) = locate_staged_skill(repo_dir)?;
    let mut raw_files: Vec<(String, PathBuf)> = Vec::new();
    collect_staged_files(&skill_dir, "", &mut raw_files)?;
    raw_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut total_bytes = 0u64;
    let mut files = Vec::with_capacity(raw_files.len());
    for (rel_path, abs_path) in raw_files {
        let meta = fs::symlink_metadata(&abs_path).map_err(|_| ErrorCode::InvalidParams)?;
        if meta.file_type().is_symlink() || windagent_platform::fs::is_reparse_point(&abs_path) {
            return Err(ErrorCode::InvalidParams);
        }
        let size = meta.len();
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > MAX_STAGED_TOTAL_BYTES {
            return Err(ErrorCode::InvalidParams);
        }
        let bytes = fs::read(&abs_path).map_err(|_| ErrorCode::Internal)?;
        let binary = is_binary_bytes(&bytes);
        if !binary && size > MAX_PREVIEW_TEXT_BYTES {
            return Err(ErrorCode::InvalidParams);
        }
        let script = is_script_file(&rel_path, &bytes, binary);
        let content = if binary {
            None
        } else {
            Some(String::from_utf8(bytes).map_err(|_| ErrorCode::InvalidParams)?)
        };
        files.push(SkillPreviewFile {
            path: rel_path,
            size: SafeU64::saturating(size),
            binary,
            script,
            content,
        });
    }

    let name = parsed.frontmatter.name;
    let existing = profile_root.skills_installed_dir().join(&name).exists()
        || profile_root.skills_authored_dir().join(&name).exists();

    Ok(InspectedSkill {
        skill_dir,
        name,
        description: parsed.frontmatter.description,
        existing,
        files,
    })
}

fn locate_staged_skill(
    repo_dir: &Path,
) -> Result<(PathBuf, windagent_agent::skills::ParsedSkillMarkdown), ErrorCode> {
    let root_skill_md = repo_dir.join(SKILL_FILE_NAME);
    if root_skill_md.is_file() {
        if windagent_platform::fs::is_reparse_point(&root_skill_md) {
            return Err(ErrorCode::InvalidParams);
        }
        let raw = fs::read_to_string(&root_skill_md).map_err(|_| ErrorCode::InvalidParams)?;
        let parsed = parse_skill_markdown(&raw, None).map_err(|_| ErrorCode::InvalidParams)?;
        return Ok((repo_dir.to_path_buf(), parsed));
    }

    // Otherwise scan immediate child directories containing SKILL.md (DES-G5-105).
    let read_dir = fs::read_dir(repo_dir).map_err(|_| ErrorCode::InvalidParams)?;
    let mut subdirs: Vec<(String, PathBuf)> = read_dir
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                return None;
            }
            let path = entry.path();
            if path.is_dir() && !windagent_platform::fs::is_reparse_point(&path) {
                Some((name, path))
            } else {
                None
            }
        })
        .collect();
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));

    for (folder_name, subdir) in subdirs {
        let skill_md = subdir.join(SKILL_FILE_NAME);
        if !skill_md.is_file() || windagent_platform::fs::is_reparse_point(&skill_md) {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&skill_md)
            && let Ok(parsed) = parse_skill_markdown(&raw, Some(&folder_name))
        {
            return Ok((subdir, parsed));
        }
    }

    Err(ErrorCode::InvalidParams)
}

fn collect_staged_files(
    dir: &Path,
    rel_prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), ErrorCode> {
    let read_dir = fs::read_dir(dir).map_err(|_| ErrorCode::InvalidParams)?;
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let path = entry.path();
        if windagent_platform::fs::is_reparse_point(&path) {
            return Err(ErrorCode::InvalidParams);
        }
        let rel = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        let meta = fs::symlink_metadata(&path).map_err(|_| ErrorCode::InvalidParams)?;
        if meta.file_type().is_symlink() {
            return Err(ErrorCode::InvalidParams);
        }
        if meta.is_dir() {
            collect_staged_files(&path, &rel, out)?;
        } else if meta.is_file() {
            if out.len() >= MAX_STAGED_FILES {
                return Err(ErrorCode::InvalidParams);
            }
            out.push((rel, path));
        }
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
    use std::sync::{Arc, Barrier};

    #[test]
    fn concurrent_upsert_same_skill_both_succeed_and_leave_one_valid_body() {
        let dir = tempfile::tempdir().expect("temp profile");
        let manager = Arc::new(SkillManager::new(ProfileRoot::new(dir.path())));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for marker in ["ALPHA-BODY", "BETA-BODY"] {
            let manager = Arc::clone(&manager);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                manager.upsert_authored(
                    "race-skill",
                    "Race test skill",
                    &format!("# {marker}\ncontent"),
                )
            }));
        }
        for handle in handles {
            handle
                .join()
                .expect("upsert thread")
                .expect("concurrent upsert must succeed");
        }
        let raw = fs::read_to_string(
            dir.path()
                .join("skills")
                .join("authored")
                .join("race-skill")
                .join(SKILL_FILE_NAME),
        )
        .expect("read SKILL.md");
        let parsed = parse_skill_markdown(&raw, Some("race-skill")).expect("valid SKILL.md");
        assert!(
            parsed.body.contains("ALPHA-BODY") ^ parsed.body.contains("BETA-BODY"),
            "exactly one whole body must survive: {}",
            parsed.body
        );
    }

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

    #[test]
    fn clone_env_isolates_host_git_variables_and_args_disable_lfs_drivers() {
        let inherited: Vec<(OsString, OsString)> = [
            ("GIT_DIR", "/evil/repo"),
            ("GIT_WORK_TREE", "/evil/work"),
            ("GIT_INDEX_FILE", "/evil/index"),
            ("GIT_OBJECT_DIRECTORY", "/evil/objects"),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", "/evil/alt"),
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "core.fsmonitor"),
            ("GIT_CONFIG_VALUE_0", "evil"),
            ("GIT_CONFIG_GLOBAL", "/evil/global-config"),
            ("PATH", "C:/Windows/System32"),
        ]
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect();
        let env = clone_env(Path::new("empty.gitconfig"), &inherited);
        let lookup = |name: &str| {
            env.iter()
                .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
                .map(|(_, value)| value.to_string_lossy().into_owned())
        };
        assert_eq!(lookup("GIT_CONFIG_NOSYSTEM").as_deref(), Some("1"));
        assert_eq!(
            lookup("GIT_CONFIG_GLOBAL").as_deref(),
            Some("empty.gitconfig")
        );
        assert_eq!(lookup("GIT_ATTR_NOSYSTEM").as_deref(), Some("1"));
        for removed in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_0",
        ] {
            assert!(lookup(removed).is_none(), "{removed} must be removed");
        }
        assert_eq!(lookup("PATH").as_deref(), Some("C:/Windows/System32"));

        let args = clone_args(
            "https://example.invalid/skill.git",
            Path::new("repo"),
            Path::new("hooks"),
            false,
        );
        for expected in [
            "core.hooksPath=hooks",
            "protocol.allow=never",
            "filter.lfs.smudge=",
            "filter.lfs.process=",
            "filter.lfs.required=false",
            "protocol.https.allow=always",
        ] {
            assert!(
                args.iter().any(|arg| arg == expected),
                "missing clone arg {expected}: {args:?}"
            );
        }
    }

    #[test]
    fn restore_content_with_rolls_back_file_when_cas_rejects() {
        let dir = tempfile::tempdir().expect("temp profile");
        let manager = SkillManager::new(ProfileRoot::new(dir.path()));
        manager
            .upsert_authored("rollback-skill", "Desc", "old body")
            .unwrap();
        let path = dir
            .path()
            .join("skills")
            .join("authored")
            .join("rollback-skill")
            .join(SKILL_FILE_NAME);
        let before = fs::read_to_string(&path).expect("read original");

        let outcome = manager
            .restore_content_with(
                "rollback-skill",
                "new body",
                || Ok(false),
                |restored| *restored,
            )
            .unwrap();
        assert!(!outcome);
        assert_eq!(
            fs::read_to_string(&path).expect("read restored"),
            before,
            "a rejected CAS must put the previous content back"
        );

        // With no previous file, a rejected CAS removes the file it created.
        let outcome = manager
            .restore_content_with("brand-new", "body", || Ok(false), |restored| *restored)
            .unwrap();
        assert!(!outcome);
        let new_path = dir
            .path()
            .join("skills")
            .join("authored")
            .join("brand-new")
            .join(SKILL_FILE_NAME);
        assert!(!new_path.exists());
    }

    #[test]
    fn restore_holds_skill_store_mutex_across_cas_and_file_write() {
        let dir = tempfile::tempdir().expect("temp profile");
        let manager = Arc::new(SkillManager::new(ProfileRoot::new(dir.path())));
        manager
            .upsert_authored("lock-skill", "Desc", "old body")
            .unwrap();
        let path = dir
            .path()
            .join("skills")
            .join("authored")
            .join("lock-skill")
            .join(SKILL_FILE_NAME);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let restorer = Arc::clone(&manager);
        let restore = std::thread::spawn(move || {
            restorer.restore_content_with(
                "lock-skill",
                "restored body",
                || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(false)
                },
                |restored| *restored,
            )
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("restore entered CAS");
        assert!(
            fs::read_to_string(&path)
                .expect("read speculative write")
                .contains("restored body")
        );
        let (start_tx, start_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let upserter = Arc::clone(&manager);
        let upsert = std::thread::spawn(move || {
            start_rx.recv().unwrap();
            let result = upserter.upsert_authored("lock-skill", "Desc", "upserted body");
            done_tx.send(result).unwrap();
        });
        start_tx.send(()).unwrap();
        assert!(
            done_rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "upsert must wait while restore holds the skill-store mutex"
        );
        release_tx.send(()).unwrap();
        restore.join().unwrap().unwrap();
        upsert.join().unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("upsert completes")
            .unwrap();
    }
}
