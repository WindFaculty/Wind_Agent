//! The files a company task leaves in its worktree: the diff the reviewer
//! reads, and the merge of the result.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use windagent_company::context::{DIFF_CAP_BYTES, truncate_capped};
use windagent_redaction::redact_secrets;
use windagent_scm_api::WorktreeState;
use windagent_types::CompanyTaskId;
use windagent_workspace::Workspace;
use windagent_workspace_api::ChangeSource;

use crate::scheduler::Schedules;
use crate::subagents::{Worktree, merge_worktree_changes};

/// Reopens an existing registry worktree (company retry/review reuse).
/// The clean-HEAD snapshot is rebuilt from the fingerprints the worker
/// saved beside its review diff; `before` hashes drive the merge diff.
fn open_existing_worktree(
    state: &Arc<Schedules>,
    worktree_id: &str,
    before_task_id: &CompanyTaskId,
) -> Option<Worktree> {
    let row = state
        .scheduler
        .store()
        .runs()
        .get_worktree(worktree_id)
        .ok()??;
    if row.state == WorktreeState::Discarded {
        return None;
    }
    let path = PathBuf::from(&row.path);
    if !path.is_dir() {
        return None;
    }
    let workspace = state.registry.open(&path).ok()?;
    let before = load_before_snapshot(&path, before_task_id, &workspace);
    let meta = windagent_scm::worktree::load_meta(&path);
    Some(Worktree {
        path,
        workspace_id: workspace.id().clone(),
        workspace,
        before,
        base_head_sha: row.base_head_sha,
        setup_state: meta.setup_state,
        setup_log_tail: meta.setup_log_tail,
        config_warnings: meta.warnings,
    })
}

fn load_before_snapshot(
    worktree_root: &Path,
    task_id: &CompanyTaskId,
    workspace: &Arc<Workspace>,
) -> windagent_workspace::Snapshot {
    let file = worktree_root
        .join(".windagent/review")
        .join(format!("{}.before.json", task_id.as_str()));
    if let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(saved) =
            serde_json::from_str::<std::collections::BTreeMap<String, (String, u64)>>(&text)
    {
        let mut files = std::collections::BTreeMap::new();
        for (path, (sha256, size)) in saved {
            files.insert(
                path,
                windagent_workspace::FileFingerprint {
                    size,
                    mtime_ms: 0,
                    mtime_ns: 0,
                    sha256,
                    // Never reuse a stored hash for a later snapshot.
                    racy: true,
                },
            );
        }
        return windagent_workspace::Snapshot {
            workspace_id: workspace.id().clone(),
            files,
        };
    }
    // shortcut: no saved fingerprints (worktree predates the gate);
    // current files become the baseline, so a later merge is a no-op.
    windagent_workspace::snapshot(workspace).unwrap_or(windagent_workspace::Snapshot {
        workspace_id: workspace.id().clone(),
        files: std::collections::BTreeMap::new(),
    })
}

/// Writes the bounded, secret-redacted diff artifact the reviewer
/// reads, plus the before-fingerprints the eventual merge needs.
pub(crate) async fn write_review_diff(
    created: &Worktree,
    task_id: &CompanyTaskId,
) -> Result<(), String> {
    let workspace = Arc::clone(&created.workspace);
    let before = created.before.clone();
    let after = tokio::task::spawn_blocking(move || {
        windagent_workspace::snapshot_with(&workspace, Some(&before))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let changes = windagent_workspace::diff(&created.before, &after);
    let mut text = String::new();
    for change in &changes {
        let kind = match change.kind {
            windagent_workspace::FileChangeKind::Created => "created",
            windagent_workspace::FileChangeKind::Updated => "updated",
            windagent_workspace::FileChangeKind::Deleted => "deleted",
        };
        text.push_str(&format!("=== {kind}: {} ===\n", change.path));
        if change.kind != windagent_workspace::FileChangeKind::Deleted {
            let path = created
                .path
                .join(change.path.replace('/', std::path::MAIN_SEPARATOR_STR));
            match std::fs::read(&path) {
                Ok(bytes) => text.push_str(&String::from_utf8_lossy(&bytes)),
                Err(error) => text.push_str(&format!("(unreadable: {error})")),
            }
            text.push('\n');
        }
        if text.len() >= DIFF_CAP_BYTES {
            break;
        }
    }
    let (redacted, _) = redact_secrets(&text);
    let text = truncate_capped(&redacted, DIFF_CAP_BYTES);
    let dir = created.path.join(".windagent/review");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    std::fs::write(
        dir.join(format!("{}.diff", task_id.as_str())),
        text.as_bytes(),
    )
    .map_err(|error| error.to_string())?;
    let saved: std::collections::BTreeMap<String, (String, u64)> = created
        .before
        .files
        .iter()
        .map(|(path, fingerprint)| (path.clone(), (fingerprint.sha256.clone(), fingerprint.size)))
        .collect();
    let saved_text = serde_json::to_string(&saved).map_err(|error| error.to_string())?;
    std::fs::write(
        dir.join(format!("{}.before.json", task_id.as_str())),
        saved_text.as_bytes(),
    )
    .map_err(|error| error.to_string())
}

/// Merges a company worktree whose review diff/before snapshot was written
/// under `before_task_id` (PH22 review gate and escalation approval).
pub(crate) async fn merge_company_worktree(
    state: &Arc<Schedules>,
    worktree_id: &str,
    before_task_id: &CompanyTaskId,
) -> Result<Option<windagent_types::ChangeSetId>, String> {
    let row = state
        .scheduler
        .store()
        .runs()
        .get_worktree(worktree_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "company_worktree_missing".to_string())?;
    let workspace_id = row
        .workspace_id
        .clone()
        .or_else(|| {
            row.run_id
                .as_ref()
                .and_then(|run_id| state.scheduler.run_row(run_id).ok())
                .map(|run| run.workspace_id)
        })
        .ok_or_else(|| "company_worktree_workspace_missing".to_string())?;
    let created = open_existing_worktree(state, worktree_id, before_task_id)
        .ok_or_else(|| "company_worktree_missing".to_string())?;
    let main_actor = state
        .ensure_workspace(&workspace_id)
        .await
        .map_err(|error| error.as_str().to_string())?;
    let session_id = row
        .run_id
        .as_ref()
        .and_then(|run_id| state.scheduler.run_row(run_id).ok())
        .and_then(|run| run.session_id);
    let meta = windagent_workspace::ChangeSetMeta {
        source: ChangeSource::Agent,
        session_id,
        turn_id: None,
        tool_call_id: None,
    };
    let merged = merge_worktree_changes(state, &main_actor.workspace, &created, meta).await?;
    Ok(merged.changeset.map(|changeset| changeset.id))
}
