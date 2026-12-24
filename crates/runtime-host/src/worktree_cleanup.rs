//! PH17 (TASK-ORCH-017): worktree listing and guarded cleanup.
//!
//! `worktree/list` reports every registry row with its age, on-disk size
//! (junctions/symlinks, `.git` and the top-level `target/` are never
//! followed/counted), Git state and source (background run or orchestration
//! dispatch). `worktree/cleanup_preview` matches cleanup rules and stores a
//! one-shot preview token (10 minute TTL) with the eligible ids.
//! `worktree/cleanup_apply` only accepts ids from that preview and re-checks
//! the keep rules (in use, active state, unmerged commits, dirty) before
//! deleting through the PH16-safe `discard_worktree_by_id`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{OptionalExtension, params};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::RunStatus;
use windagent_protocol::v3::{
    ErrorCode, OrchDispatchId, OrchRunId, OrchTaskId, RunState, SafeU64,
    WorktreeCleanupApplyParams, WorktreeCleanupApplyResult, WorktreeCleanupEntry,
    WorktreeCleanupPreviewParams, WorktreeCleanupPreviewResult, WorktreeCleanupRules,
    WorktreeFailedEntry, WorktreeGitState, WorktreeKeptEntry, WorktreeListEntry,
    WorktreeListParams, WorktreeListResult, WorktreeState,
};

use crate::git::repo::run_git;
use crate::scheduler::store::{SchedulerStore, WorktreeRow};
use crate::state::HostState;

/// Preview tokens expire after ten minutes and are single-use.
pub const PREVIEW_TTL_MS: u64 = 10 * 60 * 1000;
/// Maximum directory entries inspected for one size estimate.
pub const MAX_SIZE_ENTRIES: usize = 50_000;
/// Wall-clock budget for one size estimate.
pub const SIZE_BUDGET: Duration = Duration::from_millis(750);
/// Maximum unmerged commit subjects reported.
pub const MAX_UNMERGED_SUBJECTS: usize = 5;
const DAY_MS: u64 = 86_400_000;

fn safe(value: u64) -> SafeU64 {
    SafeU64::new(value)
}

fn now_safe() -> SafeU64 {
    safe(u64::try_from(windagent_store::eventlog::now_ms().max(0)).unwrap_or(0))
}

fn now_u64() -> u64 {
    now_safe().get()
}

#[derive(Debug, Clone)]
struct CleanupPreview {
    eligible_ids: HashSet<String>,
    rules: WorktreeCleanupRules,
    created_ms: u64,
    used: bool,
}

