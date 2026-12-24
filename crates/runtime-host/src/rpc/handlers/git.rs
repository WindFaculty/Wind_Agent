//! `git/*` handlers (TASK-ORCH-019): host-run Git mutations, AI-assisted Git
//! sessions and CI failure helpers, all under the `workspace` capability.
#![allow(clippy::result_large_err)]

use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use windagent_protocol::v3::RpcCode;
use windagent_protocol::v3::{
    ErrorCode, GIT_CI_FAILURES, GIT_CI_FIX_TASK, GIT_CI_LOG, GIT_COMMIT, GIT_CONTINUE,
    GIT_FIX_COMMIT_FAILURE, GIT_GENERATE_COMMIT, GIT_GENERATE_PR, GIT_PUSH, GIT_RESOLVE_CONFLICTS,
    GIT_STATUS, GitAiSessionResult, GitCiFailuresParams, GitCiFailuresResult, GitCiFixResult,
    GitCiFixTaskParams, GitCiLogParams, GitCiLogResult, GitCommitParams, GitCommitResult,
    GitContinueParams, GitContinueResult, GitFixCommitFailureParams, GitGenerateCommitParams,
    GitGenerateCommitResult, GitGeneratePrParams, GitGeneratePrResult, GitPushParams,
    GitPushResult, GitResolveConflictsParams, GitStatusParams, GitStatusResult, RpcError,
};

use super::{HostContext, require_workspace};
use crate::git::{GitError, ops};
use crate::git_sessions;
use crate::rpc::Router;
use crate::sessions::WorkspaceActor;

pub(crate) fn register(router: &mut Router) {
    router.register_detailed(GIT_STATUS, "workspace", |ctx, params| {
        Box::pin(status(ctx, params))
    });
    router.register_detailed(GIT_COMMIT, "workspace", |ctx, params| {
        Box::pin(commit(ctx, params))
    });
    router.register_detailed(GIT_PUSH, "workspace", |ctx, params| {
        Box::pin(push(ctx, params))
    });
    router.register_detailed(GIT_CONTINUE, "workspace", |ctx, params| {
        Box::pin(continue_operation(ctx, params))
    });
    router.register_detailed(GIT_GENERATE_COMMIT, "workspace", |ctx, params| {
        Box::pin(generate_commit(ctx, params))
    });
    router.register_detailed(GIT_GENERATE_PR, "workspace", |ctx, params| {
        Box::pin(generate_pr(ctx, params))
    });
    router.register_detailed(GIT_FIX_COMMIT_FAILURE, "workspace", |ctx, params| {
        Box::pin(fix_commit_failure(ctx, params))
    });
    router.register_detailed(GIT_RESOLVE_CONFLICTS, "workspace", |ctx, params| {
        Box::pin(resolve_conflicts(ctx, params))
    });
    router.register_detailed(GIT_CI_FAILURES, "workspace", |ctx, params| {
        Box::pin(ci_failures(ctx, params))
    });
    router.register_detailed(GIT_CI_LOG, "workspace", |ctx, params| {
        Box::pin(ci_log(ctx, params))
    });
    router.register_detailed(GIT_CI_FIX_TASK, "workspace", |ctx, params| {
        Box::pin(ci_fix_task(ctx, params))
    });
}

fn to_rpc(error: GitError) -> RpcError {
    let code = error.code;
    RpcError {
        code: code.rpc_code(),
        message: error.message,
        data: code,
    }
}

fn parse_git<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params)
        .map_err(|error| to_rpc(GitError::invalid(format!("Tham số không hợp lệ: {error}"))))
}

fn to_json<T: Serialize>(value: T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|_| to_rpc(GitError::from(ErrorCode::Internal)))
}

async fn workspace(
    state: &Arc<crate::state::HostState>,
    workspace_id: &windagent_protocol::v3::WorkspaceId,
) -> Result<Arc<WorkspaceActor>, RpcError> {
    require_workspace(state, workspace_id)
        .await
        .map_err(|code| to_rpc(GitError::from(code)))
}

