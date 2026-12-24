//! `worktree.*`: the worktree registry and guarded cleanup.

use windagent_api_v4::ns::git::{
    WorktreeCleanupApply, WorktreeCleanupApplyParams, WorktreeCleanupApplyResult,
    WorktreeCleanupEntry, WorktreeCleanupPreview, WorktreeCleanupPreviewParams,
    WorktreeCleanupPreviewResult, WorktreeCleanupRules, WorktreeEntry, WorktreeFailed,
    WorktreeGitState, WorktreeKeepReason, WorktreeKept, WorktreeList, WorktreeListParams,
    WorktreeListResult,
};
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};
use windagent_host_orchestration::runs::cleanup;

pub fn register(router: &mut Router<Bridge>) {
    router
        .handle::<WorktreeList, _, _>(|bridge, params| async move { list(&bridge, params).await });
    router.handle::<WorktreeCleanupPreview, _, _>(|bridge, params| async move {
        cleanup_preview(&bridge, params).await
    });
    router.handle::<WorktreeCleanupApply, _, _>(|bridge, params| async move {
        cleanup_apply(&bridge, params).await
    });
}

async fn list(bridge: &Bridge, params: WorktreeListParams) -> Result<WorktreeListResult> {
    let result: windagent_scm_api::WorktreeListResult = cleanup::list_worktrees(
        &bridge.state,
        windagent_scm_api::WorktreeListParams {
            workspace_id: params
                .workspace_id
                .map(|id| windagent_types::WorkspaceId::from(id.0)),
        },
    )
    .await
    .map_err(error::from_code)?;
    Ok(WorktreeListResult {
        items: result.worktrees.into_iter().map(entry).collect(),
        generated_ms: convert::num(result.generated_at_ms),
    })
}

fn entry(value: windagent_scm_api::WorktreeListEntry) -> WorktreeEntry {
    WorktreeEntry {
        worktree_id: value.worktree_id.into(),
        path: value.path,
        state: convert::worktree_state(value.state),
        workspace_id: value.workspace_id.map(|id| id.as_str().into()),
        run_id: value.run_id.map(|id| id.as_str().into()),
        orchestration_run_id: value.orch_run_id.map(|id| id.as_str().into()),
        task_id: value.orch_task_id.map(|id| id.as_str().into()),
        worker_id: value.orch_dispatch_id.map(|id| id.as_str().into()),
        change_id: value.changeset_id.map(|id| id.as_str().into()),
        created_ms: convert::num(value.created_at_ms),
        finished_ms: value.finished_at_ms.map(convert::num),
        age_ms: convert::num(value.age_ms),
        exists: value.exists,
        size_bytes: convert::num(value.size_bytes),
        size_partial: value.size_partial,
        target_skipped: value.target_skipped,
        in_use: value.in_use,
        git: value.git.map(git_state),
    }
}

fn git_state(state: windagent_scm_api::WorktreeGitState) -> WorktreeGitState {
    WorktreeGitState {
        head_sha: state.head_sha,
        branch: state.branch,
        dirty: state.dirty,
        changed_files: u32::try_from(state.changed_files.get()).unwrap_or(u32::MAX),
        untracked_files: u32::try_from(state.untracked_files.get()).unwrap_or(u32::MAX),
        unmerged_commits: u32::try_from(state.unmerged_commits.get()).unwrap_or(u32::MAX),
        unmerged_subjects: state.unmerged_subjects,
    }
}

async fn cleanup_preview(
    bridge: &Bridge,
    params: WorktreeCleanupPreviewParams,
) -> Result<WorktreeCleanupPreviewResult> {
    let result: windagent_scm_api::WorktreeCleanupPreviewResult = cleanup::preview_cleanup(
        &bridge.state,
        windagent_scm_api::WorktreeCleanupPreviewParams {
            older_than_days: params.older_than_days,
            states: params.states.map(|states| {
                states
                    .into_iter()
                    .map(convert::domain_worktree_state)
                    .collect()
            }),
            workspace_id: params
                .workspace_id
                .map(|id| windagent_types::WorkspaceId::from(id.0)),
            include_dirty: params.include_dirty,
        },
    )
    .await
    .map_err(error::from_code)?;
    Ok(WorktreeCleanupPreviewResult {
        generated_ms: convert::num(result.generated_at_ms),
        rules: WorktreeCleanupRules {
            older_than_days: result.rules.older_than_days,
            states: result
                .rules
                .states
                .into_iter()
                .map(convert::worktree_state)
                .collect(),
            workspace_id: result.rules.workspace_id.map(|id| id.as_str().into()),
            include_dirty: result.rules.include_dirty,
        },
        items: result.entries.into_iter().map(cleanup_entry).collect(),
        eligible_ids: result.eligible_ids.into_iter().map(Into::into).collect(),
        total_eligible_bytes: convert::num(result.total_eligible_bytes),
    })
}

