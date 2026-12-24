//! The single host connector for the code service: implements the narrow
//! `windagent_code::host` traits over the host's state, and adapts the
//! service to the agent's code graph and LSP tool interfaces.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use windagent_audit::{AuditKind, AuditLog, AuditRecord};
use windagent_code::host::{
    AuditHost, CodeEvent, CodeHost, EventHost, WorkspaceChange, WorkspaceHost, WorkspaceRef,
    WorkspaceWatch,
};
use windagent_code::lsp::InstallErrorCode;
use windagent_code::session_graph::SessionGraph;
use windagent_code_api::{LspInstallResult, LspLanguage, LspSettings, LspStatusNotification};
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_setting_api::HostSettings;
use windagent_types::{ErrorCode, SafeU64, WorkspaceId};
use windagent_workspace::registry::WorkspaceRegistry;
use windagent_workspace::{Workspace, WorkspaceEvent};
use windagent_workspace_api::WorkspaceUpdate;

use crate::lsp::LspManager;
use crate::sessions::Sessions;

// ---------------------------------------------------------------------------
// Host bridge
// ---------------------------------------------------------------------------

pub(crate) struct HostCodeBridge {
    sessions: Option<Weak<Sessions>>,
    registry: Option<Arc<WorkspaceRegistry>>,
    audit: Option<Arc<AuditLog>>,
    profile_root: PathBuf,
    /// A worktree the registry does not list. Every other workspace is looked up
    /// again on each call, so that a closed one is seen as closed.
    unlisted: Option<Arc<Workspace>>,
    status: Option<mpsc::UnboundedSender<LspStatusNotification>>,
    graph_events: Option<mpsc::UnboundedSender<CodeEvent>>,
}

impl HostCodeBridge {
    fn for_lsp(
        registry: Arc<WorkspaceRegistry>,
        audit: Arc<AuditLog>,
        status: mpsc::UnboundedSender<LspStatusNotification>,
    ) -> Arc<Self> {
        let profile_root = registry.profile().root().to_path_buf();
        Arc::new(Self {
            sessions: None,
            registry: Some(registry),
            audit: Some(audit),
            profile_root,
            unlisted: None,
            status: Some(status),
            graph_events: None,
        })
    }

    fn for_sessions(sessions: Arc<Sessions>, workspace: Option<Arc<Workspace>>) -> Arc<Self> {
        let profile_root = sessions.profile_root.root().to_path_buf();
        let (graph_tx, mut graph_rx) = mpsc::unbounded_channel::<CodeEvent>();
        let worker_sessions = Arc::downgrade(&sessions);
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(async move {
                while let Some(event) = graph_rx.recv().await {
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
                    let Some(worker_sessions) = worker_sessions.upgrade() else {
                        break;
                    };
                    if let Some(actor) = worker_sessions.workspace(&workspace_id) {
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
            });
        }
        Arc::new(Self {
            audit: Some(Arc::clone(&sessions.audit)),
            registry: Some(Arc::clone(&sessions.registry)),
            profile_root,
            sessions: Some(Arc::downgrade(&sessions)),
            unlisted: workspace,
            status: None,
            graph_events: Some(graph_tx),
        })
    }

    fn for_workspace(workspace: Arc<Workspace>) -> Arc<Self> {
        let profile_root = workspace.profile().root().to_path_buf();
        Arc::new(Self {
            sessions: None,
            registry: None,
            audit: None,
            profile_root,
            unlisted: Some(workspace),
            status: None,
            graph_events: None,
        })
    }

    fn known(&self, id: &WorkspaceId) -> Option<Arc<Workspace>> {
        self.registry
            .as_ref()
            .and_then(|registry| registry.get(id))
            .or_else(|| {
                self.unlisted
                    .clone()
                    .filter(|workspace| workspace.id() == id)
            })
    }
}

fn workspace_ref(workspace: &dyn windagent_workspace_api::Workspace) -> WorkspaceRef {
    WorkspaceRef {
        id: workspace.id().clone(),
        root: workspace.root().to_path_buf(),
        display_root: workspace.display_root().to_path_buf(),
        name: workspace.name().to_string(),
        opening: std::ptr::from_ref(workspace).cast::<()>() as usize,
    }
}

impl WorkspaceHost for HostCodeBridge {
    fn profile_root(&self) -> PathBuf {
        self.profile_root.clone()
    }

