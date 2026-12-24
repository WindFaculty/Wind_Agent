//! Host-side Git operations and AI-assisted Git features (TASK-ORCH-019).
#![allow(clippy::result_large_err)]
//!
//! The pure helpers (`exec`, `template`, `prompt`, `ai`, `ci`) live here so
//! unit tests need no host; `rpc/handlers/git.rs` maps them to protocol v3
//! `git/*` methods.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use serde_json::Value;
use windagent_clock::now_ms;
use windagent_scm_api::{
    GitCommitFailureInfo, GitConflictEntry, GitConflictKind, GitFileEntry, GitOperationKind,
    GitPushMode,
};
use windagent_types::{ErrorCode, SafeU64, WorkspaceId};

use crate::exec;
use crate::host::ScmHost;
use crate::types::{Commit, Continue, Push, Status};

/// Error carrying the protocol code and a user-facing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitError {
    pub code: ErrorCode,
    pub message: String,
}

impl GitError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParams, message)
    }

    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
}

impl From<ErrorCode> for GitError {
    fn from(code: ErrorCode) -> Self {
        let message = code.as_str().to_string();
        Self::new(code, message)
    }
}

/// Cached failure of the most recent commit attempt for one repository root.
#[derive(Debug, Clone)]
pub struct CachedCommitFailure {
    pub message: String,
    pub output: String,
    pub staged_files: Vec<GitFileEntry>,
    pub created_ms: SafeU64,
}

/// Per-host Git coordination state: mutation locks per root, the last commit
/// failure per root (used by "Fix with AI") and the host answers the domain
/// needs.
pub struct Scm {
    host: Arc<dyn ScmHost>,
    locks: StdMutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    failures: StdMutex<HashMap<PathBuf, CachedCommitFailure>>,
}

impl Scm {
    #[must_use]
    pub fn open<H: ScmHost + 'static>(host: Arc<H>) -> Arc<Self> {
        Arc::new(Self {
            host: host as Arc<dyn ScmHost>,
            locks: StdMutex::default(),
            failures: StdMutex::default(),
        })
    }

    #[must_use]
    pub fn host(&self) -> &Arc<dyn ScmHost> {
        &self.host
    }

    /// The Git command timeout from the host settings, clamped like before.
    #[must_use]
    pub fn timeout_s(&self) -> u64 {
        self.host.config().command_timeout_s.clamp(1, 1800)
    }

    /// Serializes Git mutations per repository root.
    pub async fn lock_root(&self, root: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(
                locks
                    .entry(root.to_path_buf())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
        lock.lock_owned().await
    }

    pub(crate) fn store_failure(&self, root: &Path, failure: CachedCommitFailure) {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(root.to_path_buf(), failure);
    }

    pub(crate) fn clear_failure(&self, root: &Path) {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(root);
    }

    pub fn cached_failure(&self, root: &Path) -> Option<CachedCommitFailure> {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(root)
            .cloned()
    }

    pub(crate) fn failure_info(&self, root: &Path) -> Option<GitCommitFailureInfo> {
        self.cached_failure(root)
            .map(|failure| GitCommitFailureInfo {
                message: failure.message,
                staged_files: SafeU64::saturating(failure.staged_files.len() as u64),
                created_ms: failure.created_ms,
            })
    }

    pub async fn status(&self, workspace_id: WorkspaceId, root: &Path) -> Status {
        let timeout_s = self.timeout_s();
        status(self, workspace_id, root, timeout_s).await
    }

    pub async fn commit(&self, root: &Path, message: &str) -> Result<Commit, GitError> {
        let timeout_s = self.timeout_s();
        commit(self, root, message, timeout_s).await
    }

    pub async fn push(
        &self,
        root: &Path,
        mode: GitPushMode,
        confirm: bool,
    ) -> Result<Push, GitError> {
        let timeout_s = self.timeout_s();
        push(self, root, mode, confirm, timeout_s).await
    }

    pub async fn continue_operation(
        &self,
        workspace_id: WorkspaceId,
        root: &Path,
    ) -> Result<Continue, GitError> {
        let timeout_s = self.timeout_s();
        continue_operation(self, workspace_id, root, timeout_s).await
    }

    pub async fn uncommitted_files(&self, root: &Path) -> Vec<String> {
        let timeout_s = self.timeout_s();
        uncommitted_files(root, timeout_s).await
    }
}