/// In-memory preview tokens (`HostState.worktree_cleanup`).
#[derive(Default)]
pub struct WorktreeCleanupState {
    previews: Mutex<HashMap<String, CleanupPreview>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirSize {
    pub bytes: u64,
    pub partial: bool,
    pub target_skipped: bool,
}

struct WalkState {
    size: DirSize,
    entries: usize,
    max_entries: usize,
    deadline: Instant,
    budget: Duration,
}

/// Sums regular-file sizes under `root` without following symlinks or
/// junctions (reparse points), skipping `.git` and the top-level `target/`.
/// Stops with `partial = true` after `max_entries` entries or `budget`.
pub(crate) fn dir_size_no_follow(root: &Path, max_entries: usize, budget: Duration) -> DirSize {
    let mut state = WalkState {
        size: DirSize::default(),
        entries: 0,
        max_entries,
        deadline: Instant::now(),
        budget,
    };
    walk_size(root, 0, &mut state);
    state.size
}

fn walk_size(dir: &Path, depth: usize, state: &mut WalkState) {
    if state.size.partial {
        return;
    }
    let Ok(reader) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in reader.flatten() {
        if state.size.partial {
            return;
        }
        state.entries += 1;
        if state.entries > state.max_entries
            || (state.entries.is_multiple_of(256) && state.deadline.elapsed() > state.budget)
        {
            state.size.partial = true;
            return;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        if file_type.is_dir() {
            if windagent_platform::fs::is_reparse_point(&path) {
                continue;
            }
            if depth == 0 && name == "target" {
                state.size.target_skipped = true;
                continue;
            }
            walk_size(&path, depth + 1, state);
        } else if file_type.is_file() {
            state.size.bytes = state.size.bytes.saturating_add(meta.len());
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StatusCounts {
    changed: u64,
    untracked: u64,
}

fn parse_status_porcelain(output: &str) -> StatusCounts {
    let mut counts = StatusCounts::default();
    for line in output.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        if line.trim_start().starts_with("??") {
            counts.untracked += 1;
        } else {
            counts.changed += 1;
        }
    }
    counts
}

async fn git_stdout(root: &Path, args: &[&str]) -> Option<String> {
    let result = run_git(root, args, CancellationToken::new()).await.ok()?;
    matches!(result.status, RunStatus::Exited { code: 0 }).then(|| {
        let mut text = result.head;
        if result.truncated {
            text.push_str(&result.tail);
        }
        text.trim().to_string()
    })
}

fn parse_unmerged_count(output: &str) -> Option<u64> {
    output.trim().parse::<u64>().ok()
}

/// Reads the worktree's Git facts. Fail-closed: any Git command that cannot
/// answer (corrupt repository, unreadable status, unparseable commit count,
/// missing base) returns `None` so the caller keeps the worktree as
/// `git_unknown` instead of assuming it is clean/unmerged-free.
///
/// The unmerged-commit base is `base_sha` when non-empty, otherwise the
/// current `HEAD` of the main checkout at `main_root`; when neither can be
/// resolved the inspection fails.
async fn inspect_git(
    worktree: &Path,
    base_sha: Option<&str>,
    main_root: Option<&Path>,
) -> Option<WorktreeGitState> {
    let head_sha = git_stdout(worktree, &["rev-parse", "HEAD"]).await?;
    if head_sha.is_empty() {
        return None;
    }
    let branch = git_stdout(worktree, &["symbolic-ref", "--short", "-q", "HEAD"])
        .await
        .filter(|name| !name.is_empty());
    // A failed status check must never look like a clean worktree.
    let status = git_stdout(worktree, &["status", "--porcelain"]).await?;
    let counts = parse_status_porcelain(&status);
    let dirty = counts.changed + counts.untracked > 0;
    let base = match base_sha.filter(|base| !base.is_empty()) {
        Some(base) => base.to_string(),
        None => {
            let root = main_root?;
            let main_head = git_stdout(root, &["rev-parse", "HEAD"]).await?;
            if main_head.is_empty() {
                return None;
            }
            main_head
        }
    };
    let range = format!("{base}..HEAD");
    let count_output = git_stdout(worktree, &["rev-list", "--count", &range]).await?;
    let unmerged_commits = parse_unmerged_count(&count_output)?;
    let mut unmerged_subjects = Vec::new();
    if unmerged_commits > 0
        && let Some(log) = git_stdout(
            worktree,
            &["log", "--no-color", "--format=%s", "-n", "5", &range],
        )
        .await
    {
        unmerged_subjects = log
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(MAX_UNMERGED_SUBJECTS)
            .map(str::to_string)
            .collect();
    }
    Some(WorktreeGitState {
        head_sha,
        branch,
        dirty,
        changed_files: safe(counts.changed),
        untracked_files: safe(counts.untracked),
        unmerged_commits: safe(unmerged_commits),
        unmerged_subjects,
    })
}

/// Latest orchestration dispatch whose worker used `worktree_id`.
fn orch_source(
    store: &SchedulerStore,
    worktree_id: &str,
) -> Option<(OrchRunId, OrchDispatchId, OrchTaskId)> {
    store
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT d.run_id, d.id, d.task_id FROM orch_workers w \
                 JOIN orch_dispatches d ON d.id = w.dispatch_id \
                 WHERE w.worktree_id = ?1 ORDER BY d.created_ms DESC, d.id DESC LIMIT 1",
            )?;
            stmt.query_row(params![worktree_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .optional()
            .map_err(Into::into)
        })
        .ok()
        .flatten()
        .map(|(run_id, dispatch_id, task_id)| {
            (
                OrchRunId::from(run_id),
                OrchDispatchId::from(dispatch_id),
                OrchTaskId::from(task_id),
            )
        })
}

fn orch_in_use(store: &SchedulerStore, worktree_id: &str) -> bool {
    store
        .with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM orch_workers w \
                 JOIN orch_dispatches d ON d.id = w.dispatch_id \
                 WHERE w.worktree_id = ?1 AND ( \
                   d.state IN ('pending', 'dispatched') OR \
                   w.state IN ('starting', 'ready', 'stopping', 'start_unknown', 'stop_unknown') \
                 )",
                params![worktree_id],
                |row| row.get(0),
            )?;
            Ok(count)
        })
        .map(|count| count > 0)
        .unwrap_or(false)
}

