//! The host's side of the code service: what the service needs from the host,
//! and the calls the host makes with an open workspace in hand.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, watch};
use windagent_audit::{AuditKind, AuditLog, AuditRecord};
use windagent_code::host::{
    AuditHost, CodeEvent, EventHost, WorkspaceChange, WorkspaceHost, WorkspaceRef, WorkspaceWatch,
};
use windagent_code_api::{
    CodeService, CodegraphFlowParams, CodegraphFlowResult, CodegraphImpactParams,
    CodegraphImpactResult, CodegraphInspectParams, CodegraphInspectResult, CodegraphMapParams,
    CodegraphMapResult, CodegraphNeighborsParams, CodegraphNeighborsResult, CodegraphSearchParams,
    CodegraphSearchResult, CodegraphStatusResult, CodegraphTraceGetResult, GraphSemanticState,
    GraphTraceSpan, GraphTraceSummary, InstallErrorCode, LspInstallResult, LspInstalledEntry,
    LspLanguage, LspRequest, LspSettings, LspStatusNotification, QueryError, TracedMethods,
};
use windagent_host_base::base::Base;
use windagent_platform::trace::{GLOBAL, TraceSpan, TraceSummary};
use windagent_scm::Scm;
use windagent_service_process::{ServiceState, ServiceStatus};
use windagent_types::{ErrorCode, Failure, WorkspaceId};
use windagent_workspace::registry::WorkspaceRegistry;
use windagent_workspace::{Workspace, WorkspaceEvent};

pub fn workspace_ref(workspace: &dyn windagent_workspace_api::Workspace) -> WorkspaceRef {
    WorkspaceRef {
        id: workspace.id().clone(),
        root: workspace.root().to_path_buf(),
        display_root: workspace.display_root().to_path_buf(),
        name: workspace.name().to_string(),
        opening: std::ptr::from_ref(workspace).cast::<()>() as usize,
    }
}

// ---------------------------------------------------------------------------
// What the service asks
// ---------------------------------------------------------------------------

/// Where the service's events go.
pub struct CodeUpdates {
    pub lsp: mpsc::UnboundedSender<LspStatusNotification>,
    /// Only [`CodeEvent::CodegraphChanged`].
    pub graph: mpsc::UnboundedSender<CodeEvent>,
}

/// The files, watcher and logs of the host.
pub struct CodeFiles {
    registry: Arc<WorkspaceRegistry>,
    audit: Arc<AuditLog>,
    /// Not in tests without a host.
    git: Option<Arc<Scm>>,
    updates: CodeUpdates,
    /// Workspaces the registry does not list, by opening.
    unlisted: Mutex<HashMap<usize, Weak<Workspace>>>,
    /// Asks the relays of an opening for a [`WorkspaceChange::Mark`].
    marks: Mutex<HashMap<usize, Vec<mpsc::UnboundedSender<u64>>>>,
}

impl CodeFiles {
    pub fn new(
        registry: Arc<WorkspaceRegistry>,
        audit: Arc<AuditLog>,
        git: Arc<Scm>,
        updates: CodeUpdates,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            audit,
            git: Some(git),
            updates,
            unlisted: Mutex::default(),
            marks: Mutex::default(),
        })
    }

    /// Without uncommitted files.
    #[doc(hidden)]
    pub fn for_test(
        registry: Arc<WorkspaceRegistry>,
        audit: Arc<AuditLog>,
        updates: CodeUpdates,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            audit,
            git: None,
            updates,
            unlisted: Mutex::default(),
            marks: Mutex::default(),
        })
    }

    /// Lets the service read a workspace the registry may not list, for as long
    /// as somebody holds it.
    fn lend(&self, workspace: &Arc<Workspace>) {
        let mut unlisted = self.unlisted.lock().unwrap_or_else(PoisonError::into_inner);
        unlisted.retain(|_, workspace| workspace.strong_count() > 0);
        unlisted.insert(
            workspace_ref(&**workspace).opening,
            Arc::downgrade(workspace),
        );
    }

    /// The registry's workspace, when it is still this opening.
    fn listed(&self, wanted: &WorkspaceRef) -> Option<Arc<Workspace>> {
        self.registry
            .get(&wanted.id)
            .filter(|workspace| workspace_ref(&**workspace).opening == wanted.opening)
    }

    fn known(&self, wanted: &WorkspaceRef) -> Result<Arc<Workspace>, String> {
        self.listed(wanted)
            .or_else(|| {
                let unlisted = self.unlisted.lock().unwrap_or_else(PoisonError::into_inner);
                unlisted.get(&wanted.opening)?.upgrade()
            })
            .filter(|workspace| workspace.id() == &wanted.id)
            .ok_or_else(|| "workspace is not open".to_string())
    }
}

