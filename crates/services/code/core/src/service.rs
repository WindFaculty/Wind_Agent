//! [`CodeService`] on the indexes and language servers of this process.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use lsp_types::Diagnostic;
use serde_json::Value;
use windagent_code_api::{
    AgentGraph, CodeGraphAnswer, CodeGraphError, CodeGraphRequest, CodeService,
    CodegraphFlowParams, CodegraphFlowResult, CodegraphImpactParams, CodegraphImpactResult,
    CodegraphInspectParams, CodegraphInspectResult, CodegraphMapParams, CodegraphMapResult,
    CodegraphNeighborsParams, CodegraphNeighborsResult, CodegraphSearchParams,
    CodegraphSearchResult, CodegraphStatusResult, GraphNodeRef, GraphSemanticState, InstallError,
    LspInstallResult, LspLanguage, LspRequest, LspSettings, QueryError, TracedMethods,
    WorkspaceRef,
};
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_types::WorkspaceId;

use crate::codegraph::CodegraphService;
use crate::host::CodeHost;
use crate::lsp::LspManager;
use crate::session_graph::SessionGraph;

pub struct CodeCore {
    host: Arc<dyn CodeHost>,
    graphs: Arc<CodegraphService>,
    servers: Arc<LspManager>,
    /// Sessions on the same workspace share one.
    sessions: Mutex<HashMap<AgentGraph, Arc<SessionGraph>>>,
}

impl CodeCore {
    /// Needs a Tokio runtime.
    pub fn new(
        host: Arc<dyn CodeHost>,
        supervisor: Arc<ProcessSupervisor>,
        settings: LspSettings,
    ) -> Arc<Self> {
        Arc::new(Self {
            graphs: Arc::new(CodegraphService::new(
                Arc::clone(&host),
                Arc::clone(&supervisor),
            )),
            servers: LspManager::new(Arc::clone(&host), supervisor, settings),
            host,
            sessions: Mutex::default(),
        })
    }

    #[must_use]
    pub fn servers(&self) -> &Arc<LspManager> {
        &self.servers
    }

    #[must_use]
    pub fn graphs(&self) -> &Arc<CodegraphService> {
        &self.graphs
    }

    /// Whether there is work that no call waits for.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.graphs.busy() || self.servers.busy()
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<AgentGraph, Arc<SessionGraph>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The graph the sessions on `graph` use.
    pub fn session(&self, graph: AgentGraph) -> Arc<SessionGraph> {
        let mut sessions = self.sessions();
        sessions.retain(|_, session| !session.ended());
        let session = sessions.entry(graph).or_insert_with_key(|graph| {
            SessionGraph::new(
                Arc::clone(&self.host),
                graph.clone(),
                Arc::clone(&self.graphs),
            )
        });
        Arc::clone(session)
    }
}