    fn workspace(&self, id: &WorkspaceId) -> Option<WorkspaceRef> {
        self.known(id).map(|workspace| workspace_ref(&*workspace))
    }

    fn workspaces(&self) -> Vec<WorkspaceRef> {
        self.registry
            .as_ref()
            .map(|registry| {
                registry
                    .list()
                    .iter()
                    .map(|workspace| workspace_ref(&**workspace))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn ensure_workspace<'a>(&'a self, id: &'a WorkspaceId) -> BoxFuture<'a, Option<WorkspaceRef>> {
        Box::pin(async move {
            if let Some(weak) = &self.sessions {
                let sessions = weak.upgrade()?;
                let actor = sessions.ensure_workspace(id).await.ok()?;
                return Some(workspace_ref(&*actor.workspace));
            }
            self.workspace(id)
        })
    }

    fn list_files(&self, workspace: &WorkspaceRef) -> Result<Vec<String>, String> {
        let workspace = self
            .known(&workspace.id)
            .ok_or_else(|| "workspace is not open".to_string())?;
        // Same ignore/secret/internal-name walk as grep and tree: secret files
        // such as `.env` and `id_rsa` never reach the graph.
        let paths = windagent_workspace::search::walk_files(&workspace, false)
            .map_err(|error| format!("listing the workspace failed: {error}"))?;
        Ok(paths
            .iter()
            .map(|relative| windagent_workspace::paths::path_string(relative))
            .collect())
    }

    fn uncommitted_files<'a>(&'a self, workspace: &'a WorkspaceRef) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            let Some(sessions) = self.sessions.as_ref().and_then(Weak::upgrade) else {
                return Vec::new();
            };
            sessions
                .git
                .uncommitted_files(&workspace.display_root)
                .await
        })
    }
}

impl WorkspaceWatch for HostCodeBridge {
    fn subscribe(&self, workspace: &WorkspaceRef) -> broadcast::Receiver<WorkspaceChange> {
        let (tx, rx) = broadcast::channel(256);
        let Some(source) = self.known(&workspace.id) else {
            return rx;
        };
        let mut events = source.subscribe();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(WorkspaceEvent::FilesChanged { paths, .. }) => {
                        if tx.send(WorkspaceChange::FilesChanged { paths }).is_err() {
                            break;
                        }
                    }
                    Ok(WorkspaceEvent::RescanNeeded) => {
                        if tx.send(WorkspaceChange::RescanNeeded).is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if tx.send(WorkspaceChange::RescanNeeded).is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        rx
    }

    fn start_watcher(&self, workspace: &WorkspaceRef) -> Result<(), String> {
        let workspace = self
            .known(&workspace.id)
            .ok_or_else(|| "workspace is not open".to_string())?;
        workspace.start_watcher().map_err(|error| error.to_string())
    }
}

impl AuditHost for HostCodeBridge {
    fn record_process(&self, data: Value) {
        if let Some(audit) = &self.audit {
            let _ = audit.append(AuditRecord::new(AuditKind::Process, data));
        }
    }
}

impl EventHost for HostCodeBridge {
    fn publish(&self, event: CodeEvent) {
        match event {
            CodeEvent::LspStatus {
                workspace_id,
                language,
                state,
                server_path,
                version,
                error,
            } => {
                if let Some(status) = &self.status {
                    let _ = status.send(LspStatusNotification {
                        workspace_id,
                        language,
                        state,
                        server_path,
                        version,
                        error,
                    });
                }
            }
            CodeEvent::CodegraphChanged { .. } => {
                if let Some(events) = &self.graph_events {
                    let _ = events.send(event);
                }
            }
        }
    }
}

impl windagent_code::codegraph::GraphOwner for crate::sessions::WorkspaceActor {
    fn workspace(&self) -> WorkspaceRef {
        workspace_ref(&*self.workspace)
    }

