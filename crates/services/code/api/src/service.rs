//! The contract between the code service and its host.
//!
//! The host names the workspace in every call, so the service keeps no list of
//! open ones. What the service needs from the host is in [`HostFiles`].

use std::path::PathBuf;

use lsp_types::Diagnostic;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_service::{CallError, service};
use windagent_types::WorkspaceId;

use crate::{
    CodeGraphAnswer, CodeGraphError, CodeGraphRequest, CodegraphFlowParams, CodegraphFlowResult,
    CodegraphImpactParams, CodegraphImpactResult, CodegraphInspectParams, CodegraphInspectResult,
    CodegraphMapParams, CodegraphMapResult, CodegraphNeighborsParams, CodegraphNeighborsResult,
    CodegraphSearchParams, CodegraphSearchResult, CodegraphStatusResult, GraphNodeRef,
    GraphSemanticState, GraphState, LspInstallResult, LspLanguage, LspServerState, LspSettings,
};

/// One opening of a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceRef {
    pub id: WorkspaceId,
    pub root: PathBuf,
    pub display_root: PathBuf,
    pub name: String,
    /// Differs between two openings of the same folder, so that an index of the
    /// first is not used for the second.
    pub opening: usize,
}

/// File changes delivered to the index. Paths are relative to the workspace
/// root with `/` separators and may name secret or ignored files: the index
/// reads a file it does not know only after the host listed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceChange {
    FilesChanged {
        paths: Vec<String>,
    },
    RescanNeeded,
    /// Answers [`HostFiles::mark`]: every change reported before it has arrived.
    Mark(u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeEvent {
    LspStatus {
        workspace_id: WorkspaceId,
        language: LspLanguage,
        state: LspServerState,
        server_path: Option<String>,
        version: Option<String>,
        error: Option<String>,
    },
    CodegraphChanged {
        workspace_id: WorkspaceId,
        snapshot: u64,
        state: GraphState,
        semantic: GraphSemanticState,
        changed_files: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspRequest {
    pub language: LspLanguage,
    /// The file the request is about, with its current text.
    pub document: Option<(PathBuf, String)>,
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallErrorCode {
    Internal,
    NotFound,
    DownloadFailed,
    HashMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallError {
    pub code: InstallErrorCode,
    pub message: String,
}

impl InstallError {
    pub fn new(code: InstallErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<std::io::Error> for InstallError {
    fn from(error: std::io::Error) -> Self {
        Self::new(
            InstallErrorCode::Internal,
            format!("Cannot stage language server: {error}"),
        )
    }
}

impl From<CallError> for InstallError {
    fn from(error: CallError) -> Self {
        Self::new(InstallErrorCode::Internal, error.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryError {
    /// No such file or symbol, or a short name that fits several. At most
    /// five ids that the caller probably meant.
    UnknownTarget {
        target: String,
        suggestions: Vec<String>,
    },
    InvalidParams(String),
    /// The service is not running.
    Unavailable(String),
}

impl From<CallError> for QueryError {
    fn from(error: CallError) -> Self {
        Self::Unavailable(error.to_string())
    }
}

impl From<CallError> for CodeGraphError {
    fn from(error: CallError) -> Self {
        Self::Unavailable(error.to_string())
    }
}

/// The graph an agent session works on.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AgentGraph {
    pub workspace: WorkspaceRef,
    /// The one the UI shows. Otherwise the session works in a worktree of its
    /// own, whose changes nobody is told about.
    pub shared: bool,
}

/// RPC methods seen in recorded traces: edges they confirm are marked.
pub type TracedMethods = Vec<String>;

service! {
    /// Code graph and language servers.
    pub trait CodeService, client CodeClient, handler CodeHandler {
        calls {
            fn lsp_configure(&self, settings: LspSettings) -> Result<(), String>;
            fn lsp_request(&self, workspace: WorkspaceRef, request: LspRequest)
                -> Result<Value, String>;
            fn lsp_diagnostics(&self, workspace: WorkspaceRef, path: PathBuf, text: String)
                -> Result<Vec<Diagnostic>, String>;
            /// Tells a server that is already running; starts none.
            fn lsp_sync(&self, workspace: WorkspaceRef, path: PathBuf, text: String)
                -> Result<(), String>;
            fn lsp_close_document(&self, workspace: WorkspaceRef, path: PathBuf)
                -> Result<(), String>;
            /// Downloads a server when none is found. The state is told to
            /// `workspaces`.
            fn lsp_install(&self, language: LspLanguage, workspaces: Vec<WorkspaceId>)
                -> Result<LspInstallResult, InstallError>;

            /// Never waits for indexing.
            fn graph_status(&self, workspace: WorkspaceRef)
                -> Result<CodegraphStatusResult, QueryError>;
            fn graph_map(&self, workspace: WorkspaceRef, params: CodegraphMapParams)
                -> Result<CodegraphMapResult, QueryError>;
            fn graph_search(&self, workspace: WorkspaceRef, params: CodegraphSearchParams)
                -> Result<CodegraphSearchResult, QueryError>;
            fn graph_inspect(
                &self,
                workspace: WorkspaceRef,
                params: CodegraphInspectParams,
                traced: TracedMethods,
            ) -> Result<CodegraphInspectResult, QueryError>;
            fn graph_neighbors(
                &self,
                workspace: WorkspaceRef,
                params: CodegraphNeighborsParams,
                traced: TracedMethods,
            ) -> Result<CodegraphNeighborsResult, QueryError>;
            fn graph_flow(
                &self,
                workspace: WorkspaceRef,
                params: CodegraphFlowParams,
                traced: TracedMethods,
            ) -> Result<CodegraphFlowResult, QueryError>;
            /// The impact of the named targets; without any, of the
            /// uncommitted changes.
            fn graph_impact(&self, workspace: WorkspaceRef, params: CodegraphImpactParams)
                -> Result<CodegraphImpactResult, QueryError>;
            /// The code that answers each RPC method, when the graph names
            /// exactly one place.
            fn graph_handlers(&self, workspace: WorkspaceRef, methods: Vec<String>)
                -> Result<Vec<Option<GraphNodeRef>>, QueryError>;
            /// Starts a type check unless one cannot run; the reason is then in
            /// the message of the status.
            fn graph_refresh(&self, workspace: WorkspaceRef)
                -> Result<GraphSemanticState, QueryError>;

            /// Starts building the graph.
            fn agent_warm(&self, graph: AgentGraph) -> Result<(), CodeGraphError>;
            /// With `fresh`, also whether the graph used for the answer covers
            /// these paths.
            fn agent_ask(
                &self,
                graph: AgentGraph,
                request: CodeGraphRequest,
                traced: TracedMethods,
                fresh: Option<Vec<String>>,
            ) -> Result<(CodeGraphAnswer, Option<bool>), CodeGraphError>;
            /// Waits until the graph covers `paths`. `false` when it cannot.
            fn agent_ensure_fresh(&self, graph: AgentGraph, paths: Vec<String>)
                -> Result<bool, CodeGraphError>;

            /// Stops everything that belongs to the workspace.
            fn close_workspace(&self, id: WorkspaceId) -> Result<(), String>;
            /// Stops every language server for good.
            fn shutdown(&self) -> Result<(), String>;
        }
    }
}

service! {
    /// What the host does for the code service.
    pub trait HostFiles, client HostFilesClient, handler HostFilesHandler {
        calls {
            fn uncommitted_files(&self, workspace: WorkspaceRef) -> Result<Vec<String>, String>;
            /// Starts reporting changes, if nothing has done so yet.
            fn watch(&self, workspace: WorkspaceRef) -> Result<(), String>;
            /// Puts [`WorkspaceChange::Mark`] into the change streams of the
            /// workspace, behind every change so far. `false` without a stream.
            fn mark(&self, workspace: WorkspaceRef, mark: u64) -> Result<bool, String>;
        }
        streams {
            /// All files in parts, already filtered by the ignore and secret
            /// rules of the host.
            fn files(&self, workspace: WorkspaceRef) -> Result<Vec<String>, String>;
            /// Every change after the first item, which only says that the
            /// subscription holds. It ends when the workspace closes.
            fn changes(&self, workspace: WorkspaceRef) -> Result<WorkspaceChange, String>;
        }
        posts {
            fn event(&self, event: CodeEvent);
            /// An audit record about a process.
            fn record_process(&self, data: Value);
        }
    }
}
