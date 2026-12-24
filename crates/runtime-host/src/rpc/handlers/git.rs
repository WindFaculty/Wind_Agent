//! `git/*` handlers (TASK-ORCH-019): host-run Git mutations, AI-assisted Git
//! sessions and CI failure helpers, all under the `workspace` capability.
#![allow(clippy::result_large_err)]

use crate::git_sessions;
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use windagent_protocol::v3::RpcCode;
use windagent_protocol::v3::{
    ErrorCode, GIT_CI_FAILURES, GIT_CI_FIX_TASK, GIT_CI_LOG, GIT_COMMIT, GIT_CONTINUE,
    GIT_FIX_COMMIT_FAILURE, GIT_GENERATE_COMMIT, GIT_GENERATE_PR, GIT_PUSH, GIT_RESOLVE_CONFLICTS,
    GIT_STATUS, GitCiFailuresParams, GitCiFixTaskParams, GitCiLogParams, GitCommitParams,
    GitContinueParams, GitFixCommitFailureParams, GitGenerateCommitParams, GitGeneratePrParams,
    GitPushParams, GitResolveConflictsParams, GitStatusParams, RpcError,
};

use super::{HostContext, require_workspace};
use crate::git::{self, GitError, ai, ci};
use crate::rpc::Router;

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

async fn workspace_root(
    state: &Arc<crate::state::HostState>,
    workspace_id: &windagent_protocol::v3::WorkspaceId,
) -> Result<(Arc<crate::sessions::WorkspaceActor>, std::path::PathBuf), RpcError> {
    let workspace = require_workspace(state, workspace_id)
        .await
        .map_err(|code| to_rpc(GitError::from(code)))?;
    let root = workspace.workspace.display_root().to_path_buf();
    Ok((workspace, root))
}

async fn status(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitStatusParams = parse_git(params)?;
    let state = ctx.state();
    let (_, root) = workspace_root(state, &params.workspace_id).await?;
    let timeout_s = git::git_timeout_s(state);
    let result = git::status(&state.git, params.workspace_id, &root, timeout_s).await;
    to_json(result)
}

async fn commit(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitCommitParams = parse_git(params)?;
    let state = ctx.state();
    let (_, root) = workspace_root(state, &params.workspace_id).await?;
    let timeout_s = git::git_timeout_s(state);
    let result = git::commit(&state.git, &root, &params.message, timeout_s)
        .await
        .map_err(to_rpc)?;
    to_json(result)
}

async fn push(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitPushParams = parse_git(params)?;
    let state = ctx.state();
    let (_, root) = workspace_root(state, &params.workspace_id).await?;
    let timeout_s = git::git_timeout_s(state);
    let result = git::push(&state.git, &root, params.mode, params.confirm, timeout_s)
        .await
        .map_err(to_rpc)?;
    to_json(result)
}

async fn continue_operation(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitContinueParams = parse_git(params)?;
    let state = ctx.state();
    let (_, root) = workspace_root(state, &params.workspace_id).await?;
    let timeout_s = git::git_timeout_s(state);
    let result = git::continue_operation(&state.git, params.workspace_id, &root, timeout_s)
        .await
        .map_err(to_rpc)?;
    to_json(result)
}

async fn generate_commit(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitGenerateCommitParams = parse_git(params)?;
    let state = ctx.state();
    let (_, root) = workspace_root(state, &params.workspace_id).await?;
    let result = ai::generate_commit(state, &state.git, &root, params)
        .await
        .map_err(to_rpc)?;
    to_json(result)
}

async fn generate_pr(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitGeneratePrParams = parse_git(params)?;
    let state = ctx.state();
    let (_, root) = workspace_root(state, &params.workspace_id).await?;
    let result = ai::generate_pr(state, &state.git, &root, params)
        .await
        .map_err(to_rpc)?;
    to_json(result)
}

async fn fix_commit_failure(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitFixCommitFailureParams = parse_git(params)?;
    let state = ctx.state();
    let (workspace, _) = workspace_root(state, &params.workspace_id).await?;
    let result = git_sessions::open_hook_fix_session(state, &workspace, params.model_ref.as_ref())
        .await
        .map_err(to_rpc)?;
    to_json(result)
}

async fn resolve_conflicts(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitResolveConflictsParams = parse_git(params)?;
    let state = ctx.state();
    let (workspace, _) = workspace_root(state, &params.workspace_id).await?;
    let result = git_sessions::open_resolve_conflicts_session(
        state,
        &workspace,
        params.workspace_id,
        params.model_ref.as_ref(),
    )
    .await
    .map_err(to_rpc)?;
    to_json(result)
}

async fn ci_failures(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitCiFailuresParams = parse_git(params)?;
    let state = ctx.state();
    let (_, root) = workspace_root(state, &params.workspace_id).await?;
    let timeout_s = git::git_timeout_s(state);
    let branch = git::current_branch(&root, timeout_s).await;
    let limit = params
        .limit
        .map(|value| u32::try_from(value.get()).unwrap_or(u32::MAX))
        .unwrap_or(10);
    let result = ci::ci_failures(&root, branch.as_deref(), limit, timeout_s).await;
    to_json(result)
}

async fn ci_log(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitCiLogParams = parse_git(params)?;
    let state = ctx.state();
    let (_, root) = workspace_root(state, &params.workspace_id).await?;
    let timeout_s = git::git_timeout_s(state);
    let result = ci::ci_log(&root, &params.run_id, timeout_s)
        .await
        .map_err(to_rpc)?;
    to_json(result)
}

async fn ci_fix_task(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: GitCiFixTaskParams = parse_git(params)?;
    let state = ctx.state();
    let (workspace, _) = workspace_root(state, &params.workspace_id).await?;
    let result = git_sessions::create_ci_fix_task(state, &workspace, params)
        .await
        .map_err(to_rpc)?;
    to_json(result)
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
