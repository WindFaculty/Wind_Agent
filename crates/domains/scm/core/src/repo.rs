//! Git commands that administer the worktrees of a repository.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use windagent_platform::supervisor::{ProcessSupervisor, ShortLivedSpec, ShortLivedStatus};

use crate::service::Scm;

const HEAD_BYTES: usize = 32 * 1024;
const TAIL_BYTES: usize = 32 * 1024;

/// Status of a worktree-administration Git command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunStatus {
    Exited { code: i32 },
    TimedOut,
    Cancelled,
}

/// Bounded stdout/stderr result of a worktree-administration Git command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub head: String,
    pub tail: String,
    pub truncated: bool,
}

/// Runs a worktree-administration Git command through the foundation process
/// supervisor (Job Object, no window, timeout, cancellation).
pub async fn run_git(
    root: &Path,
    args: &[&str],
    cancel: CancellationToken,
) -> Result<CommandResult, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let run_id = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
    let spec = ShortLivedSpec::hook(
        "scm",
        run_id,
        "git",
        args.iter().map(|arg| (*arg).to_string()).collect(),
        Duration::from_secs(120),
    )
    .with_cwd(root.to_path_buf())
    .with_cancel(cancel);
    let output = ProcessSupervisor::new()
        .run_short_lived(spec)
        .await
        .map_err(|error| error.to_string())?;
    let status = match output.status {
        ShortLivedStatus::Exited { code } => RunStatus::Exited { code },
        ShortLivedStatus::TimedOut => RunStatus::TimedOut,
        ShortLivedStatus::Cancelled => RunStatus::Cancelled,
    };
    let mut text = output.stdout;
    // Callers read the output of a command that worked; a warning is not part of it.
    if output.exit_code != Some(0) && !output.stderr_tail.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&output.stderr_tail);
    }
    let bytes = text.as_bytes();
    let head_len = bytes.len().min(HEAD_BYTES);
    let tail_len = bytes.len().saturating_sub(head_len).min(TAIL_BYTES);
    let head = String::from_utf8_lossy(&bytes[..head_len]).into_owned();
    let tail = String::from_utf8_lossy(&bytes[bytes.len() - tail_len..]).into_owned();
    let truncated = bytes.len() > head_len + tail_len || output.stdout_truncated;
    Ok(CommandResult {
        status,
        exit_code: output.exit_code,
        head,
        tail,
        truncated,
    })
}

/// Resolves the common git directory from the filesystem without spawning a
/// shell: `.git` (directory or `gitdir:` file) + optional `commondir`.
pub fn common_dir_from_fs(path: &Path) -> Option<PathBuf> {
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
pub async fn worktree_repo_key(path: &Path) -> PathBuf {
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
pub async fn lock_worktree_repo(service: &Scm, path: &Path) -> tokio::sync::OwnedMutexGuard<()> {
    let key = worktree_repo_key(path).await;
    service.lock_root(&key).await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn alias(command: &str) -> CommandResult {
        let alias = format!("alias.say=!{command}");
        let args = ["-c", &alias, "say"];
        run_git(&std::env::temp_dir(), &args, CancellationToken::new())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_warning_of_a_command_that_worked_is_not_its_output() {
        let quiet = alias("echo careful >&2").await;
        assert_eq!((quiet.exit_code, quiet.head.as_str()), (Some(0), ""));

        let failed = alias("echo part; echo why >&2; exit 3").await;
        assert_eq!(failed.exit_code, Some(3));
        assert!(failed.head.contains("part") && failed.head.contains("why"));
    }
}