pub(crate) fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

pub fn operation_key(operation: GitOperationKind) -> &'static str {
    match operation {
        GitOperationKind::Merge => "merge",
        GitOperationKind::Rebase => "rebase",
        GitOperationKind::CherryPick => "cherry-pick",
        GitOperationKind::Revert => "revert",
        GitOperationKind::Am => "am",
    }
}

pub fn conflict_kind_key(kind: GitConflictKind) -> &'static str {
    match kind {
        GitConflictKind::BothModified => "both_modified",
        GitConflictKind::BothAdded => "both_added",
        GitConflictKind::DeletedByUs => "deleted_by_us",
        GitConflictKind::DeletedByThem => "deleted_by_them",
        GitConflictKind::AddedByUs => "added_by_us",
        GitConflictKind::AddedByThem => "added_by_them",
        GitConflictKind::BothDeleted => "both_deleted",
        GitConflictKind::Other => "other",
    }
}

/// Parsed porcelain entry lines before they are split into staged / unstaged
/// / untracked / conflicts. Pure for unit tests.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ParsedStatus {
    pub(crate) staged: Vec<GitFileEntry>,
    pub(crate) unstaged: Vec<GitFileEntry>,
    pub(crate) untracked: Vec<String>,
    pub(crate) conflicts: Vec<GitConflictEntry>,
}

fn parse_conflict_kind(x: char, y: char) -> Option<GitConflictKind> {
    match (x, y) {
        ('D', 'D') => Some(GitConflictKind::BothDeleted),
        ('A', 'U') => Some(GitConflictKind::AddedByUs),
        ('U', 'D') => Some(GitConflictKind::DeletedByThem),
        ('U', 'A') => Some(GitConflictKind::AddedByThem),
        ('D', 'U') => Some(GitConflictKind::DeletedByUs),
        ('A', 'A') => Some(GitConflictKind::BothAdded),
        ('U', 'U') => Some(GitConflictKind::BothModified),
        _ => None,
    }
}

/// Parses `git status --porcelain=v1 -z` output.
pub(crate) fn parse_status_porcelain(bytes: &str) -> ParsedStatus {
    let mut parsed = ParsedStatus::default();
    let mut tokens = bytes
        .split('\0')
        .filter(|token| !token.is_empty())
        .peekable();
    while let Some(token) = tokens.next() {
        let mut chars = token.chars();
        let Some(x) = chars.next() else { continue };
        let Some(y) = chars.next() else { continue };
        let path = token
            .get(x.len_utf8() + y.len_utf8() + 1..)
            .unwrap_or("")
            .to_string();
        if path.is_empty() {
            continue;
        }
        if x == '?' && y == '?' {
            parsed.untracked.push(path);
            continue;
        }
        if x == '!' && y == '!' {
            continue;
        }
        let orig_path = if matches!(x, 'R' | 'C') {
            tokens.next().map(str::to_string)
        } else {
            None
        };
        if let Some(kind) = parse_conflict_kind(x, y) {
            parsed.conflicts.push(GitConflictEntry { path, kind });
            continue;
        }
        if x != ' ' {
            parsed.staged.push(GitFileEntry {
                path: path.clone(),
                status: x.to_string(),
                orig_path: orig_path.clone(),
            });
        }
        if y != ' ' {
            parsed.unstaged.push(GitFileEntry {
                path,
                status: y.to_string(),
                orig_path: None,
            });
        }
    }
    parsed
}

/// `git diff --cached --name-status -z` parser.
pub(crate) fn parse_name_status(bytes: &str) -> Vec<GitFileEntry> {
    let mut entries = Vec::new();
    let mut tokens = bytes.split('\0').filter(|token| !token.is_empty());
    while let Some(token) = tokens.next() {
        let (status, path) = match token.split_once('\t') {
            Some((status, path)) => (status.to_string(), path.to_string()),
            None => (
                token.to_string(),
                tokens.next().map(str::to_string).unwrap_or_default(),
            ),
        };
        if path.is_empty() {
            continue;
        }
        let orig_path = if status.starts_with('R') || status.starts_with('C') {
            tokens.next().map(str::to_string)
        } else {
            None
        };
        entries.push(GitFileEntry {
            path,
            status,
            orig_path,
        });
    }
    entries
}

