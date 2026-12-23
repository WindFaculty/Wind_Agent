//! `git.*`: host-run Git actions, AI-assisted drafts and GitHub Actions CI.

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::git::{
    GitAiSessionResult, GitCiConclusion, GitCiFix, GitCiFixParams, GitCiFixResult, GitCiList,
    GitCiListParams, GitCiListResult, GitCiLog, GitCiLogParams, GitCiLogResult, GitCiRun,
    GitCiStatus, GitCommitCreate, GitCommitCreateParams, GitCommitDraft, GitCommitDraftParams,
    GitCommitDraftResult, GitCommitFailure, GitCommitResult, GitConflictEntry, GitContinue,
    GitContinueParams, GitContinueResult, GitFileEntry, GitFileStatus, GitFixCommit,
    GitFixConflict, GitFixParams, GitPrDraft, GitPrDraftParams, GitPrDraftResult, GitPush,
    GitPushMode, GitPushParams, GitPushResult, GitStatus, GitStatusParams, GitStatusResult,
};
use windagent_api_v4::ns::workspace::WorkspaceTopic;
use windagent_api_v4::value::{BlobId, CiRunId, SafeU64, WorkspaceId};
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<GitStatus, _, _>(|bridge, params| async move { status(&bridge, params).await });
    router.handle::<GitCommitCreate, _, _>(|bridge, params| async move {
        commit(&bridge, params).await
    });
    router.handle::<GitPush, _, _>(|bridge, params| async move { push(&bridge, params).await });
    router.handle::<GitContinue, _, _>(|bridge, params| async move {
        continue_operation(&bridge, params).await
    });
    router.handle::<GitCommitDraft, _, _>(|bridge, params| async move {
        commit_draft(&bridge, params).await
    });
    router.handle::<GitPrDraft, _, _>(
        |bridge, params| async move { pr_draft(&bridge, params).await },
    );
    router.handle::<GitFixCommit, _, _>(|bridge, params| async move {
        fix_commit(&bridge, params).await
    });
    router.handle::<GitFixConflict, _, _>(|bridge, params| async move {
        fix_conflict(&bridge, params).await
    });
    router
        .handle::<GitCiList, _, _>(|bridge, params| async move { ci_list(&bridge, params).await });
    router.handle::<GitCiLog, _, _>(|bridge, params| async move { ci_log(&bridge, params).await });
    router.handle::<GitCiFix, _, _>(|bridge, params| async move { ci_fix(&bridge, params).await });
}

/// Workspace must exist before the Git handler runs, so a missing one gets a
/// readable message instead of the short error code.
async fn workspace(bridge: &Bridge, id: &WorkspaceId) -> Result<v3::WorkspaceId> {
    let workspace_id = v3::WorkspaceId::from(id.0.clone());
    crate::rpc::handlers::require_workspace(&bridge.state, &workspace_id)
        .await
        .map_err(error::from_code)?;
    Ok(workspace_id)
}

async fn blob(bridge: &Bridge, text: String) -> Result<BlobId> {
    let objects = bridge.state.objects.clone();
    let hash = tokio::task::spawn_blocking(move || objects.put_bytes(text.as_bytes()))
        .await
        .map_err(error::internal)?
        .map_err(error::internal)?;
    Ok(hash.as_str().into())
}

fn file_entry(entry: v3::GitFileEntry) -> GitFileEntry {
    GitFileEntry {
        path: entry.path,
        status: file_status(&entry.status),
        old_path: entry.orig_path,
    }
}

/// v3 keeps the porcelain code, such as `M`, `R100` or `T`.
fn file_status(status: &str) -> GitFileStatus {
    match status.chars().next() {
        Some('A') => GitFileStatus::Added,
        Some('D') => GitFileStatus::Deleted,
        Some('R') => GitFileStatus::Renamed,
        Some('C') => GitFileStatus::Copied,
        Some('U') => GitFileStatus::Unmerged,
        Some('T') => GitFileStatus::TypeChanged,
        _ => GitFileStatus::Modified,
    }
}