fn active_state(row: &WorktreeRow) -> bool {
    matches!(row.state, WorktreeState::Creating | WorktreeState::Merging)
}

fn run_in_use(state: &HostState, row: &WorktreeRow) -> bool {
    let Some(run_id) = &row.run_id else {
        return false;
    };
    state
        .scheduler
        .run_row(run_id)
        .map(|run| {
            matches!(
                run.state,
                RunState::Queued
                    | RunState::Running
                    | RunState::NeedsApproval
                    | RunState::Interrupted
            )
        })
        .unwrap_or(false)
}

fn is_in_use(state: &HostState, row: &WorktreeRow) -> bool {
    active_state(row)
        || run_in_use(state, row)
        || orch_in_use(state.scheduler.store(), &row.worktree_id)
}

/// Main checkout root for the registry row's workspace, when known.
fn main_root(state: &HostState, row: &WorktreeRow) -> Option<PathBuf> {
    let workspace_id = row.workspace_id.as_ref()?;
    let record = state.record(workspace_id)?;
    Some(PathBuf::from(record.root))
}

async fn inspect_row(state: &HostState, row: &WorktreeRow, now_ms: u64) -> WorktreeListEntry {
    let path = PathBuf::from(&row.path);
    let exists = std::fs::symlink_metadata(&path).is_ok();
    let size = if exists {
        let walk_path = path.clone();
        tokio::task::spawn_blocking(move || {
            dir_size_no_follow(&walk_path, MAX_SIZE_ENTRIES, SIZE_BUDGET)
        })
        .await
        .unwrap_or_default()
    } else {
        DirSize::default()
    };
    let git = if exists {
        let root = main_root(state, row);
        inspect_git(&path, Some(row.base_head_sha.as_str()), root.as_deref()).await
    } else {
        None
    };
    let in_use = is_in_use(state, row);
    let (orch_run_id, orch_dispatch_id, orch_task_id) =
        match orch_source(state.scheduler.store(), &row.worktree_id) {
            Some((run_id, dispatch_id, task_id)) => {
                (Some(run_id), Some(dispatch_id), Some(task_id))
            }
            None => (None, None, None),
        };
    let age_ms = now_ms.saturating_sub(u64::try_from(row.created_at_ms.max(0)).unwrap_or(0));
    WorktreeListEntry {
        worktree_id: row.worktree_id.clone(),
        path: row.path.clone(),
        state: row.state,
        workspace_id: row.workspace_id.clone(),
        run_id: row.run_id.clone(),
        orch_run_id,
        orch_dispatch_id,
        orch_task_id,
        changeset_id: row.changeset_id.clone(),
        created_at_ms: safe(u64::try_from(row.created_at_ms.max(0)).unwrap_or(0)),
        finished_at_ms: row
            .finished_at_ms
            .map(|value| safe(u64::try_from(value.max(0)).unwrap_or(0))),
        age_ms: safe(age_ms),
        exists,
        size_bytes: safe(size.bytes),
        size_partial: size.partial,
        target_skipped: size.target_skipped,
        in_use,
        git,
    }
}

