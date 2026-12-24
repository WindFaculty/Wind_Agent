//! Questions to the code graph that also need the open workspaces.

use std::sync::Arc;

use windagent_code_api::CodegraphTraceGetResult;
use windagent_types::{ErrorCode, WorkspaceId};

use crate::sessions::Sessions;

pub async fn trace(
    state: &Arc<Sessions>,
    trace_id: &str,
    workspace_id: Option<&WorkspaceId>,
) -> Result<CodegraphTraceGetResult, ErrorCode> {
    let owner = match workspace_id {
        Some(id) => Some(state.open_workspace(id).await?),
        None => None,
    };
    state
        .code
        .trace(owner.as_ref().map(|owner| &owner.workspace), trace_id)
        .await
        .ok_or(ErrorCode::NotFound)
}