fn conflict(entry: v3::GitConflictEntry) -> GitConflictEntry {
    GitConflictEntry {
        path: entry.path,
        kind: convert::conflict_kind(entry.kind),
    }
}

fn ai_session(result: v3::GitAiSessionResult) -> GitAiSessionResult {
    GitAiSessionResult {
        session_id: result.session_id.as_str().into(),
        turn_id: result.turn_id.as_str().into(),
        prompt: result.prompt,
        model_ref: convert::model_ref(result.model_ref),
        warnings: result.warnings,
    }
}

async fn status(bridge: &Bridge, params: GitStatusParams) -> Result<GitStatusResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let watermark = bridge
        .hub
        .watermark::<WorkspaceTopic>(Some(params.workspace_id.as_str()));
    let result: v3::GitStatusResult = bridge
        .v3("git/status", &v3::GitStatusParams { workspace_id })
        .await?;
    Ok(GitStatusResult {
        workspace_id: result.workspace_id.as_str().into(),
        is_repo: result.is_repo,
        root: result.root,
        branch: result.branch,
        detached: result.detached,
        head_sha: result.head_sha,
        upstream: result.upstream,
        ahead: u32::try_from(result.ahead.get()).unwrap_or(u32::MAX),
        behind: u32::try_from(result.behind.get()).unwrap_or(u32::MAX),
        staged: result.staged.into_iter().map(file_entry).collect(),
        unstaged: result.unstaged.into_iter().map(file_entry).collect(),
        untracked: result.untracked,
        conflicts: result.conflicts.into_iter().map(conflict).collect(),
        operation: result.operation.map(convert::operation_kind),
        commit_failure: result.commit_failure.map(|failure| GitCommitFailure {
            message: failure.message,
            staged_files: u32::try_from(failure.staged_files.get()).unwrap_or(u32::MAX),
            created_ms: convert::num(failure.created_ms),
        }),
        watermark,
    })
}

async fn commit(bridge: &Bridge, params: GitCommitCreateParams) -> Result<GitCommitResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitCommitResult = bridge
        .v3(
            "git/commit",
            &v3::GitCommitParams {
                workspace_id,
                message: params.message,
            },
        )
        .await?;
    if !result.ok && result.staged_files.is_empty() {
        let not_repo = result
            .output
            .to_ascii_lowercase()
            .contains("not a git repository");
        let (state, message) = if not_repo {
            ("not_repo", "Workspace chưa phải là kho Git.")
        } else {
            ("nothing_staged", "Chưa có tệp nào được stage.")
        };
        return Err(
            ApiError::new(ErrorCode::InvalidState, message).with_details(ErrorDetails {
                state: Some(state.to_owned()),
                ..ErrorDetails::default()
            }),
        );
    }
    let output = blob(bridge, result.output).await?;
    Ok(GitCommitResult {
        ok: result.ok,
        commit_sha: result.commit_sha,
        output,
        output_truncated: result.output_truncated,
        hook_failed: result.hook_failed,
        staged_files: result.staged_files.into_iter().map(file_entry).collect(),
        failure_saved: result.failure_saved,
    })
}

async fn push(bridge: &Bridge, params: GitPushParams) -> Result<GitPushResult> {
    let mode = params.mode.unwrap_or(GitPushMode::Normal);
    let confirm = params.confirm.unwrap_or(false);
    if mode == GitPushMode::ForceWithLease && !confirm {
        return Err(error::invalid(
            "confirm",
            "force_with_lease cần confirm=true (xác nhận riêng trong UI).",
        ));
    }
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitPushResult = bridge
        .v3(
            "git/push",
            &v3::GitPushParams {
                workspace_id,
                mode: convert::v3_push_mode(mode),
                confirm,
            },
        )
        .await?;
    let output = blob(bridge, result.output).await?;
    Ok(GitPushResult {
        ok: result.ok,
        rejected: result.rejected,
        mode: convert::push_mode(result.mode),
        output,
        output_truncated: result.output_truncated,
    })
}