impl CodeService for CodeCore {
    fn lsp_configure(&self, settings: LspSettings) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.servers.configure(settings).await;
            Ok(())
        })
    }

    fn lsp_request(
        &self,
        workspace: WorkspaceRef,
        request: LspRequest,
    ) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move { self.servers.request(&workspace, request).await })
    }

    fn lsp_diagnostics(
        &self,
        workspace: WorkspaceRef,
        path: PathBuf,
        text: String,
    ) -> BoxFuture<'_, Result<Vec<Diagnostic>, String>> {
        Box::pin(async move { self.servers.diagnostics(&workspace, &path, text).await })
    }

    fn lsp_sync(
        &self,
        workspace: WorkspaceRef,
        path: PathBuf,
        text: String,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.servers.sync_existing(&workspace, &path, text).await;
            Ok(())
        })
    }

    fn lsp_close_document(
        &self,
        workspace: WorkspaceRef,
        path: PathBuf,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.servers.close_document(&workspace, &path).await;
            Ok(())
        })
    }

    fn lsp_install(
        &self,
        language: LspLanguage,
        workspaces: Vec<WorkspaceId>,
    ) -> BoxFuture<'_, Result<LspInstallResult, InstallError>> {
        Box::pin(async move { self.servers.install(language, &workspaces).await })
    }

    fn graph_status(
        &self,
        workspace: WorkspaceRef,
    ) -> BoxFuture<'_, Result<CodegraphStatusResult, QueryError>> {
        Box::pin(async move { Ok(self.graphs.status(&workspace)) })
    }

    fn graph_map(
        &self,
        workspace: WorkspaceRef,
        params: CodegraphMapParams,
    ) -> BoxFuture<'_, Result<CodegraphMapResult, QueryError>> {
        Box::pin(async move { self.graphs.map(&workspace, &params).await })
    }

    fn graph_search(
        &self,
        workspace: WorkspaceRef,
        params: CodegraphSearchParams,
    ) -> BoxFuture<'_, Result<CodegraphSearchResult, QueryError>> {
        Box::pin(async move { self.graphs.search(&workspace, &params).await })
    }

    fn graph_inspect(
        &self,
        workspace: WorkspaceRef,
        params: CodegraphInspectParams,
        traced: TracedMethods,
    ) -> BoxFuture<'_, Result<CodegraphInspectResult, QueryError>> {
        Box::pin(async move { self.graphs.inspect(&workspace, &params, &traced).await })
    }

    fn graph_neighbors(
        &self,
        workspace: WorkspaceRef,
        params: CodegraphNeighborsParams,
        traced: TracedMethods,
    ) -> BoxFuture<'_, Result<CodegraphNeighborsResult, QueryError>> {
        Box::pin(async move { self.graphs.neighbors(&workspace, &params, &traced).await })
    }

    fn graph_flow(
        &self,
        workspace: WorkspaceRef,
        params: CodegraphFlowParams,
        traced: TracedMethods,
    ) -> BoxFuture<'_, Result<CodegraphFlowResult, QueryError>> {
        Box::pin(async move { self.graphs.flow(&workspace, &params, &traced).await })
    }

    fn graph_impact(
        &self,
        workspace: WorkspaceRef,
        params: CodegraphImpactParams,
    ) -> BoxFuture<'_, Result<CodegraphImpactResult, QueryError>> {
        Box::pin(async move { self.graphs.impact(&workspace, params).await })
    }

    fn graph_handlers(
        &self,
        workspace: WorkspaceRef,
        methods: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<Option<GraphNodeRef>>, QueryError>> {
        Box::pin(async move { Ok(self.graphs.handlers(&workspace, &methods).await) })
    }

    fn graph_refresh(
        &self,
        workspace: WorkspaceRef,
    ) -> BoxFuture<'_, Result<GraphSemanticState, QueryError>> {
        Box::pin(async move { Ok(self.graphs.refresh_semantic(&workspace).await) })
    }

    fn agent_warm(&self, graph: AgentGraph) -> BoxFuture<'_, Result<(), CodeGraphError>> {
        Box::pin(async move {
            self.session(graph).warm();
            Ok(())
        })
    }

    fn agent_ask(
        &self,
        graph: AgentGraph,
        request: CodeGraphRequest,
        traced: TracedMethods,
        fresh: Option<Vec<String>>,
    ) -> BoxFuture<'_, Result<(CodeGraphAnswer, Option<bool>), CodeGraphError>> {
        Box::pin(async move {
            let session = self.session(graph);
            session.query(request, &traced, fresh.as_deref()).await
        })
    }

    fn agent_ensure_fresh(
        &self,
        graph: AgentGraph,
        paths: Vec<String>,
    ) -> BoxFuture<'_, Result<bool, CodeGraphError>> {
        Box::pin(async move { Ok(self.session(graph).ensure_fresh(&paths).await) })
    }

    fn close_workspace(&self, id: WorkspaceId) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.graphs.close(&id);
            self.sessions().retain(|graph, _| graph.workspace.id != id);
            self.servers.close_workspace(&id).await;
            Ok(())
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.servers.shutdown().await;
            Ok(())
        })
    }
}