    fn host(&self) -> Arc<dyn CodeHost> {
        HostCodeBridge::for_sessions(Arc::clone(&self.state), Some(Arc::clone(&self.workspace)))
    }

    fn supervisor(&self) -> Arc<ProcessSupervisor> {
        Arc::clone(&self.state.supervisor)
    }
}

// ---------------------------------------------------------------------------
// LSP adapter and host wrapper
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct InstallError {
    pub code: Box<ErrorCode>,
    pub message: String,
}

impl From<windagent_code::lsp::InstallError> for InstallError {
    fn from(error: windagent_code::lsp::InstallError) -> Self {
        let code = match error.code {
            InstallErrorCode::Internal => ErrorCode::Internal,
            InstallErrorCode::NotFound => ErrorCode::NotFound,
            InstallErrorCode::DownloadFailed => ErrorCode::DownloadFailed,
            InstallErrorCode::HashMismatch => ErrorCode::HashMismatch,
        };
        Self {
            code: Box::new(code),
            message: error.message,
        }
    }
}

impl LspManager {
    pub(crate) fn new(
        supervisor: Arc<ProcessSupervisor>,
        registry: Arc<WorkspaceRegistry>,
        audit: Arc<AuditLog>,
        settings: LspSettings,
        status: mpsc::UnboundedSender<LspStatusNotification>,
    ) -> Arc<Self> {
        let host = HostCodeBridge::for_lsp(registry, audit, status);
        let core = windagent_code::lsp::LspManager::new(host, Arc::clone(&supervisor), settings);
        Arc::new(Self {
            core,
            #[cfg(test)]
            supervisor,
        })
    }

    pub(crate) async fn configure(&self, settings: LspSettings) {
        self.core.configure(settings).await;
    }

    pub(crate) async fn install(
        &self,
        language: LspLanguage,
    ) -> Result<LspInstallResult, InstallError> {
        self.core
            .install(language)
            .await
            .map_err(InstallError::from)
    }

    pub(crate) async fn close_workspace(&self, id: &WorkspaceId) {
        self.core.close_workspace(id).await;
    }

    pub(crate) async fn shutdown(&self) {
        self.core.shutdown().await;
    }

    #[cfg(test)]
    pub(crate) fn set_test_launch(
        &self,
        program: PathBuf,
        args: Vec<String>,
        path: PathBuf,
    ) -> bool {
        self.core.set_test_launch(windagent_code::lsp::TestLaunch {
            program,
            args,
            path,
        })
    }

    #[cfg(test)]
    pub(crate) fn language_name_for_test(language: LspLanguage) -> &'static str {
        windagent_code::lsp::language_name_for_test(language)
    }

    #[cfg(test)]
    pub(crate) fn node_on_path_for_test() -> Option<PathBuf> {
        windagent_code::lsp::node_on_path_for_test()
    }

    #[cfg(test)]
    pub(crate) async fn discover_test_path(
        &self,
        workspace: &Workspace,
        language: LspLanguage,
    ) -> Result<Option<PathBuf>, String> {
        let workspace = workspace_ref(workspace);
        self.core
            .discover_test_path(Some(&workspace), language)
            .await
    }
}

