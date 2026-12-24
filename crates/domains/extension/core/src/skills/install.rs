//! Staged Git install preview for skills (`skills/install`): isolated clone,
//! validation of the staged repo and script/binary preview metadata.

use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windagent_disk::ProfileRoot;
use windagent_extension_api::{SkillInstallPreview, SkillPreviewFile};
use windagent_types::{ErrorCode, SafeU64};

use super::manager::{SkillManager, StagedSkill};
use windagent_skill::{
    MAX_PREVIEW_TEXT_BYTES, ParsedSkillMarkdown, SKILL_FILE_NAME, is_binary_bytes, is_script_file,
    parse_skill_markdown,
};

/// Upper bound for a single `git clone` during `skills/install`.
const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(60);
/// Safety limit on total bytes of files inside a single staged skill.
const MAX_STAGED_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Safety limit on total file count inside a single staged skill.
const MAX_STAGED_FILES: usize = 500;

impl SkillManager {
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
    let spec = windagent_platform::supervisor::resolve_command_spec("git", &args, None, None, &env)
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
        ..JobLimits::default()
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

fn locate_staged_skill(repo_dir: &Path) -> Result<(PathBuf, ParsedSkillMarkdown), ErrorCode> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
