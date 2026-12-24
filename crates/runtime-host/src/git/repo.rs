//! Git commands that administer the worktrees of a repository.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use windagent_agent::exec::{RunSpec, Shell, run_command};

use super::GitService;

pub(crate) async fn run_git(
    root: &Path,
    args: &[&str],
    cancel: CancellationToken,
) -> Result<windagent_agent::CommandResult, String> {
    let quoted: Vec<String> = args
        .iter()
        .map(|arg| format!("'{}'", arg.replace('\'', "''")))
        .collect();
    let command = format!("git {}", quoted.join(" "));
    let mut spec = RunSpec::new(command, Shell::Pwsh, root.to_path_buf());
    spec.timeout = Duration::from_secs(120);
    run_command(spec, None, cancel, |_| {})
        .await
        .map_err(|error| error.to_string())
}

/// Resolves the common git directory from the filesystem without spawning a
/// shell: `.git` (directory or `gitdir:` file) + optional `commondir`.
pub(crate) fn common_dir_from_fs(path: &Path) -> Option<PathBuf> {
    let dotgit = path.join(".git");
    let git_dir = if dotgit.is_dir() {
        dotgit
    } else if dotgit.is_file() {
        let raw = std::fs::read_to_string(&dotgit).ok()?;
        let line = raw.lines().next()?.trim();
        let rest = line.strip_prefix("gitdir:")?.trim();
        if rest.is_empty() {
            return None;
        }
        let candidate = PathBuf::from(rest);
        if candidate.is_absolute() {
            candidate
        } else {
            path.join(candidate)
        }
    } else {
        return None;
    };
    let commondir = git_dir.join("commondir");
    let common_dir = if commondir.is_file() {
        let raw = std::fs::read_to_string(&commondir).ok()?;
        let rest = raw.trim();
        if rest.is_empty() {
            return None;
        }
        let candidate = PathBuf::from(rest);
        if candidate.is_absolute() {
            candidate
        } else {
            git_dir.join(candidate)
        }
    } else {
        git_dir
    };
    common_dir.canonicalize().ok()
}

/// Canonical key of the repository that owns a checkout/worktree: the
/// canonicalized `--git-common-dir` (the same path from the main checkout and
/// from any linked worktree of it). Used to serialize git worktree admin
/// mutations per repository.
pub(crate) async fn worktree_repo_key(path: &Path) -> PathBuf {
    // Fast path avoids two extra PowerShell + git start-ups on every worktree
    // create/remove (and keeps the per-repo lock key stable under load).
    if let Some(key) = common_dir_from_fs(path) {
        return key;
    }
    let output = run_git(
        path,
        &["rev-parse", "--git-common-dir"],
        CancellationToken::new(),
    )
    .await;
    if let Ok(output) = output
        && output.exit_code == Some(0)
    {
        let raw = output.head.trim();
        if !raw.is_empty() {
            let candidate = PathBuf::from(raw);
            let candidate = if candidate.is_absolute() {
                candidate
            } else {
                path.join(candidate)
            };
            if let Ok(canonical) = candidate.canonicalize() {
                return canonical;
            }
        }
    }
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Serializes git worktree admin commands (`add`/`remove`/`prune`/`list`)
/// per repository. Git itself is not safe when several `git worktree add`
/// run concurrently on one repository: one add can read another in-progress
/// `.git/worktrees/<id>/commondir` and fail with `failed to read ... commondir`.
pub(crate) async fn lock_worktree_repo(
    service: &GitService,
    path: &Path,
) -> tokio::sync::OwnedMutexGuard<()> {
    let key = worktree_repo_key(path).await;
    service.lock_root(&key).await
}