impl windagent_agent_api::lsp::LspService for LspManager {
    fn request<'a>(
        &'a self,
        workspace: &'a dyn windagent_workspace_api::Workspace,
        request: windagent_agent_api::lsp::LspRequest,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let workspace = workspace_ref(workspace);
            let request = windagent_code::lsp::LspRequest {
                language: request.language,
                document: request.document,
                method: request.method,
                params: request.params,
            };
            self.core.request(&workspace, request).await
        })
    }

    fn diagnostics<'a>(
        &'a self,
        workspace: &'a dyn windagent_workspace_api::Workspace,
        path: &'a Path,
        text: String,
    ) -> BoxFuture<'a, Result<Vec<lsp_types::Diagnostic>, String>> {
        Box::pin(async move {
            let workspace = workspace_ref(workspace);
            self.core.diagnostics(&workspace, path, text).await
        })
    }

    fn close_document<'a>(
        &'a self,
        workspace: &'a dyn windagent_workspace_api::Workspace,
        path: &'a Path,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let workspace = workspace_ref(workspace);
            self.core.close_document(&workspace, path).await;
        })
    }

    fn sync_existing<'a>(
        &'a self,
        workspace: &'a dyn windagent_workspace_api::Workspace,
        path: &'a Path,
        text: String,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let workspace = workspace_ref(workspace);
            self.core.sync_existing(&workspace, path, text).await;
        })
    }

    fn attach_diagnostics(&self) -> bool {
        self.core.attach_diagnostics()
    }
}

// ---------------------------------------------------------------------------
// Agent `code_graph` tool connector
// ---------------------------------------------------------------------------

struct HostCodeGraph {
    graph: Arc<SessionGraph>,
}

impl windagent_agent_api::code_graph::CodeGraphService for HostCodeGraph {
    fn query<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        request: windagent_agent_api::code_graph::CodeGraphRequest,
    ) -> BoxFuture<
        'a,
        Result<
            windagent_agent_api::code_graph::CodeGraphAnswer,
            windagent_agent_api::code_graph::CodeGraphError,
        >,
    > {
        Box::pin(self.graph.query(request))
    }

    fn query_fresh<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        request: windagent_agent_api::code_graph::CodeGraphRequest,
        paths: Vec<String>,
    ) -> BoxFuture<
        'a,
        Result<
            (
                windagent_agent_api::code_graph::CodeGraphAnswer,
                Option<bool>,
            ),
            windagent_agent_api::code_graph::CodeGraphError,
        >,
    > {
        Box::pin(self.graph.query_fresh(request, paths))
    }

    fn ensure_fresh<'a>(
        &'a self,
        _workspace: &'a dyn windagent_workspace_api::Workspace,
        paths: Vec<String>,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move { self.graph.ensure_fresh(paths).await })
    }
}

/// Binds `code_graph` to a session unless it is switched off.
pub(crate) fn install(
    session: &windagent_agent::session::Session,
    state: &Arc<Sessions>,
    workspace: &Arc<Workspace>,
    settings: &HostSettings,
) {
    let enabled = settings
        .code_graph
        .as_ref()
        .is_none_or(|code_graph| code_graph.agent_tool);
    let mode = windagent_agent_api::code_graph::CodeGraphToolMode::from_env(enabled);
    if mode == windagent_agent_api::code_graph::CodeGraphToolMode::Off {
        return;
    }
    let host = HostCodeBridge::for_sessions(Arc::clone(state), Some(Arc::clone(workspace)));
    let graph = SessionGraph::new(
        host,
        workspace.id().clone(),
        state.codegraph.clone(),
        Arc::clone(&state.supervisor),
    );
    let service = Arc::new(HostCodeGraph { graph });
    // Build the graph while the model thinks about its first step.
    let warm = Arc::clone(&service);
    tokio::spawn(async move {
        warm.graph.warm().await;
    });
    session.set_code_graph_service(service, mode);
}

/// Test-only constructor for the workspace index with the host connector.
#[doc(hidden)]
pub fn workspace_index(
    workspace: Arc<Workspace>,
    cache_dir: PathBuf,
    pipeline: windagent_code::codegraph::Pipeline,
    limits: windagent_code::codegraph::Limits,
    changes: mpsc::UnboundedSender<windagent_code::codegraph::Change>,
) -> Arc<windagent_code::codegraph::WorkspaceIndex> {
    let host = HostCodeBridge::for_workspace(Arc::clone(&workspace));
    windagent_code::codegraph::WorkspaceIndex::open(
        host,
        workspace_ref(&*workspace),
        cache_dir,
        pipeline,
        limits,
        changes,
    )
}

#[cfg(all(test, windows))]
mod lsp_tests;

#[cfg(test)]
mod codegraph_tests;