async fn rev_parse(root: &Path, args: &[&str], timeout_s: u64) -> Option<String> {
    let output = exec::run_git(root, args, timeout_s).await.ok()?;
    if !output.ok {
        return None;
    }
    let trimmed = output.output.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Detects a paused merge/rebase/cherry-pick/revert/am from git-dir markers.
pub async fn detect_operation(root: &Path, timeout_s: u64) -> Option<GitOperationKind> {
    let git_dir = rev_parse(root, &["rev-parse", "--git-dir"], timeout_s).await?;
    let git_dir = PathBuf::from(git_dir);
    let git_dir = if git_dir.is_absolute() {
        git_dir
    } else {
        root.join(git_dir)
    };
    if git_dir.join("MERGE_HEAD").exists() {
        return Some(GitOperationKind::Merge);
    }
    if git_dir.join("rebase-merge").exists() {
        return Some(GitOperationKind::Rebase);
    }
    if git_dir.join("rebase-apply").exists() {
        if git_dir.join("rebase-apply").join("applying").exists() {
            return Some(GitOperationKind::Am);
        }
        return Some(GitOperationKind::Rebase);
    }
    if git_dir.join("CHERRY_PICK_HEAD").exists() {
        return Some(GitOperationKind::CherryPick);
    }
    if git_dir.join("REVERT_HEAD").exists() {
        return Some(GitOperationKind::Revert);
    }
    None
}

pub async fn current_branch(root: &Path, timeout_s: u64) -> Option<String> {
    rev_parse(root, &["branch", "--show-current"], timeout_s).await
}

/// Reads the full Git status of an open workspace root.
pub async fn status(
    service: &Scm,
    workspace_id: WorkspaceId,
    root: &Path,
    timeout_s: u64,
) -> Status {
    let root_string = root.to_string_lossy().into_owned();
    let is_repo = exec::run_git(root, &["rev-parse", "--is-inside-work-tree"], timeout_s)
        .await
        .is_ok_and(|output| output.ok && output.output.trim() == "true");
    if !is_repo {
        return Status {
            workspace_id,
            is_repo: false,
            root: root_string,
            branch: None,
            detached: false,
            head_sha: None,
            upstream: None,
            ahead: SafeU64::new(0),
            behind: SafeU64::new(0),
            staged: Vec::new(),
            unstaged: Vec::new(),
            untracked: Vec::new(),
            conflicts: Vec::new(),
            operation: None,
            commit_failure: None,
        };
    }
    let branch = current_branch(root, timeout_s).await;
    let detached = branch.is_none();
    let head_sha = rev_parse(root, &["rev-parse", "--verify", "HEAD"], timeout_s).await;
    let upstream = rev_parse(
        root,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        timeout_s,
    )
    .await;
    let mut ahead = SafeU64::new(0);
    let mut behind = SafeU64::new(0);
    if upstream.is_some()
        && let Some(counts) = rev_parse(
            root,
            &["rev-list", "--left-right", "--count", "HEAD...@{u}"],
            timeout_s,
        )
        .await
    {
        let mut parts = counts.split_whitespace();
        if let (Some(a), Some(b)) = (parts.next(), parts.next()) {
            ahead = SafeU64::new(a.parse::<u64>().unwrap_or(0));
            behind = SafeU64::new(b.parse::<u64>().unwrap_or(0));
        }
    }
    let parsed = match exec::run_git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        timeout_s,
    )
    .await
    {
        Ok(output) if output.ok => parse_status_porcelain(&output.output),
        _ => ParsedStatus::default(),
    };
    let operation = detect_operation(root, timeout_s).await;
    let commit_failure = service.failure_info(root);
    Status {
        workspace_id,
        is_repo: true,
        root: root_string,
        branch,
        detached,
        head_sha,
        upstream,
        ahead,
        behind,
        staged: parsed.staged,
        unstaged: parsed.unstaged,
        untracked: parsed.untracked,
        conflicts: parsed.conflicts,
        operation,
        commit_failure,
    }
}