fn cleanup_entry(value: windagent_scm_api::WorktreeCleanupEntry) -> WorktreeCleanupEntry {
    WorktreeCleanupEntry {
        worktree_id: value.worktree_id.into(),
        path: value.path,
        state: convert::worktree_state(value.state),
        age_ms: convert::num(value.age_ms),
        size_bytes: convert::num(value.size_bytes),
        size_partial: value.size_partial,
        target_skipped: value.target_skipped,
        exists: value.exists,
        in_use: value.in_use,
        workspace_id: value.workspace_id.map(|id| id.as_str().into()),
        run_id: value.run_id.map(|id| id.as_str().into()),
        orchestration_run_id: value.orch_run_id.map(|id| id.as_str().into()),
        task_id: value.orch_task_id.map(|id| id.as_str().into()),
        worker_id: value.orch_dispatch_id.map(|id| id.as_str().into()),
        git: value.git.map(git_state),
        eligible: value.eligible,
        keep_reason: value.keep_reason.as_deref().and_then(keep_reason),
    }
}

fn keep_reason(raw: &str) -> Option<WorktreeKeepReason> {
    Some(match raw {
        "in_use" => WorktreeKeepReason::InUse,
        "active_state" => WorktreeKeepReason::ActiveState,
        "unmerged_commits" => WorktreeKeepReason::UnmergedCommits,
        "dirty" => WorktreeKeepReason::Dirty,
        "git_unknown" => WorktreeKeepReason::GitUnknown,
        _ => return None,
    })
}

