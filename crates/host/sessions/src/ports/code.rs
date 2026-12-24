//! Gives a session its `code_graph` tool, and open workspaces the changes of
//! their graph.

use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use tokio::sync::mpsc;
use windagent_agent_api::code_graph::{
    CodeGraphAnswer, CodeGraphError, CodeGraphRequest, CodeGraphToolMode,
};
use windagent_code_api::{AgentGraph, CodeEvent};
use windagent_setting_api::HostSettings;
use windagent_types::SafeU64;
use windagent_workspace::Workspace;
use windagent_workspace_api::WorkspaceUpdate;

use crate::code::{Code, traced, workspace_ref};
use crate::sessions::Sessions;

/// Passes the changes of each graph to the actor of its workspace, until the
/// sessions are gone.
pub async fn forward_graph_changes(
    sessions: Weak<Sessions>,
    mut changes: mpsc::UnboundedReceiver<CodeEvent>,
) {
    while let Some(event) = changes.recv().await {
        let CodeEvent::CodegraphChanged {
            workspace_id,
            snapshot,
            state,
            semantic,
            changed_files,
        } = event
        else {
            continue;
        };
        let Some(sessions) = sessions.upgrade() else {
            break;
        };
        if let Some(actor) = sessions.workspace(&workspace_id) {
            actor
                .emit(WorkspaceUpdate::CodegraphChanged {
                    snapshot: SafeU64::saturating(snapshot),
                    state,
                    semantic,
                    changed_files,
                })
                .await;
        }
    }
}

struct SessionCode {
    code: Arc<Code>,
    sessions: Weak<Sessions>,
    workspace: Arc<Workspace>,
}

impl SessionCode {
    /// The index the UI uses when the session works in an open workspace, and
    /// one of its own in a worktree the host does not list.
    async fn graph(&self) -> Result<AgentGraph, CodeGraphError> {
        let workspace = self.code.lend(&self.workspace);
        let sessions = self
            .sessions
            .upgrade()
            .ok_or_else(|| CodeGraphError::Unavailable("the host is shutting down".into()))?;
        let open = sessions.ensure_workspace(&workspace.id).await.ok();
        let shared =
            open.is_some_and(|actor| workspace_ref(&*actor.workspace).opening == workspace.opening);
        Ok(AgentGraph { workspace, shared })
    }

    async fn ask(
        &self,
        request: CodeGraphRequest,
        fresh: Option<Vec<String>>,
    ) -> Result<(CodeGraphAnswer, Option<bool>), CodeGraphError> {
        let graph = self.graph().await?;
        self.code
            .service
            .agent_ask(graph, request, traced(), fresh)
            .await
    }

    /// Builds the graph while the model thinks about its first step.
    async fn warm(&self) {
        if let Ok(graph) = self.graph().await {
            let _ = self.code.service.agent_warm(graph).await;
        }
    }
}

impl windagent_agent_api::code_graph::CodeGraphService for SessionCode {
    fn query<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        request: CodeGraphRequest,
    ) -> BoxFuture<'a, Result<CodeGraphAnswer, CodeGraphError>> {
        Box::pin(async move { Ok(self.ask(request, None).await?.0) })
    }

    fn query_fresh<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        request: CodeGraphRequest,
        paths: Vec<String>,
    ) -> BoxFuture<'a, Result<(CodeGraphAnswer, Option<bool>), CodeGraphError>> {
        Box::pin(self.ask(request, Some(paths)))
    }

    fn ensure_fresh<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        paths: Vec<String>,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let Ok(graph) = self.graph().await else {
                return false;
            };
            let fresh = self.code.service.agent_ensure_fresh(graph, paths).await;
            fresh.unwrap_or(false)
        })
    }
}

/// Binds `code_graph` to a session unless it is switched off.
pub fn install(
    session: &windagent_agent::session::Session,
    state: &Arc<Sessions>,
    workspace: &Arc<Workspace>,
    settings: &HostSettings,
) {
    let enabled = settings
        .code_graph
        .as_ref()
        .is_none_or(|code_graph| code_graph.agent_tool);
    let mode = CodeGraphToolMode::from_env(enabled);
    if mode == CodeGraphToolMode::Off {
        return;
    }
    let service = Arc::new(SessionCode {
        code: Arc::clone(&state.code),
        sessions: Arc::downgrade(state),
        workspace: Arc::clone(workspace),
    });
    let warm = Arc::clone(&service);
    tokio::spawn(async move { warm.warm().await });
    session.set_code_graph_service(service, mode);
}

#[cfg(all(test, windows))]
mod lsp_tests;