async fn continue_operation(
    bridge: &Bridge,
    params: GitContinueParams,
) -> Result<GitContinueResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitContinueResult = match bridge
        .v3::<_, v3::GitContinueResult>("git/continue", &v3::GitContinueParams { workspace_id })
        .await
    {
        Ok(result) => result,
        Err(error)
            if error.code == ErrorCode::InvalidParams
                && (error.message.starts_with("Không có merge/rebase")
                    || error.message.starts_with("Còn tệp xung đột")) =>
        {
            let state = if error.message.starts_with("Còn tệp xung đột") {
                "conflicts"
            } else {
                "none"
            };
            return Err(
                ApiError::new(ErrorCode::InvalidState, error.message).with_details(ErrorDetails {
                    state: Some(state.to_owned()),
                    ..ErrorDetails::default()
                }),
            );
        }
        Err(error) => return Err(error),
    };
    let output = blob(bridge, result.output).await?;
    Ok(GitContinueResult {
        ok: result.ok,
        operation: result.operation.map(convert::operation_kind),
        completed: result.completed,
        conflicts: result.conflicts.into_iter().map(conflict).collect(),
        output,
        output_truncated: result.output_truncated,
    })
}

async fn commit_draft(
    bridge: &Bridge,
    params: GitCommitDraftParams,
) -> Result<GitCommitDraftResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitGenerateCommitResult = bridge
        .v3(
            "git/generate_commit",
            &v3::GitGenerateCommitParams {
                workspace_id,
                template: params.template,
                model_ref: params.model_ref.map(convert::v3_model_ref),
            },
        )
        .await?;
    Ok(GitCommitDraftResult {
        message: result.message,
        prompt: result.prompt,
        model_ref: convert::model_ref(result.model_ref),
        warnings: result.warnings,
    })
}

async fn pr_draft(bridge: &Bridge, params: GitPrDraftParams) -> Result<GitPrDraftResult> {
    if params.base.trim().is_empty() {
        return Err(error::invalid("base", "Nhánh đích không được để trống."));
    }
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitGeneratePrResult = bridge
        .v3(
            "git/generate_pr",
            &v3::GitGeneratePrParams {
                workspace_id,
                base: params.base,
                current_title: params.current_title,
                current_body: params.current_body,
                template: params.template,
                model_ref: params.model_ref.map(convert::v3_model_ref),
            },
        )
        .await?;
    Ok(GitPrDraftResult {
        title: result.title,
        body: result.body,
        prompt: result.prompt,
        model_ref: convert::model_ref(result.model_ref),
        warnings: result.warnings,
    })
}

async fn fix_commit(bridge: &Bridge, params: GitFixParams) -> Result<GitAiSessionResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitAiSessionResult = bridge
        .v3(
            "git/fix_commit_failure",
            &v3::GitFixCommitFailureParams {
                workspace_id,
                model_ref: params.model_ref.map(convert::v3_model_ref),
            },
        )
        .await?;
    Ok(ai_session(result))
}

async fn fix_conflict(bridge: &Bridge, params: GitFixParams) -> Result<GitAiSessionResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitAiSessionResult = bridge
        .v3(
            "git/resolve_conflicts",
            &v3::GitResolveConflictsParams {
                workspace_id,
                model_ref: params.model_ref.map(convert::v3_model_ref),
            },
        )
        .await?;
    Ok(ai_session(result))
}

async fn ci_list(bridge: &Bridge, params: GitCiListParams) -> Result<GitCiListResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let limit = params
        .limit
        .map(|limit| v3::SafeU64::saturating(u64::from(limit)));
    let result: v3::GitCiFailuresResult = bridge
        .v3(
            "git/ci_failures",
            &v3::GitCiFailuresParams {
                workspace_id,
                limit,
            },
        )
        .await?;
    let (available, error) = match result.error {
        None => (result.available, None),
        Some(raw) => {
            let message = ci_error_message(&raw, result.available);
            let signed_out = message.starts_with("`gh` chưa đăng nhập");
            (result.available && !signed_out, Some(message))
        }
    };
    Ok(GitCiListResult {
        available,
        error,
        items: result.runs.into_iter().map(ci_run).collect(),
    })
}