impl WorkspaceHost for CodeFiles {
    fn profile_root(&self) -> PathBuf {
        self.registry.profile().root().to_path_buf()
    }

    fn list_files(&self, workspace: &WorkspaceRef) -> Result<Vec<String>, String> {
        let workspace = self.known(workspace)?;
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
            match &self.git {
                Some(git) => git.uncommitted_files(&workspace.display_root).await,
                None => Vec::new(),
            }
        })
    }
}

impl WorkspaceWatch for CodeFiles {
    fn subscribe(&self, workspace: &WorkspaceRef) -> broadcast::Receiver<WorkspaceChange> {
        let (tx, rx) = broadcast::channel(256);
        let Ok(source) = self.known(workspace) else {
            return rx;
        };
        let mut events = source.subscribe();
        let (asked, mut marks) = mpsc::unbounded_channel();
        {
            let mut relays = self.marks.lock().unwrap_or_else(PoisonError::into_inner);
            relays.retain(|_, asked| {
                asked.retain(|asked| !asked.is_closed());
                !asked.is_empty()
            });
            relays.entry(workspace.opening).or_default().push(asked);
        }
        tokio::spawn(async move {
            loop {
                let change = tokio::select! {
                    // A mark is only looked at when no change is left before it.
                    biased;
                    () = tx.closed() => break,
                    event = events.recv() => match event {
                        Ok(WorkspaceEvent::FilesChanged { paths, .. }) => {
                            WorkspaceChange::FilesChanged { paths }
                        }
                        Ok(WorkspaceEvent::RescanNeeded)
                        | Err(broadcast::error::RecvError::Lagged(_)) => {
                            WorkspaceChange::RescanNeeded
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    Some(mark) = marks.recv() => WorkspaceChange::Mark(mark),
                };
                if tx.send(change).is_err() {
                    break;
                }
            }
        });
        rx
    }

    fn mark<'a>(&'a self, workspace: &'a WorkspaceRef, mark: u64) -> BoxFuture<'a, bool> {
        let relays = self.marks.lock().unwrap_or_else(PoisonError::into_inner);
        let sent = relays
            .get(&workspace.opening)
            .into_iter()
            .flatten()
            .filter(|asked| asked.send(mark).is_ok())
            .count();
        Box::pin(std::future::ready(sent > 0))
    }

    fn start_watcher(&self, workspace: &WorkspaceRef) -> Result<(), String> {
        self.known(workspace)?
            .start_watcher()
            .map_err(|error| error.to_string())
    }
}

impl AuditHost for CodeFiles {
    fn record_process(&self, data: Value) {
        let _ = self
            .audit
            .append(AuditRecord::new(AuditKind::Process, data));
    }
}

impl EventHost for CodeFiles {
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
                let _ = self.updates.lsp.send(LspStatusNotification {
                    workspace_id,
                    language,
                    state,
                    server_path,
                    version,
                    error,
                });
            }
            CodeEvent::CodegraphChanged { .. } => {
                let _ = self.updates.graph.send(event);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// What the host asks
// ---------------------------------------------------------------------------

/// The code service, wherever it runs.
pub struct Code {
    pub service: Arc<dyn CodeService>,
    files: Arc<CodeFiles>,
    /// A service that starts again is told these first.
    lsp: Arc<RwLock<LspSettings>>,
    /// Of a process that starts when it is needed.
    process: Option<watch::Receiver<ServiceStatus>>,
}

impl Code {
    pub fn new(
        service: Arc<dyn CodeService>,
        files: Arc<CodeFiles>,
        lsp: Arc<RwLock<LspSettings>>,
        process: Option<watch::Receiver<ServiceStatus>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            service,
            files,
            lsp,
            process,
        })
    }

    /// Whether the service holds anything. Telling it what has changed is no
    /// reason to start it.
    fn runs(&self) -> bool {
        self.process.as_ref().is_none_or(|status| {
            matches!(
                status.borrow().state,
                ServiceState::Starting | ServiceState::Running
            )
        })
    }

    fn at(&self, workspace: &Arc<Workspace>) -> WorkspaceRef {
        self.files.lend(workspace);
        workspace_ref(&**workspace)
    }

    /// The same for a session, whose workspace the registry may not list.
    pub(crate) fn lend(&self, workspace: &Arc<Workspace>) -> WorkspaceRef {
        self.at(workspace)
    }

    pub async fn status(
        &self,
        workspace: &Arc<Workspace>,
    ) -> Result<CodegraphStatusResult, QueryError> {
        let mut status = self.service.graph_status(self.at(workspace)).await?;
        status.trace_enabled = GLOBAL.enabled();
        Ok(status)
    }

    pub async fn map(
        &self,
        workspace: &Arc<Workspace>,
        params: CodegraphMapParams,
    ) -> Result<CodegraphMapResult, QueryError> {
        self.service.graph_map(self.at(workspace), params).await
    }

    pub async fn search(
        &self,
        workspace: &Arc<Workspace>,
        params: CodegraphSearchParams,
    ) -> Result<CodegraphSearchResult, QueryError> {
        self.service.graph_search(self.at(workspace), params).await
    }

    pub async fn inspect(
        &self,
        workspace: &Arc<Workspace>,
        params: CodegraphInspectParams,
    ) -> Result<CodegraphInspectResult, QueryError> {
        self.service
            .graph_inspect(self.at(workspace), params, traced())
            .await
    }

    pub async fn neighbors(
        &self,
        workspace: &Arc<Workspace>,
        params: CodegraphNeighborsParams,
    ) -> Result<CodegraphNeighborsResult, QueryError> {
        self.service
            .graph_neighbors(self.at(workspace), params, traced())
            .await
    }

    pub async fn flow(
        &self,
        workspace: &Arc<Workspace>,
        params: CodegraphFlowParams,
    ) -> Result<CodegraphFlowResult, QueryError> {
        self.service
            .graph_flow(self.at(workspace), params, traced())
            .await
    }

    /// The impact of the named targets; without any, of the uncommitted changes.
    pub async fn impact(
        &self,
        workspace: &Arc<Workspace>,
        params: CodegraphImpactParams,
    ) -> Result<CodegraphImpactResult, QueryError> {
        self.service.graph_impact(self.at(workspace), params).await
    }

    pub async fn refresh_semantic(
        &self,
        workspace: &Arc<Workspace>,
    ) -> Result<GraphSemanticState, QueryError> {
        self.service.graph_refresh(self.at(workspace)).await
    }

    /// One recorded trace. With a workspace, its request spans name the code
    /// that answered them; without the service they stay unnamed.
    pub async fn trace(
        &self,
        workspace: Option<&Arc<Workspace>>,
        trace_id: &str,
    ) -> Option<CodegraphTraceGetResult> {
        let (summary, spans) = GLOBAL.trace(trace_id)?;
        let mut spans: Vec<GraphTraceSpan> = spans.into_iter().map(trace_span).collect();
        if let Some(workspace) = workspace {
            let requests: Vec<&mut GraphTraceSpan> = spans
                .iter_mut()
                .filter(|span| span.category == "rpc")
                .collect();
            let methods = requests.iter().map(|span| span.name.clone()).collect();
            let handlers = self
                .service
                .graph_handlers(self.at(workspace), methods)
                .await
                .unwrap_or_default();
            for (span, handler) in requests.into_iter().zip(handlers) {
                span.node = handler;
            }
        }
        let build = match option_env!("WINDAGENT_BUILD_COMMIT") {
            Some(commit) => format!("{}+{commit}", env!("CARGO_PKG_VERSION")),
            None => env!("CARGO_PKG_VERSION").to_string(),
        };
        Some(CodegraphTraceGetResult {
            summary: trace_summary(summary),
            build,
            spans,
        })
    }

    pub async fn configure(&self, settings: LspSettings) {
        *self.lsp.write().unwrap_or_else(PoisonError::into_inner) = settings.clone();
        if self.runs() {
            // A service that fails here gets them when it starts again.
            let _ = self.service.lsp_configure(settings).await;
        }
    }

    /// Stops everything that works on the workspace.
    pub async fn close_workspace(&self, id: &WorkspaceId) {
        if self.runs() {
            let _ = self.service.close_workspace(id.clone()).await;
        }
    }

    pub async fn shutdown(&self) {
        if self.runs() {
            let _ = self.service.shutdown().await;
        }
    }

    /// Downloads a language server when none is found.
    pub async fn install(&self, language: LspLanguage) -> Result<LspInstallResult, Failure> {
        let open = self.files.registry.list();
        let open = open.iter().map(|workspace| workspace.id().clone());
        self.service
            .lsp_install(language, open.collect())
            .await
            .map_err(|error| {
                let code = match error.code {
                    InstallErrorCode::Internal => ErrorCode::Internal,
                    InstallErrorCode::NotFound => ErrorCode::NotFound,
                    InstallErrorCode::DownloadFailed => ErrorCode::DownloadFailed,
                    InstallErrorCode::HashMismatch => ErrorCode::HashMismatch,
                };
                Failure::new(code, error.message)
            })
    }

    fn open(
        &self,
        workspace: &dyn windagent_workspace_api::Workspace,
    ) -> Result<WorkspaceRef, String> {
        let workspace = workspace_ref(workspace);
        match self.files.listed(&workspace) {
            Some(_) => Ok(workspace),
            None => Err("Workspace is closed".into()),
        }
    }
}

impl windagent_agent_api::lsp::LspService for Code {
    fn request<'a>(
        &'a self,
        workspace: &'a dyn windagent_workspace_api::Workspace,
        request: windagent_agent_api::lsp::LspRequest,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let request = LspRequest {
                language: request.language,
                document: request.document,
                method: request.method.into(),
                params: request.params,
            };
            self.service
                .lsp_request(self.open(workspace)?, request)
                .await
        })
    }

    fn diagnostics<'a>(
        &'a self,
        workspace: &'a dyn windagent_workspace_api::Workspace,
        path: &'a Path,
        text: String,
    ) -> BoxFuture<'a, Result<Vec<lsp_types::Diagnostic>, String>> {
        Box::pin(async move {
            self.service
                .lsp_diagnostics(self.open(workspace)?, path.to_path_buf(), text)
                .await
        })
    }

    fn close_document<'a>(
        &'a self,
        workspace: &'a dyn windagent_workspace_api::Workspace,
        path: &'a Path,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !self.runs() {
                return;
            }
            let _ = self
                .service
                .lsp_close_document(workspace_ref(workspace), path.to_path_buf())
                .await;
        })
    }

    fn sync_existing<'a>(
        &'a self,
        workspace: &'a dyn windagent_workspace_api::Workspace,
        path: &'a Path,
        text: String,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !self.runs() {
                return;
            }
            let _ = self
                .service
                .lsp_sync(workspace_ref(workspace), path.to_path_buf(), text)
                .await;
        })
    }

    fn attach_diagnostics(&self) -> bool {
        let settings = self.lsp.read().unwrap_or_else(PoisonError::into_inner);
        settings.enabled && settings.attach_diagnostics
    }
}