/// Resolves and validates preview rules.
fn resolve_rules(params: &WorktreeCleanupPreviewParams) -> Result<WorktreeCleanupRules, ErrorCode> {
    let states = params
        .states
        .clone()
        .unwrap_or_else(|| vec![WorktreeState::Leftover, WorktreeState::Discarded]);
    for state in &states {
        if !matches!(
            state,
            WorktreeState::Leftover | WorktreeState::Discarded | WorktreeState::Ready
        ) {
            return Err(ErrorCode::InvalidParams);
        }
    }
    Ok(WorktreeCleanupRules {
        older_than_days: params.older_than_days.unwrap_or(0),
        states,
        workspace_id: params.workspace_id.clone(),
        include_dirty: params.include_dirty.unwrap_or(false),
    })
}

fn matches_rules(row: &WorktreeRow, rules: &WorktreeCleanupRules, now_ms: u64) -> bool {
    if !rules.states.contains(&row.state) {
        return false;
    }
    if let Some(workspace_id) = &rules.workspace_id
        && row.workspace_id.as_ref() != Some(workspace_id)
    {
        return false;
    }
    if rules.older_than_days == 0 {
        return true;
    }
    let created = u64::try_from(row.created_at_ms.max(0)).unwrap_or(0);
    let age = now_ms.saturating_sub(created);
    age > u64::from(rules.older_than_days).saturating_mul(DAY_MS)
}

/// Decides whether a rule-matched worktree is eligible for deletion.
/// `(eligible, keep_reason)`.
fn eligibility(
    exists: bool,
    active: bool,
    in_use: bool,
    git: Option<&WorktreeGitState>,
    include_dirty: bool,
) -> (bool, Option<&'static str>) {
    if active {
        return (false, Some("active_state"));
    }
    if in_use {
        return (false, Some("in_use"));
    }
    if !exists {
        return (true, None);
    }
    let Some(git) = git else {
        return (false, Some("git_unknown"));
    };
    if git.unmerged_commits.get() > 0 {
        return (false, Some("unmerged_commits"));
    }
    if git.dirty && !include_dirty {
        return (false, Some("dirty"));
    }
    (true, None)
}

fn prune_previews(previews: &mut HashMap<String, CleanupPreview>, now_ms: u64) {
    previews.retain(|_, preview| {
        !preview.used && now_ms.saturating_sub(preview.created_ms) <= PREVIEW_TTL_MS
    });
}

/// `worktree/list`: every registry row with age, size, Git state and source.
pub async fn list_worktrees(
    state: &Arc<HostState>,
    params: WorktreeListParams,
) -> Result<WorktreeListResult, ErrorCode> {
    let rows = state
        .scheduler
        .list_worktrees()
        .map_err(|_| ErrorCode::Internal)?;
    let now = now_u64();
    let mut worktrees = Vec::new();
    for row in &rows {
        if let Some(workspace_id) = &params.workspace_id
            && row.workspace_id.as_ref() != Some(workspace_id)
        {
            continue;
        }
        worktrees.push(inspect_row(state, row, now).await);
    }
    Ok(WorktreeListResult {
        worktrees,
        generated_at_ms: safe(now),
    })
}

