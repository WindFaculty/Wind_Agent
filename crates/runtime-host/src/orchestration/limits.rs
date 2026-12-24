//! Resource limits for orchestration workers (DOC-AUTO-005 · DES-ORCH-012,
//! DES-ORCH-013; TASK-ORCH-010): disk probe before launch, per-worker
//! `target/` location and cleanup, and cap/budget failure classification.

use std::path::{Path, PathBuf};

use windagent_agent::summary::{BACKGROUND_TOKEN_CAP_MARKER, BACKGROUND_TURN_CAP_MARKER};

use crate::base::Base;

/// Minimum free bytes for every directory that reports a value; `None` when
/// no directory could be probed (the caller treats `None` as not enough).
#[must_use]
pub fn free_disk_for_dirs(dirs: &[PathBuf], probe: &dyn Fn(&Path) -> Option<u64>) -> Option<u64> {
    let mut minimum: Option<u64> = None;
    for dir in dirs {
        if let Some(free) = probe(dir) {
            minimum = Some(minimum.map_or(free, |current| current.min(free)));
        }
    }
    minimum
}

#[cfg(debug_assertions)]
mod test_seam {
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_FREE_DISK_BYTES: AtomicU64 = AtomicU64::new(u64::MAX);

    pub(super) fn override_value() -> Option<u64> {
        let value = TEST_FREE_DISK_BYTES.load(Ordering::SeqCst);
        (value != u64::MAX).then_some(value)
    }

    pub(super) fn set(value: Option<u64>) {
        TEST_FREE_DISK_BYTES.store(value.unwrap_or(u64::MAX), Ordering::SeqCst);
    }
}

/// Test seam (debug builds only): forces the free-disk value reported to the
/// worker scheduler; `None` restores real probing.
pub fn set_test_free_disk_bytes(value: Option<u64>) {
    #[cfg(debug_assertions)]
    test_seam::set(value);
    #[cfg(not(debug_assertions))]
    let _ = value;
}

/// Free bytes for a worker launch (Q10, chốt #1): probes both the profile
/// root (worktrees + targets) and the main workspace, taking the smaller
/// value; when one drive cannot be probed the other is used; when neither can
/// be probed returns `None` (fail-closed: the caller treats it as not enough).
/// Kept as the single policy function so a future Q10 change touches one place.
#[must_use]
pub(crate) fn worker_free_disk_bytes(state: &Base, workspace_root: &Path) -> Option<u64> {
    #[cfg(debug_assertions)]
    if let Some(value) = test_seam::override_value() {
        return Some(value);
    }
    let dirs = [
        state.profile_root.root().to_path_buf(),
        workspace_root.to_path_buf(),
    ];
    free_disk_for_dirs(&dirs, &|dir| windagent_vm::disk_free_bytes(dir))
}

/// Threshold bytes for `min_free_disk_gb` (0 disables the disk check).
#[must_use]
pub fn disk_threshold_bytes(min_free_disk_gb: u64) -> u64 {
    min_free_disk_gb.saturating_mul(1024 * 1024 * 1024)
}