async fn status(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitStatusParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let result = ops::status(
        &state.git,
        state.models().base().as_ref(),
        &workspace.workspace,
    )
    .await;
    to_json(GitStatusResult::from(result))
}

async fn commit(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitCommitParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let result = ops::commit(
        &state.git,
        state.models().base().as_ref(),
        &workspace.workspace,
        &params.message,
    )
    .await
    .map_err(to_rpc)?;
    to_json(GitCommitResult::from(result))
}

async fn push(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitPushParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let result = ops::push(
        &state.git,
        state.models().base().as_ref(),
        &workspace.workspace,
        params.mode,
        params.confirm,
    )
    .await
    .map_err(to_rpc)?;
    to_json(GitPushResult::from(result))
}

async fn continue_operation(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitContinueParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let result = ops::continue_operation(
        &state.git,
        state.models().base().as_ref(),
        &workspace.workspace,
    )
    .await
    .map_err(to_rpc)?;
    to_json(GitContinueResult::from(result))
}

async fn generate_commit(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitGenerateCommitParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let result = ops::generate_commit(
        state.models().as_ref(),
        &workspace.workspace,
        params.template,
        params.model_ref.as_ref(),
    )
    .await
    .map_err(to_rpc)?;
    to_json(GitGenerateCommitResult::from(result))
}

async fn generate_pr(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitGeneratePrParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let result = ops::generate_pr(
        state.models().as_ref(),
        &workspace.workspace,
        &params.base,
        params.current_title,
        params.current_body,
        params.template,
        params.model_ref.as_ref(),
    )
    .await
    .map_err(to_rpc)?;
    to_json(GitGeneratePrResult::from(result))
}

async fn fix_commit_failure(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitFixCommitFailureParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let result = git_sessions::open_hook_fix_session(state, &workspace, params.model_ref.as_ref())
        .await
        .map_err(to_rpc)?;
    to_json(GitAiSessionResult::from(result))
}

async fn resolve_conflicts(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitResolveConflictsParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let workspace_id = workspace.workspace.id().clone();
    let result = git_sessions::open_resolve_conflicts_session(
        state,
        &workspace,
        workspace_id,
        params.model_ref.as_ref(),
    )
    .await
    .map_err(to_rpc)?;
    to_json(GitAiSessionResult::from(result))
}

async fn ci_failures(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitCiFailuresParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let limit = params
        .limit
        .map(|value| u32::try_from(value.get()).unwrap_or(u32::MAX));
    let result =
        ops::ci_failures(state.models().base().as_ref(), &workspace.workspace, limit).await;
    to_json(GitCiFailuresResult::from(result))
}

async fn ci_log(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitCiLogParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let result = ops::ci_log(
        state.models().base().as_ref(),
        &workspace.workspace,
        &params.run_id,
    )
    .await
    .map_err(to_rpc)?;
    to_json(GitCiLogResult::from(result))
}

async fn ci_fix_task(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitCiFixTaskParams = parse_git(params)?;
    let state = ctx.state();
    let workspace = workspace(state, &params.workspace_id).await?;
    let workspace_id = workspace.workspace.id().clone();
    let result = git_sessions::create_ci_fix_task(
        state,
        &workspace,
        workspace_id,
        params.run_id,
        params.model_ref.as_ref(),
        params.title,
    )
    .await
    .map_err(to_rpc)?;
    to_json(GitCiFixResult::from(result))
}

impl From<crate::git::types::Status> for GitStatusResult {
    fn from(value: crate::git::types::Status) -> Self {
        Self {
            workspace_id: value.workspace_id,
            is_repo: value.is_repo,
            root: value.root,
            branch: value.branch,
            detached: value.detached,
            head_sha: value.head_sha,
            upstream: value.upstream,
            ahead: value.ahead,
            behind: value.behind,
            staged: value.staged,
            unstaged: value.unstaged,
            untracked: value.untracked,
            conflicts: value.conflicts,
            operation: value.operation,
            commit_failure: value.commit_failure,
        }
    }
}