/// v3 puts `gh`'s own output in `error`; the contract asks for a short
/// Vietnamese reason, not the raw stderr.
fn ci_error_message(raw: &str, available: bool) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("not logged")
        || lower.contains("auth login")
        || lower.contains("authentication")
        || lower.contains("gh auth")
        || (lower.contains("login") && lower.contains("github"))
    {
        return "`gh` chưa đăng nhập GitHub. Chạy `gh auth login` rồi thử lại.".to_owned();
    }
    if !available {
        if lower.starts_with("không tìm thấy lệnh") {
            return "Không tìm thấy `gh` trên PATH. Cài GitHub CLI rồi thử lại.".to_owned();
        }
        if lower.starts_with("lệnh `gh` quá thời gian") {
            return "`gh` không trả lời trong thời gian chờ. Thử lại sau.".to_owned();
        }
        return "Không gọi được `gh`. Kiểm tra GitHub CLI đã cài và đăng nhập chưa.".to_owned();
    }
    if raw.starts_with("JSON của gh") || raw.starts_with("gh run list") {
        return "GitHub trả về dữ liệu không đọc được. Thử lại sau.".to_owned();
    }
    "Không lấy được danh sách lần chạy CI từ GitHub. Kiểm tra kết nối và `gh auth status` rồi thử lại."
        .to_owned()
}

fn ci_run(run: v3::GitCiRun) -> GitCiRun {
    GitCiRun {
        run_id: CiRunId::from(run.run_id),
        workflow_name: run.workflow_name,
        display_title: run.display_title,
        head_branch: run.head_branch,
        status: run.status.as_deref().map(ci_status),
        conclusion: run.conclusion.as_deref().map(ci_conclusion),
        url: run.url,
        created_ms: run.created_at.as_deref().and_then(created_ms),
    }
}

fn ci_status(raw: &str) -> GitCiStatus {
    match raw.to_ascii_lowercase().as_str() {
        "queued" => GitCiStatus::Queued,
        "in_progress" | "in progress" => GitCiStatus::InProgress,
        "completed" => GitCiStatus::Completed,
        _ => GitCiStatus::Other,
    }
}

fn ci_conclusion(raw: &str) -> GitCiConclusion {
    match raw.to_ascii_lowercase().as_str() {
        "success" => GitCiConclusion::Success,
        "failure" => GitCiConclusion::Failure,
        "cancelled" => GitCiConclusion::Cancelled,
        "skipped" => GitCiConclusion::Skipped,
        "timed_out" => GitCiConclusion::TimedOut,
        "action_required" => GitCiConclusion::ActionRequired,
        "neutral" => GitCiConclusion::Neutral,
        "stale" => GitCiConclusion::Stale,
        _ => GitCiConclusion::Other,
    }
}

fn created_ms(raw: &str) -> Option<SafeU64> {
    let timestamp: jiff::Timestamp = raw.parse().ok()?;
    u64::try_from(timestamp.as_millisecond())
        .ok()
        .map(SafeU64::new)
}

async fn ci_log(bridge: &Bridge, params: GitCiLogParams) -> Result<GitCiLogResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitCiLogResult = bridge
        .v3(
            "git/ci_log",
            &v3::GitCiLogParams {
                workspace_id,
                run_id: params.run_id.0,
            },
        )
        .await?;
    let output = blob(bridge, result.output).await?;
    Ok(GitCiLogResult {
        ok: result.ok,
        output,
        output_truncated: result.output_truncated,
    })
}

async fn ci_fix(bridge: &Bridge, params: GitCiFixParams) -> Result<GitCiFixResult> {
    let workspace_id = workspace(bridge, &params.workspace_id).await?;
    let result: v3::GitCiFixResult = bridge
        .v3(
            "git/ci_fix_task",
            &v3::GitCiFixTaskParams {
                workspace_id,
                run_id: params.run_id.0,
                model_ref: params.model_ref.map(convert::v3_model_ref),
                title: params.title,
            },
        )
        .await?;
    Ok(GitCiFixResult {
        session_id: result.session_id.as_str().into(),
        run_id: result.run_id.as_str().into(),
        task_id: result.task_id.as_str().into(),
        worker_id: result.dispatch_id.as_str().into(),
    })
}