/// `worktree/cleanup_preview`: matches rules, stores a one-shot token and
/// returns the candidates with keep reasons.
pub async fn preview_cleanup(
    state: &Arc<HostState>,
    params: WorktreeCleanupPreviewParams,
) -> Result<WorktreeCleanupPreviewResult, ErrorCode> {
    let rules = resolve_rules(&params)?;
    let rows = state
        .scheduler
        .list_worktrees()
        .map_err(|_| ErrorCode::Internal)?;
    let now = now_u64();
    let mut entries = Vec::new();
    let mut eligible_ids = Vec::new();
    let mut total_eligible_bytes = 0u64;
    for row in &rows {
        if !matches_rules(row, &rules, now) {
            continue;
        }
        let inspected = inspect_row(state, row, now).await;
        let (eligible, keep_reason) = eligibility(
            inspected.exists,
            active_state(row),
            inspected.in_use,
            inspected.git.as_ref(),
            rules.include_dirty,
        );
        if eligible {
            eligible_ids.push(row.worktree_id.clone());
            total_eligible_bytes = total_eligible_bytes.saturating_add(inspected.size_bytes.get());
        }
        entries.push(WorktreeCleanupEntry {
            worktree_id: inspected.worktree_id,
            path: inspected.path,
            state: inspected.state,
            age_ms: inspected.age_ms,
            size_bytes: inspected.size_bytes,
            size_partial: inspected.size_partial,
            target_skipped: inspected.target_skipped,
            exists: inspected.exists,
            in_use: inspected.in_use,
            workspace_id: inspected.workspace_id,
            run_id: inspected.run_id,
            orch_run_id: inspected.orch_run_id,
            orch_dispatch_id: inspected.orch_dispatch_id,
            orch_task_id: inspected.orch_task_id,
            git: inspected.git,
            eligible,
            keep_reason: keep_reason.map(str::to_string),
        });
    }
    let token = uuid::Uuid::new_v4().to_string();
    {
        let mut previews = state
            .worktree_cleanup
            .previews
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_previews(&mut previews, now);
        previews.insert(
            token.clone(),
            CleanupPreview {
                eligible_ids: eligible_ids.iter().cloned().collect(),
                rules: rules.clone(),
                created_ms: now,
                used: false,
            },
        );
    }
    Ok(WorktreeCleanupPreviewResult {
        preview_token: token,
        generated_at_ms: safe(now),
        rules,
        entries,
        eligible_ids,
        total_eligible_bytes: safe(total_eligible_bytes),
    })
}

fn kept_from_row(
    row: &WorktreeRow,
    reason: &str,
    detail: Option<String>,
    git: Option<&WorktreeGitState>,
) -> WorktreeKeptEntry {
    WorktreeKeptEntry {
        worktree_id: row.worktree_id.clone(),
        reason: reason.to_string(),
        detail,
        branch: git.and_then(|git| git.branch.clone()),
        head_sha: git.map(|git| git.head_sha.clone()),
        unmerged_commits: git.map(|git| git.unmerged_commits),
        unmerged_subjects: git
            .map(|git| git.unmerged_subjects.clone())
            .unwrap_or_default(),
    }
}