/// Validates a dispatch id used as a single directory component
/// (`[A-Za-z0-9_-]+`; no separators or dot segments).
#[must_use]
pub fn valid_dispatch_id(dispatch_id: &str) -> bool {
    !dispatch_id.is_empty()
        && dispatch_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Root directory holding every worker's `CARGO_TARGET_DIR` (chốt #4: every
/// worker, worktree or shared, builds outside its workspace here).
#[must_use]
pub fn worker_targets_root(profile_root: &Path) -> PathBuf {
    profile_root.join("orchestration").join("targets")
}

/// `target_dir` of one dispatch (`None` when the id is not a safe component).
#[must_use]
pub fn worker_target_dir(profile_root: &Path, dispatch_id: &str) -> Option<PathBuf> {
    if !valid_dispatch_id(dispatch_id) {
        return None;
    }
    let root = worker_targets_root(profile_root);
    let target = root.join(dispatch_id);
    (target.parent() == Some(root.as_path())).then_some(target)
}

/// Creates the shared `orchestration/targets` parent before a worker launch.
pub(crate) fn prepare_worker_targets_root(profile_root: &Path) -> Result<PathBuf, String> {
    let root = worker_targets_root(profile_root);
    std::fs::create_dir_all(&root)
        .map_err(|error| format!("cannot create {}: {error}", root.display()))?;
    Ok(root)
}

fn is_link(metadata: &std::fs::Metadata, path: &Path) -> bool {
    metadata.file_type().is_symlink() || windagent_platform::fs::is_reparse_point(path)
}

fn unlink_target_link(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        match std::fs::remove_dir(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(dir_error) => match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(dir_error.to_string()),
            },
        }
    }
    #[cfg(not(windows))]
    {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Removes `<profile>/orchestration/targets/<dispatch_id>` if present. Never
/// deletes anything outside that single root; a symlink/junction target is
/// unlinked without recursing into its destination.
pub(crate) fn cleanup_target_dir(profile_root: &Path, dispatch_id: &str) -> Result<(), String> {
    let target = worker_target_dir(profile_root, dispatch_id)
        .ok_or_else(|| "invalid dispatch id".to_string())?;
    let metadata = match std::fs::symlink_metadata(&target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if is_link(&metadata, &target) {
        unlink_target_link(&target)?;
    } else if metadata.is_dir() {
        std::fs::remove_dir_all(&target).map_err(|error| error.to_string())?;
    } else {
        std::fs::remove_file(&target).map_err(|error| error.to_string())?;
    }
    // Best-effort prune of the empty shared root; non-empty is fine.
    let _ = std::fs::remove_dir(worker_targets_root(profile_root));
    Ok(())
}

/// Removes the worker target dir and logs the outcome; errors never fail the
/// caller's settlement.
pub(crate) fn cleanup_worker_target(state: &Base, dispatch_id: &str) {
    let target = worker_target_dir(state.profile_root.root(), dispatch_id);
    match cleanup_target_dir(state.profile_root.root(), dispatch_id) {
        Ok(()) => {
            if let Some(target) = target
                && !target.exists()
            {
                state.log.log(
                    "worker_target_cleaned",
                    serde_json::json!({
                        "dispatch_id": dispatch_id,
                        "path": target.display().to_string(),
                    }),
                );
            }
        }
        Err(error) => state.log.log(
            "worker_target_cleanup_failed",
            serde_json::json!({
                "dispatch_id": dispatch_id,
                "path": target.map(|path| path.display().to_string()),
                "error": error,
            }),
        ),
    }
}

/// A limit that stopped a worker, kept structured so both its internal
/// summary and the Vietnamese line shown to the owner come from the same data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerFailure {
    Timeout(u64),
    TurnCap(u64),
    TokenCap(u64),
    BudgetExhausted(String),
}

impl WorkerFailure {
    /// Internal summary kept on the dispatch row and its mail.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Timeout(secs) => format!("timeout: per-run timeout {secs}s exceeded"),
            Self::TurnCap(turns) => format!("turn cap: per-run turn cap {turns} exceeded"),
            Self::TokenCap(tokens) => format!("token cap: per-run token cap {tokens} exceeded"),
            Self::BudgetExhausted(message) => format!("budget_exhausted: {message}"),
        }
    }

    /// Line shown as the worker activity and log entry.
    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::Timeout(secs) => format!("Dừng vì quá thời gian ({secs} giây)"),
            Self::TurnCap(turns) => format!("Dừng vì đã chạy đủ {turns} lượt"),
            Self::TokenCap(tokens) => format!("Dừng vì đã dùng hết {tokens} token"),
            Self::BudgetExhausted(_) => "Dừng vì đã hết ngân sách".to_string(),
        }
    }
}