impl From<crate::git::types::Commit> for GitCommitResult {
    fn from(value: crate::git::types::Commit) -> Self {
        Self {
            ok: value.ok,
            commit_sha: value.commit_sha,
            message: value.message,
            output: value.output,
            output_truncated: value.output_truncated,
            hook_failed: value.hook_failed,
            staged_files: value.staged_files,
            failure_saved: value.failure_saved,
        }
    }
}

impl From<crate::git::types::Push> for GitPushResult {
    fn from(value: crate::git::types::Push) -> Self {
        Self {
            ok: value.ok,
            rejected: value.rejected,
            mode: value.mode,
            output: value.output,
            output_truncated: value.output_truncated,
        }
    }
}

impl From<crate::git::types::Continue> for GitContinueResult {
    fn from(value: crate::git::types::Continue) -> Self {
        Self {
            ok: value.ok,
            operation: value.operation,
            completed: value.completed,
            conflicts: value.conflicts,
            output: value.output,
            output_truncated: value.output_truncated,
        }
    }
}

impl From<crate::git::types::GeneratedCommit> for GitGenerateCommitResult {
    fn from(value: crate::git::types::GeneratedCommit) -> Self {
        Self {
            message: value.message,
            prompt: value.prompt,
            model_ref: value.model_ref,
            warnings: value.warnings,
        }
    }
}

impl From<crate::git::types::GeneratedPr> for GitGeneratePrResult {
    fn from(value: crate::git::types::GeneratedPr) -> Self {
        Self {
            title: value.title,
            body: value.body,
            prompt: value.prompt,
            model_ref: value.model_ref,
            warnings: value.warnings,
        }
    }
}

impl From<crate::git::types::AiSession> for GitAiSessionResult {
    fn from(value: crate::git::types::AiSession) -> Self {
        Self {
            session_id: value.session_id,
            turn_id: value.turn_id,
            prompt: value.prompt,
            model_ref: value.model_ref,
            warnings: value.warnings,
        }
    }
}

impl From<crate::git::types::CiFailures> for GitCiFailuresResult {
    fn from(value: crate::git::types::CiFailures) -> Self {
        Self {
            available: value.available,
            error: value.error,
            runs: value.runs,
        }
    }
}

impl From<crate::git::types::CiLog> for GitCiLogResult {
    fn from(value: crate::git::types::CiLog) -> Self {
        Self {
            ok: value.ok,
            output: value.output,
            output_truncated: value.output_truncated,
        }
    }
}

impl From<crate::git::types::CiFixTask> for GitCiFixResult {
    fn from(value: crate::git::types::CiFixTask) -> Self {
        Self {
            session_id: value.session_id,
            run_id: value.run_id,
            task_id: value.task_id,
            dispatch_id: value.dispatch_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_protocol::v3::{ClientMethod, capability_for};

    #[test]
    fn git_handlers_are_registered_under_workspace_capability() {
        let mut router = Router::default();
        register(&mut router);
        let names: Vec<&str> = router
            .entries
            .iter()
            .filter(|(_, entry)| entry.capability == "workspace")
            .map(|(method, _)| *method)
            .collect();
        assert_eq!(names.len(), 11, "{names:?}");
        for method in [
            GIT_STATUS,
            GIT_COMMIT,
            GIT_PUSH,
            GIT_CONTINUE,
            GIT_GENERATE_COMMIT,
            GIT_GENERATE_PR,
            GIT_FIX_COMMIT_FAILURE,
            GIT_RESOLVE_CONFLICTS,
            GIT_CI_FAILURES,
            GIT_CI_LOG,
            GIT_CI_FIX_TASK,
        ] {
            assert!(names.contains(&method), "{method} missing");
        }
        let _ = ClientMethod::GitStatus;
        assert_eq!(capability_for(ClientMethod::GitCommit), "workspace");
    }
}