/// Downloads a server when none is found. Only the user starts this: tools and
/// discovery never download anything.
pub async fn install_server(
    state: &Base,
    code: &Code,
    language: LspLanguage,
) -> Result<LspInstallResult, Failure> {
    let result = code.install(language).await?;
    let _lock = state.settings_lock.lock().await;
    let mut settings = state.settings_snapshot();
    let lsp = settings.lsp.get_or_insert_with(Default::default);
    lsp.installed
        .retain(|entry| entry.language != result.language);
    lsp.installed.push(LspInstalledEntry {
        language: result.language,
        path: result.path.clone(),
        version: result.version.clone(),
        artifacts: result.artifacts.clone(),
    });
    let mut saved = state.settings.write().map_err(|_| ErrorCode::Internal)?;
    windagent_host_base::base::settings::save_settings(&state.profile_root, &settings)
        .map_err(|_| ErrorCode::Internal)?;
    *saved = settings;
    Ok(result)
}

// ---------------------------------------------------------------------------
// Recorded traces
// ---------------------------------------------------------------------------

/// The RPC methods in the recorded traces.
pub(crate) fn traced() -> TracedMethods {
    let mut methods = BTreeSet::new();
    for summary in GLOBAL.summaries() {
        if let Some((_, spans)) = GLOBAL.trace(&summary.trace_id) {
            let requests = spans.into_iter().filter(|span| span.category == "rpc");
            methods.extend(requests.map(|span| span.name));
        }
    }
    methods.into_iter().collect()
}

#[must_use]
pub fn traces() -> Vec<GraphTraceSummary> {
    GLOBAL.summaries().into_iter().map(trace_summary).collect()
}

/// Turns the recorder on or off and answers whether it is on.
pub fn record_traces(enabled: bool) -> bool {
    GLOBAL.set_enabled(enabled);
    GLOBAL.enabled()
}

fn trace_summary(summary: TraceSummary) -> GraphTraceSummary {
    GraphTraceSummary {
        trace_id: summary.trace_id,
        name: summary.name,
        started_ms: summary.started_ms,
        duration_us: summary.duration_us,
        spans: summary.spans,
        dropped_spans: summary.dropped_spans,
        error: summary.error,
    }
}

fn trace_span(span: TraceSpan) -> GraphTraceSpan {
    GraphTraceSpan {
        span_id: span.span_id,
        parent_id: span.parent_id,
        name: span.name,
        category: span.category,
        start_us: span.start_us,
        duration_us: span.duration_us,
        error: span.error,
        node: None,
    }
}
