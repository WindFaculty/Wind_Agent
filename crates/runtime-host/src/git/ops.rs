//! Git operations called by both protocol v3 handlers and API v4.
//!
//! These take only what the domain needs: the Git service, settings, the
//! models layer and the open workspace. Resolving a workspace id to its open
//! actor stays in the handlers, which own the sessions layer.

use std::sync::Arc;

use windagent_scm_api::GitPushMode;
use windagent_types::ModelRef;
use windagent_workspace::Workspace;

use super::types::{
    CiFailures, CiLog, Commit, Continue, GeneratedCommit, GeneratedPr, Push, Status,
};
use super::{GitError, GitService, ai, ci, git_timeout_s};
use crate::base::Base;
use crate::models::Models;

pub(crate) async fn status(
    service: &GitService,
    base: &Base,
    workspace: &Arc<Workspace>,
) -> Status {
    let timeout_s = git_timeout_s(base);
    super::status(
        service,
        workspace.id().clone(),
        workspace.display_root(),
        timeout_s,
    )
    .await
}

pub(crate) async fn commit(
    service: &GitService,
    base: &Base,
    workspace: &Arc<Workspace>,
    message: &str,
) -> Result<Commit, GitError> {
    let timeout_s = git_timeout_s(base);
    super::commit(service, workspace.display_root(), message, timeout_s).await
}

pub(crate) async fn push(
    service: &GitService,
    base: &Base,
    workspace: &Arc<Workspace>,
    mode: GitPushMode,
    confirm: bool,
) -> Result<Push, GitError> {
    let timeout_s = git_timeout_s(base);
    super::push(service, workspace.display_root(), mode, confirm, timeout_s).await
}

pub(crate) async fn continue_operation(
    service: &GitService,
    base: &Base,
    workspace: &Arc<Workspace>,
) -> Result<Continue, GitError> {
    let timeout_s = git_timeout_s(base);
    super::continue_operation(
        service,
        workspace.id().clone(),
        workspace.display_root(),
        timeout_s,
    )
    .await
}

pub(crate) async fn generate_commit(
    models: &Models,
    workspace: &Arc<Workspace>,
    template: Option<String>,
    model_ref: Option<&ModelRef>,
) -> Result<GeneratedCommit, GitError> {
    ai::generate_commit(models, workspace.display_root(), template, model_ref).await
}

pub(crate) async fn generate_pr(
    models: &Models,
    workspace: &Arc<Workspace>,
    base: &str,
    current_title: Option<String>,
    current_body: Option<String>,
    template: Option<String>,
    model_ref: Option<&ModelRef>,
) -> Result<GeneratedPr, GitError> {
    ai::generate_pr(
        models,
        workspace.display_root(),
        base,
        current_title,
        current_body,
        template,
        model_ref,
    )
    .await
}

pub(crate) async fn ci_failures(
    base: &Base,
    workspace: &Arc<Workspace>,
    limit: Option<u32>,
) -> CiFailures {
    let timeout_s = git_timeout_s(base);
    let root = workspace.display_root();
    let branch = super::current_branch(root, timeout_s).await;
    let limit = limit.unwrap_or(10);
    ci::ci_failures(root, branch.as_deref(), limit, timeout_s).await
}

pub(crate) async fn ci_log(
    base: &Base,
    workspace: &Arc<Workspace>,
    run_id: &str,
) -> Result<CiLog, GitError> {
    let timeout_s = git_timeout_s(base);
    ci::ci_log(workspace.display_root(), run_id, timeout_s).await
}