pub async fn staged_entries(root: &Path, timeout_s: u64) -> Result<Vec<GitFileEntry>, GitError> {
    let output = exec::run_git(
        root,
        &["diff", "--cached", "--name-status", "-z"],
        timeout_s,
    )
    .await
    .map_err(GitError::internal)?;
    Ok(parse_name_status(&output.output))
}

/// Runs a real commit (hooks included) and caches failures for Fix with AI.
pub async fn commit(
    service: &Scm,
    root: &Path,
    message: &str,
    timeout_s: u64,
) -> Result<Commit, GitError> {
    let message = message.trim();
    if message.is_empty() {
        return Err(GitError::invalid("Commit message không được rỗng."));
    }
    if message.len() > 16 * 1024 {
        return Err(GitError::invalid("Commit message tối đa 16 KiB."));
    }
    let _guard = service.lock_root(root).await;
    service.clear_failure(root);
    let staged_files = staged_entries(root, timeout_s).await?;
    let output = exec::run_git(root, &["commit", "-m", message], timeout_s)
        .await
        .map_err(GitError::internal)?;
    if output.ok {
        let commit_sha = rev_parse(root, &["rev-parse", "HEAD"], timeout_s).await;
        service.clear_failure(root);
        return Ok(Commit {
            ok: true,
            commit_sha,
            message: message.to_string(),
            output: output.output,
            output_truncated: output.truncated,
            hook_failed: false,
            staged_files,
            failure_saved: false,
        });
    }
    let hook_failed = !staged_files.is_empty();
    if hook_failed {
        service.store_failure(
            root,
            CachedCommitFailure {
                message: message.to_string(),
                output: output.output.clone(),
                staged_files: staged_files.clone(),
                created_ms: now_safe(),
            },
        );
    }
    Ok(Commit {
        ok: false,
        commit_sha: None,
        message: message.to_string(),
        output: output.output,
        output_truncated: output.truncated,
        hook_failed,
        staged_files,
        failure_saved: hook_failed,
    })
}

/// Pure argument builder for `git push`: never emits plain `--force`.
pub fn push_args(mode: GitPushMode, confirm: bool) -> Result<Vec<&'static str>, GitError> {
    match mode {
        GitPushMode::Normal => Ok(vec!["push"]),
        GitPushMode::ForceWithLease => {
            if !confirm {
                return Err(GitError::invalid(
                    "force_with_lease cần confirm=true (xác nhận riêng trong UI).",
                ));
            }
            Ok(vec!["push", "--force-with-lease"])
        }
    }
}

pub async fn push(
    service: &Scm,
    root: &Path,
    mode: GitPushMode,
    confirm: bool,
    timeout_s: u64,
) -> Result<Push, GitError> {
    let args = push_args(mode, confirm)?;
    let _guard = service.lock_root(root).await;
    let output = exec::run_git(root, &args, timeout_s)
        .await
        .map_err(GitError::internal)?;
    let lower = output.output.to_ascii_lowercase();
    let rejected = !output.ok
        && (lower.contains("[rejected]")
            || lower.contains("non-fast-forward")
            || lower.contains("fetch first")
            || lower.contains("updates were rejected"));
    Ok(Push {
        ok: output.ok,
        rejected,
        mode,
        output: output.output,
        output_truncated: output.truncated,
    })
}

/// Finite-state Continue for a paused merge/rebase/cherry-pick/revert/am.
pub async fn continue_operation(
    service: &Scm,
    workspace_id: WorkspaceId,
    root: &Path,
    timeout_s: u64,
) -> Result<Continue, GitError> {
    let _guard = service.lock_root(root).await;
    let before = status(service, workspace_id.clone(), root, timeout_s).await;
    let Some(operation) = before.operation else {
        return Err(GitError::invalid(
            "Không có merge/rebase/cherry-pick/revert/am nào đang dừng.",
        ));
    };
    if !before.conflicts.is_empty() {
        return Err(GitError::invalid("Còn tệp xung đột chưa giải quyết."));
    }
    let args: &[&str] = match operation {
        GitOperationKind::Merge => &["commit", "--no-edit", "--cleanup=strip"],
        GitOperationKind::Rebase => &["rebase", "--continue"],
        GitOperationKind::CherryPick => &["cherry-pick", "--continue"],
        GitOperationKind::Revert => &["revert", "--continue"],
        GitOperationKind::Am => &["am", "--continue"],
    };
    let output = exec::run_git(root, args, timeout_s)
        .await
        .map_err(GitError::internal)?;
    let after = status(service, workspace_id, root, timeout_s).await;
    Ok(Continue {
        ok: output.ok,
        operation: after.operation,
        completed: after.operation.is_none(),
        conflicts: after.conflicts,
        output: output.output,
        output_truncated: output.truncated,
    })
}

