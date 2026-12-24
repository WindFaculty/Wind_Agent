//! Questions to the code graph that also need Git or the open workspaces.

use std::sync::Arc;

use windagent_code::codegraph::QueryError;
use windagent_code_api::{CodegraphImpactParams, CodegraphImpactResult, CodegraphTraceGetResult};
use windagent_types::{ErrorCode, WorkspaceId};

use crate::sessions::{Sessions, WorkspaceActor};

/// The impact of the named targets, or of the uncommitted changes.
pub(crate) async fn impact(
    state: &Sessions,
    owner: &Arc<WorkspaceActor>,
    params: CodegraphImpactParams,
) -> Result<CodegraphImpactResult, QueryError> {
    if !params.targets.is_empty() {
        return state.codegraph.impact(owner, &params).await;
    }
    let changed = state
        .git
        .uncommitted_files(owner.workspace.display_root())
        .await;
    state
        .codegraph
        .impact_of_changes(owner, params, changed)
        .await
}

pub(crate) async fn trace(
    state: &Arc<Sessions>,
    trace_id: &str,
    workspace_id: Option<&WorkspaceId>,
) -> Result<CodegraphTraceGetResult, ErrorCode> {
    let owner = match workspace_id {
        Some(id) => Some(state.open_workspace(id).await?),
        None => None,
    };
    let build = match option_env!("WINDAGENT_BUILD_COMMIT") {
        Some(commit) => format!("{}+{commit}", env!("CARGO_PKG_VERSION")),
        None => env!("CARGO_PKG_VERSION").to_string(),
    };
    state
        .codegraph
        .trace(owner.as_ref(), trace_id, build)
        .await
        .ok_or(ErrorCode::NotFound)
}