/// Maps a worker turn result to the cap/budget failure reason (PH10):
/// wall-clock timeout, turn cap, token cap or gateway background budget.
/// Returns `None` for ordinary turn results (handled by the PH08 paths).
#[must_use]
pub fn classify_worker_failure(
    outcome: &Result<windagent_agent::turn::TurnOutcome, String>,
    timed_out: bool,
    cap_turns: u64,
    cap_tokens: u64,
    cap_timeout_secs: u64,
) -> Option<WorkerFailure> {
    if timed_out {
        return Some(WorkerFailure::Timeout(cap_timeout_secs));
    }
    let Ok(turn) = outcome else {
        return None;
    };
    let error = turn.error.clone().unwrap_or_default();
    if error.contains(BACKGROUND_TURN_CAP_MARKER)
        || turn.stop_reason.contains(BACKGROUND_TURN_CAP_MARKER)
    {
        return Some(WorkerFailure::TurnCap(cap_turns));
    }
    if error.contains(BACKGROUND_TOKEN_CAP_MARKER)
        || turn.stop_reason.contains(BACKGROUND_TOKEN_CAP_MARKER)
    {
        return Some(WorkerFailure::TokenCap(cap_tokens));
    }
    if turn.stop_reason == "budget_exhausted" {
        let message = if error.trim().is_empty() {
            "background budget exhausted".to_string()
        } else {
            error
        };
        return Some(WorkerFailure::BudgetExhausted(message));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn free_disk_for_dirs_takes_minimum_and_ignores_probe_failures() {
        let dirs = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        let value = free_disk_for_dirs(&dirs, &|dir| match dir.to_str().unwrap() {
            "a" => Some(500),
            "b" => None,
            "c" => Some(300),
            _ => None,
        });
        assert_eq!(value, Some(300));
        assert_eq!(
            free_disk_for_dirs(&dirs, &|_| None),
            None,
            "all probes failing is None (fail-closed)"
        );
        let calls = AtomicUsize::new(0);
        assert_eq!(
            free_disk_for_dirs(&[], &|_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Some(1)
            }),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn disk_threshold_is_gib_and_zero_disables() {
        assert_eq!(disk_threshold_bytes(0), 0);
        assert_eq!(disk_threshold_bytes(1), 1024 * 1024 * 1024);
        assert_eq!(disk_threshold_bytes(40), 40 * 1024 * 1024 * 1024);
        assert_eq!(disk_threshold_bytes(u64::MAX), u64::MAX);
    }

    #[test]
    fn worker_target_dir_accepts_only_single_safe_component() {
        let root = Path::new("C:/profile");
        assert_eq!(
            worker_target_dir(root, "disp_abc-123"),
            Some(
                root.join("orchestration")
                    .join("targets")
                    .join("disp_abc-123")
            )
        );
        for bad in ["", "..", "../x", "a/b", "a\\b", "C:x", "disp 1", "disp.1"] {
            assert!(worker_target_dir(root, bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn worker_target_dir_stays_inside_profile_targets_root() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let target = worker_target_dir(profile, "disp_1").unwrap();
        assert!(target.starts_with(profile.join("orchestration").join("targets")));
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("marker.txt"), "x").unwrap();
        cleanup_target_dir(profile, "disp_1").unwrap();
        assert!(!target.exists());
        // Idempotent when already gone; invalid ids are rejected.
        cleanup_target_dir(profile, "disp_1").unwrap();
        assert!(cleanup_target_dir(profile, "../escape").is_err());
        assert!(cleanup_target_dir(profile, "").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_unlinks_junction_without_touching_destination() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "keep").unwrap();
        let target = worker_target_dir(profile, "disp_link").unwrap();
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &target.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .output()
            .expect("mklink");
        assert!(status.status.success(), "mklink failed: {status:?}");
        assert!(std::fs::symlink_metadata(&target).is_ok());
        cleanup_target_dir(profile, "disp_link").unwrap();
        assert!(
            std::fs::symlink_metadata(&target).is_err(),
            "junction itself must be removed"
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "keep",
            "junction destination content must stay intact"
        );
    }

    fn turn(
        state: windagent_session_api::TurnState,
        stop: &str,
        error: Option<&str>,
    ) -> windagent_agent::turn::TurnOutcome {
        windagent_agent::turn::TurnOutcome {
            turn_id: windagent_types::TurnId::from("turn_1"),
            state,
            stop_reason: stop.to_string(),
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn classify_worker_failure_maps_timeout_turn_token_and_budget() {
        use windagent_session_api::TurnState;
        let ok = Ok(turn(TurnState::Completed, "end_turn", None));
        assert_eq!(classify_worker_failure(&ok, false, 10, 100, 30), None);
        assert_eq!(
            classify_worker_failure(&ok, true, 10, 100, 30)
                .map(|failure| failure.summary())
                .as_deref(),
            Some("timeout: per-run timeout 30s exceeded")
        );
        let turn_cap = Ok(turn(
            TurnState::Failed,
            "error",
            Some("per-run turn cap exceeded (10)"),
        ));
        assert_eq!(
            classify_worker_failure(&turn_cap, false, 10, 100, 30)
                .map(|failure| failure.summary())
                .as_deref(),
            Some("turn cap: per-run turn cap 10 exceeded")
        );
        let token_cap = Ok(turn(
            TurnState::Failed,
            "error",
            Some("per-run token cap exceeded (100)"),
        ));
        assert_eq!(
            classify_worker_failure(&token_cap, false, 10, 100, 30)
                .map(|failure| failure.summary())
                .as_deref(),
            Some("token cap: per-run token cap 100 exceeded")
        );
        let budget = Ok(turn(
            TurnState::Failed,
            "budget_exhausted",
            Some("Ngân sách nền đã hết"),
        ));
        assert_eq!(
            classify_worker_failure(&budget, false, 10, 100, 30)
                .map(|failure| failure.summary())
                .as_deref(),
            Some("budget_exhausted: Ngân sách nền đã hết")
        );
        let other = Ok(turn(TurnState::Failed, "error", Some("provider 500")));
        assert_eq!(classify_worker_failure(&other, false, 10, 100, 30), None);
        let err: Result<windagent_agent::turn::TurnOutcome, String> = Err("boom".to_string());
        assert_eq!(classify_worker_failure(&err, false, 10, 100, 30), None);
        assert_eq!(
            WorkerFailure::TurnCap(60).display(),
            "Dừng vì đã chạy đủ 60 lượt"
        );
        assert_eq!(
            WorkerFailure::TurnCap(60).summary(),
            "turn cap: per-run turn cap 60 exceeded"
        );
    }
}