/// The v4 call has no preview token: the host previews with the widest safe
/// rules (every registry state that cleanup considers, any age, dirty kept),
/// then applies exactly the ids that preview found safe to delete.
async fn cleanup_apply(
    bridge: &Bridge,
    params: WorktreeCleanupApplyParams,
) -> Result<WorktreeCleanupApplyResult> {
    let mut requested: Vec<String> = Vec::new();
    for id in &params.worktree_ids {
        if !requested.contains(&id.0) {
            requested.push(id.0.clone());
        }
    }
    if requested.is_empty() {
        return Err(error::invalid(
            "worktree_ids",
            "Cần ít nhất một worktree để xoá.",
        ));
    }
    let listed: windagent_scm_api::WorktreeListResult = cleanup::list_worktrees(
        &bridge.state,
        windagent_scm_api::WorktreeListParams { workspace_id: None },
    )
    .await
    .map_err(error::from_code)?;
    let preview: windagent_scm_api::WorktreeCleanupPreviewResult = cleanup::preview_cleanup(
        &bridge.state,
        windagent_scm_api::WorktreeCleanupPreviewParams {
            older_than_days: Some(0),
            states: Some(vec![
                windagent_scm_api::WorktreeState::Ready,
                windagent_scm_api::WorktreeState::Leftover,
                windagent_scm_api::WorktreeState::Discarded,
            ]),
            workspace_id: None,
            include_dirty: Some(false),
        },
    )
    .await
    .map_err(error::from_code)?;
    let mut deleted: Vec<String> = Vec::new();
    let mut kept: Vec<WorktreeKept> = Vec::new();
    let mut failed: Vec<WorktreeFailed> = Vec::new();
    let mut to_delete: Vec<String> = Vec::new();
    for worktree_id in &requested {
        let Some(found) = listed
            .worktrees
            .iter()
            .find(|row| row.worktree_id == *worktree_id)
        else {
            failed.push(WorktreeFailed {
                worktree_id: worktree_id.clone().into(),
                error: "Không tìm thấy worktree.".to_owned(),
            });
            continue;
        };
        let Some(candidate) = preview
            .entries
            .iter()
            .find(|row| row.worktree_id == *worktree_id)
        else {
            // Creating and merging worktrees are never cleanup candidates.
            let reason = if found.in_use {
                WorktreeKeepReason::InUse
            } else {
                WorktreeKeepReason::ActiveState
            };
            kept.push(kept_from_entry(
                worktree_id,
                reason,
                &None,
                found.git.as_ref(),
            ));
            continue;
        };
        if candidate.eligible {
            to_delete.push(worktree_id.clone());
        } else {
            let reason = candidate
                .keep_reason
                .as_deref()
                .and_then(keep_reason)
                .unwrap_or(WorktreeKeepReason::GitUnknown);
            kept.push(kept_from_entry(
                worktree_id,
                reason,
                &candidate.git,
                found.git.as_ref(),
            ));
        }
    }
    if !to_delete.is_empty() {
        let applied: windagent_scm_api::WorktreeCleanupApplyResult = cleanup::apply_cleanup(
            &bridge.state,
            windagent_scm_api::WorktreeCleanupApplyParams {
                preview_token: preview.preview_token,
                worktree_ids: to_delete,
            },
        )
        .await
        .map_err(error::from_code)?;
        deleted.extend(applied.deleted);
        for item in applied.kept {
            let reason = keep_reason(&item.reason).unwrap_or(WorktreeKeepReason::GitUnknown);
            let unmerged = item
                .unmerged_commits
                .map(|value| u32::try_from(value.get()).unwrap_or(u32::MAX));
            kept.push(WorktreeKept {
                worktree_id: item.worktree_id.into(),
                reason,
                detail: kept_detail(reason, unmerged),
                branch: item.branch,
                head_sha: item.head_sha,
                unmerged_commits: unmerged,
                unmerged_subjects: item.unmerged_subjects,
            });
        }
        for item in applied.failed {
            failed.push(WorktreeFailed {
                worktree_id: item.worktree_id.into(),
                error: failed_error(&item.error),
            });
        }
    }
    Ok(WorktreeCleanupApplyResult {
        deleted: deleted.into_iter().map(Into::into).collect(),
        kept,
        failed,
    })
}

fn kept_from_entry(
    worktree_id: &str,
    reason: WorktreeKeepReason,
    git: &Option<windagent_scm_api::WorktreeGitState>,
    fallback: Option<&windagent_scm_api::WorktreeGitState>,
) -> WorktreeKept {
    let source = git.as_ref().or(fallback);
    let unmerged =
        source.map(|state| u32::try_from(state.unmerged_commits.get()).unwrap_or(u32::MAX));
    WorktreeKept {
        worktree_id: worktree_id.into(),
        reason,
        detail: kept_detail(reason, unmerged),
        branch: source.and_then(|state| state.branch.clone()),
        head_sha: source.map(|state| state.head_sha.clone()),
        unmerged_commits: unmerged,
        unmerged_subjects: source
            .map(|state| state.unmerged_subjects.clone())
            .unwrap_or_default(),
    }
}

fn kept_detail(reason: WorktreeKeepReason, unmerged: Option<u32>) -> Option<String> {
    match reason {
        WorktreeKeepReason::UnmergedCommits => Some(format!(
            "{} commit chưa gộp vào nhánh chính.",
            unmerged.unwrap_or(0)
        )),
        WorktreeKeepReason::Dirty => Some("Có thay đổi chưa commit.".to_owned()),
        WorktreeKeepReason::GitUnknown => Some("Không đọc được trạng thái Git.".to_owned()),
        WorktreeKeepReason::InUse | WorktreeKeepReason::ActiveState => None,
    }
}

fn failed_error(raw: &str) -> String {
    if raw == "not_found" {
        return "Không tìm thấy worktree.".to_owned();
    }
    if raw.starts_with("Không ") {
        return raw.to_owned();
    }
    "Không xoá được worktree. Kiểm tra thư mục còn được dùng hoặc quyền ghi rồi thử lại.".to_owned()
}
