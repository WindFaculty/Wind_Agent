//! Adapter between the composition root's concrete workspace context and the
//! agent capability's opaque [`WorkspaceContext`] port.

use std::any::Any;
use wind_agent_runtime::WorkspaceContext;
use wind_domain::WorkspaceId;
use wind_workspace::ResolvedWorkspaceContext;

/// Opaque wrapper the agent forwards to the tool/verifier ports.
pub struct AgentWorkspace {
    inner: ResolvedWorkspaceContext,
}

impl AgentWorkspace {
    pub fn new(inner: ResolvedWorkspaceContext) -> Self {
        Self { inner }
    }

    /// Recover the concrete context from the opaque port handle.
    pub fn resolve(workspace: &dyn WorkspaceContext) -> Option<&ResolvedWorkspaceContext> {
        workspace
            .as_any()
            .downcast_ref::<AgentWorkspace>()
            .map(|workspace| &workspace.inner)
    }
}

impl WorkspaceContext for AgentWorkspace {
    fn workspace_id(&self) -> &WorkspaceId {
        &self.inner.workspace_id
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