/// `worktree/cleanup_apply`: validates the one-shot token and that every id
/// belongs to the preview's eligible ids, then re-checks the keep rules and
/// deletes through `discard_worktree_by_id`.
pub async fn apply_cleanup(
    state: &Arc<HostState>,
    params: WorktreeCleanupApplyParams,
) -> Result<WorktreeCleanupApplyResult, ErrorCode> {
    let mut requested: Vec<String> = Vec::new();
    for id in &params.worktree_ids {
        if !requested.contains(id) {
            requested.push(id.clone());
        }
    }
    if requested.is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    let now = now_u64();
    let rules = {
        let mut previews = state
            .worktree_cleanup
            .previews
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_previews(&mut previews, now);
        let Some(preview) = previews.get_mut(&params.preview_token) else {
            return Err(ErrorCode::LifecycleConflict);
        };
        if preview.used {
            return Err(ErrorCode::LifecycleConflict);
        }
        if requested
            .iter()
            .any(|id| !preview.eligible_ids.contains(id))
        {
            return Err(ErrorCode::InvalidParams);
        }
        preview.used = true;
        preview.rules.clone()
    };

    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    let mut failed = Vec::new();
    for worktree_id in &requested {
        let row = match state.scheduler.get_worktree(worktree_id) {
            Ok(Some(row)) => row,
            Ok(None) => {
                failed.push(WorktreeFailedEntry {
                    worktree_id: worktree_id.clone(),
                    error: "not_found".to_string(),
                });
                continue;
            }
            Err(error) => {
                failed.push(WorktreeFailedEntry {
                    worktree_id: worktree_id.clone(),
                    error: error.to_string(),
                });
                continue;
            }
        };
        if active_state(&row) {
            kept.push(kept_from_row(&row, "active_state", None, None));
            continue;
        }
        if is_in_use(state, &row) {
            kept.push(kept_from_row(&row, "in_use", None, None));
            continue;
        }
        let path = PathBuf::from(&row.path);
        let exists = std::fs::symlink_metadata(&path).is_ok();
        let git = if exists {
            let root = main_root(state, &row);
            inspect_git(&path, Some(row.base_head_sha.as_str()), root.as_deref()).await
        } else {
            None
        };
        let (eligible, reason) =
            eligibility(exists, false, false, git.as_ref(), rules.include_dirty);
        if !eligible {
            let reason = reason.unwrap_or("kept");
            let detail = match reason {
                "unmerged_commits" => Some(format!(
                    "{} commit(s) not merged into the main checkout",
                    git.as_ref()
                        .map(|git| git.unmerged_commits.get())
                        .unwrap_or(0)
                )),
                "dirty" => Some("uncommitted changes".to_string()),
                "git_unknown" => Some("cannot read git state".to_string()),
                _ => None,
            };
            kept.push(kept_from_row(&row, reason, detail, git.as_ref()));
            continue;
        }
        match crate::scheduler::executor::discard_worktree_by_id(state, worktree_id).await {
            Ok(()) => deleted.push(worktree_id.clone()),
            Err(error) => failed.push(WorktreeFailedEntry {
                worktree_id: worktree_id.clone(),
                error,
            }),
        }
    }
    state.log.log(
        "worktree_cleanup_applied",
        json!({
            "deleted": &deleted,
            "kept": kept.iter().map(|entry| (&entry.worktree_id, &entry.reason)).collect::<Vec<_>>(),
            "failed": failed.iter().map(|entry| (&entry.worktree_id, &entry.error)).collect::<Vec<_>>(),
            "include_dirty": rules.include_dirty,
        }),
    );
    Ok(WorktreeCleanupApplyResult {
        applied_at_ms: safe(now_u64()),
        deleted,
        kept,
        failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "windagent-wt-cleanup-{name}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn dir_size_sums_files_skips_git_and_top_level_target_and_respects_caps() {
        let root = temp_dir("size");
        std::fs::write(root.join("a.txt"), vec![0u8; 100]).unwrap();
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/b.txt"), vec![0u8; 50]).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/HEAD"), vec![0u8; 999]).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join("target/debug/out"), vec![0u8; 10_000]).unwrap();
        // A nested directory named target is ordinary content.
        std::fs::create_dir_all(root.join("nested/target")).unwrap();
        std::fs::write(root.join("nested/target/keep"), vec![0u8; 7]).unwrap();

        let size = dir_size_no_follow(&root, MAX_SIZE_ENTRIES, Duration::from_secs(5));
        assert_eq!(size.bytes, 100 + 50 + 7);
        assert!(size.target_skipped);
        assert!(!size.partial);

        // Entry cap marks the result partial.
        let partial = dir_size_no_follow(&root, 2, Duration::from_secs(5));
        assert!(partial.partial);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn status_porcelain_counts_changed_and_untracked() {
        let counts = parse_status_porcelain(" M src/a.rs\n?? new.txt\nA  b.txt\n");
        assert_eq!(counts.changed, 2);
        assert_eq!(counts.untracked, 1);
        assert_eq!(parse_status_porcelain(""), StatusCounts::default());
    }

    #[test]
    fn eligibility_keeps_active_in_use_unmerged_dirty_and_unknown() {
        let clean = WorktreeGitState {
            head_sha: "abc".into(),
            branch: None,
            dirty: false,
            changed_files: safe(0),
            untracked_files: safe(0),
            unmerged_commits: safe(0),
            unmerged_subjects: vec![],
        };
        assert_eq!(eligibility(false, false, false, None, false), (true, None));
        assert_eq!(
            eligibility(true, true, false, Some(&clean), true),
            (false, Some("active_state"))
        );
        assert_eq!(
            eligibility(true, false, true, Some(&clean), true),
            (false, Some("in_use"))
        );
        assert_eq!(
            eligibility(true, false, false, None, true),
            (false, Some("git_unknown"))
        );
        let ahead = WorktreeGitState {
            unmerged_commits: safe(2),
            unmerged_subjects: vec!["a".into(), "b".into()],
            ..clean.clone()
        };
        assert_eq!(
            eligibility(true, false, false, Some(&ahead), true),
            (false, Some("unmerged_commits"))
        );
        let dirty = WorktreeGitState {
            dirty: true,
            changed_files: safe(1),
            ..clean.clone()
        };
        assert_eq!(
            eligibility(true, false, false, Some(&dirty), false),
            (false, Some("dirty"))
        );
        assert_eq!(
            eligibility(true, false, false, Some(&dirty), true),
            (true, None)
        );
        assert_eq!(
            eligibility(true, false, false, Some(&clean), false),
            (true, None)
        );
    }

    #[test]
    fn preview_rules_match_state_age_workspace_and_reject_active_states() {
        let rules = resolve_rules(&WorktreeCleanupPreviewParams {
            older_than_days: Some(7),
            states: None,
            workspace_id: None,
            include_dirty: None,
        })
        .unwrap();
        assert_eq!(rules.older_than_days, 7);
        assert_eq!(
            rules.states,
            vec![WorktreeState::Leftover, WorktreeState::Discarded]
        );
        assert!(!rules.include_dirty);
        let now = 10 * DAY_MS;
        let mut row = WorktreeRow {
            worktree_id: "wt".into(),
            run_id: None,
            workspace_id: Some(windagent_protocol::v3::WorkspaceId::from("ws")),
            path: "p".into(),
            base_head_sha: String::new(),
            state: WorktreeState::Leftover,
            changeset_id: None,
            created_at_ms: (now - 8 * DAY_MS) as i64,
            finished_at_ms: None,
        };
        assert!(matches_rules(&row, &rules, now));
        row.created_at_ms = (now - 7 * DAY_MS) as i64;
        assert!(!matches_rules(&row, &rules, now), "must be strictly older");
        row.created_at_ms = (now - 8 * DAY_MS) as i64;
        row.state = WorktreeState::Ready;
        assert!(!matches_rules(&row, &rules, now));
        row.state = WorktreeState::Leftover;
        let other_ws = WorktreeCleanupRules {
            workspace_id: Some(windagent_protocol::v3::WorkspaceId::from("other")),
            ..rules.clone()
        };
        assert!(!matches_rules(&row, &other_ws, now));
        let zero_days = WorktreeCleanupRules {
            older_than_days: 0,
            ..rules
        };
        assert!(matches_rules(&row, &zero_days, now));
        assert_eq!(
            resolve_rules(&WorktreeCleanupPreviewParams {
                older_than_days: None,
                states: Some(vec![WorktreeState::Merging]),
                workspace_id: None,
                include_dirty: None,
            }),
            Err(ErrorCode::InvalidParams)
        );
    }

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("windagent-wt-git-{name}-{}", uuid::Uuid::new_v4()))
    }

    fn git_cmd(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn git_repo(name: &str) -> (PathBuf, String) {
        let repo = temp_path(name);
        std::fs::create_dir_all(&repo).unwrap();
        git_cmd(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "demo\n").unwrap();
        git_cmd(&repo, &["add", "README.md"]);
        git_cmd(&repo, &["commit", "-q", "-m", "initial"]);
        let head = git_cmd(&repo, &["rev-parse", "HEAD"]);
        (repo, head)
    }

    fn linked_worktree(repo: &Path, name: &str) -> PathBuf {
        let path = temp_path(name);
        git_cmd(
            repo,
            &[
                "worktree",
                "add",
                "--detach",
                path.to_string_lossy().as_ref(),
                "HEAD",
            ],
        );
        path
    }

    fn cleanup(repo: &Path, worktree: &Path) {
        let _ = std::fs::remove_dir_all(repo);
        let _ = std::fs::remove_dir_all(worktree);
    }

    #[tokio::test]
    async fn failed_git_status_is_fail_closed() {
        let (repo, head) = git_repo("status");
        let wt = linked_worktree(&repo, "status-wt");
        let clean = inspect_git(&wt, Some(&head), None)
            .await
            .expect("clean worktree");
        assert!(!clean.dirty);
        assert_eq!(clean.unmerged_commits.get(), 0);

        // Corrupt the worktree index so `git status --porcelain` fails while
        // `rev-parse HEAD` still works; the inspection must not look clean.
        let git_dir = git_cmd(&wt, &["rev-parse", "--absolute-git-dir"]);
        std::fs::write(Path::new(&git_dir).join("index"), b"corrupt index").unwrap();
        assert!(inspect_git(&wt, Some(&head), None).await.is_none());
        cleanup(&repo, &wt);
    }

    #[tokio::test]
    async fn failed_rev_list_and_parse_error_are_fail_closed() {
        let (repo, _head) = git_repo("revlist");
        let wt = linked_worktree(&repo, "revlist-wt");
        // An unknown base commit makes `rev-list --count` fail.
        assert!(
            inspect_git(&wt, Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef"), None)
                .await
                .is_none()
        );
        assert_eq!(parse_unmerged_count("3\n"), Some(3));
        assert_eq!(parse_unmerged_count(" 0 "), Some(0));
        assert_eq!(parse_unmerged_count("not-a-number"), None);
        assert_eq!(parse_unmerged_count(""), None);
        cleanup(&repo, &wt);
    }

    #[tokio::test]
    async fn missing_base_sha_compares_against_main_head_or_keeps_the_worktree() {
        let (repo, _head) = git_repo("nobase");
        let wt = linked_worktree(&repo, "nobase-wt");
        std::fs::write(wt.join("ahead.txt"), "committed\n").unwrap();
        git_cmd(&wt, &["add", "ahead.txt"]);
        git_cmd(&wt, &["commit", "-q", "-m", "worktree ahead"]);

        // Missing or empty base falls back to the main checkout HEAD.
        for base in [None, Some("")] {
            let git = inspect_git(&wt, base, Some(&repo))
                .await
                .expect("main checkout base");
            assert_eq!(git.unmerged_commits.get(), 1, "base {base:?}");
            assert_eq!(git.unmerged_subjects, vec!["worktree ahead"]);
        }
        // Without a usable main checkout the inspection fails closed.
        assert!(inspect_git(&wt, None, None).await.is_none());
        assert!(inspect_git(&wt, Some(""), None).await.is_none());
        let not_a_repo = temp_dir("not-a-repo");
        assert!(inspect_git(&wt, None, Some(&not_a_repo)).await.is_none());
        let _ = std::fs::remove_dir_all(&not_a_repo);
        cleanup(&repo, &wt);
    }

    #[tokio::test]
    async fn broken_repository_is_fail_closed() {
        let (repo, head) = git_repo("broken");
        let wt = linked_worktree(&repo, "broken-wt");
        std::fs::remove_file(wt.join(".git")).unwrap();
        assert!(inspect_git(&wt, Some(&head), None).await.is_none());

        let wt2 = linked_worktree(&repo, "broken-wt2");
        std::fs::write(wt2.join(".git"), "not a gitdir pointer\n").unwrap();
        assert!(inspect_git(&wt2, Some(&head), None).await.is_none());
        cleanup(&repo, &wt);
        let _ = std::fs::remove_dir_all(&wt2);
    }
}