/// Reads a JSON field as a string, accepting numbers as strings too.
pub(crate) fn value_string(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Files Git reports as changed or new, relative to the workspace root, which
/// may be a folder of the repository. Empty outside a repository.
pub async fn uncommitted_files(root: &Path, timeout_s: u64) -> Vec<String> {
    // Only names are needed, so not the full status with its branch queries.
    let list = |args: &'static [&'static str]| async move {
        exec::run_git(root, args, timeout_s)
            .await
            .ok()
            .filter(|output| output.ok)
            .map(|output| output.output)
    };
    let (changed, new) = tokio::join!(
        list(&["diff", "--name-only", "--relative", "-z", "HEAD"]),
        list(&["ls-files", "--others", "--exclude-standard", "-z"]),
    );
    // Before the first commit there is no HEAD to compare with.
    let changed = match changed {
        Some(changed) => Some(changed),
        None => list(&["diff", "--name-only", "--relative", "-z", "--cached"]).await,
    };
    // Warnings on stderr end up after the last name and match no file.
    let mut files: Vec<String> = [changed, new]
        .into_iter()
        .flatten()
        .flat_map(|names| {
            names
                .split('\0')
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    files.sort();
    files.dedup();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_parser_splits_staged_unstaged_untracked_and_conflicts() {
        let raw = "M  src/a.rs\0 M src/b.rs\0?? new.txt\0UU conflict.txt\0R  new.rs\0old.rs\0DD gone.txt\0AA both.txt\0";
        let parsed = parse_status_porcelain(raw);
        assert_eq!(parsed.staged.len(), 2, "{parsed:?}");
        assert_eq!(parsed.staged[0].path, "src/a.rs");
        assert_eq!(parsed.staged[0].status, "M");
        assert_eq!(parsed.staged[1].status, "R");
        assert_eq!(parsed.staged[1].orig_path.as_deref(), Some("old.rs"));
        assert_eq!(parsed.unstaged.len(), 1);
        assert_eq!(parsed.unstaged[0].path, "src/b.rs");
        assert_eq!(parsed.untracked, vec!["new.txt".to_string()]);
        assert_eq!(parsed.conflicts.len(), 3);
        assert_eq!(parsed.conflicts[0].kind, GitConflictKind::BothModified);
        assert_eq!(parsed.conflicts[1].kind, GitConflictKind::BothDeleted);
        assert_eq!(parsed.conflicts[2].kind, GitConflictKind::BothAdded);
    }

    #[test]
    fn name_status_parser_handles_statuses_and_renames() {
        let parsed = parse_name_status("M\ta.txt\0A\tb.txt\0R100\tnew.txt\0old.txt\0");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].status, "M");
        assert_eq!(parsed[1].path, "b.txt");
        assert_eq!(parsed[2].status, "R100");
        assert_eq!(parsed[2].orig_path.as_deref(), Some("old.txt"));
    }

    #[test]
    fn push_args_never_emit_plain_force_and_require_confirm_for_lease() {
        assert_eq!(push_args(GitPushMode::Normal, false).unwrap(), vec!["push"]);
        assert_eq!(push_args(GitPushMode::Normal, true).unwrap(), vec!["push"]);
        let lease = push_args(GitPushMode::ForceWithLease, true).unwrap();
        assert_eq!(lease, vec!["push", "--force-with-lease"]);
        assert!(
            !lease
                .iter()
                .any(|arg| *arg == "--force" || *arg == "-f" || arg.starts_with('+'))
        );
        let error = push_args(GitPushMode::ForceWithLease, false).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidParams);
    }
}
