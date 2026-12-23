//! Agent-side interface to the host-owned code graph index (DOC-AUTO-006).
//!
//! The host implements it over its index service; this crate only sees protocol
//! types.

use std::collections::HashSet;

use futures_util::future::BoxFuture;
use windagent_protocol::v3::{
    CodegraphFlowParams, CodegraphFlowResult, CodegraphImpactParams, CodegraphImpactResult,
    CodegraphInspectParams, CodegraphInspectResult, CodegraphNeighborsParams,
    CodegraphNeighborsResult, CodegraphSearchParams, CodegraphSearchResult, GraphEdgeBasis,
    GraphEdgeStatus, GraphNodeRef,
};
use windagent_workspace::registry::Workspace;

/// Overrides `settings.code_graph.agent_tool`, for A/B/C measurements.
pub const CODE_GRAPH_ENV: &str = "WINDAGENT_CODE_GRAPH";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CodeGraphToolMode {
    #[default]
    Off,
    Tool,
    /// `search` additionally lets the decision model rank a long result.
    Decide,
}

impl CodeGraphToolMode {
    /// `env` is the value of [`CODE_GRAPH_ENV`]; unknown values are ignored.
    #[must_use]
    pub fn resolve(env: Option<&str>, setting: bool) -> Self {
        match env.map(str::trim) {
            Some("off") => Self::Off,
            Some("tool") => Self::Tool,
            Some("decide") => Self::Decide,
            _ if setting => Self::Tool,
            _ => Self::Off,
        }
    }

    #[must_use]
    pub fn from_env(setting: bool) -> Self {
        Self::resolve(std::env::var(CODE_GRAPH_ENV).ok().as_deref(), setting)
    }
}

pub enum CodeGraphRequest {
    Search(CodegraphSearchParams),
    Inspect(CodegraphInspectParams),
    Neighbors {
        params: CodegraphNeighborsParams,
        /// Also edges to and from tests.
        tests: bool,
    },
    Flow(CodegraphFlowParams),
    Impact(CodegraphImpactParams),
    /// The RPC handlers and other starting points that lead to this id.
    EntryPoints(String),
}

/// One function from which calls lead to the target.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryPoint {
    pub node: GraphNodeRef,
    /// RPC channels it handles; empty when it is no RPC handler but nothing in
    /// the graph calls it.
    pub channels: Vec<String>,
    /// From the function `node` calls down to the target.
    pub via: Vec<GraphNodeRef>,
    /// Of the weakest edge on the way.
    pub status: GraphEdgeStatus,
    pub basis: GraphEdgeBasis,
    /// Functions that send one of `channels`.
    pub senders: Vec<GraphNodeRef>,
}

/// How every call written with one function's name was settled, tests included.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NamedCalls {
    pub name: String,
    /// By the type checker.
    pub typed: u64,
    pub syntax: u64,
    /// `(path, line)` of the calls nobody could settle.
    pub open: Vec<(String, u32)>,
    /// The trait methods the function implements, or its implementations:
    /// they have callers of their own.
    pub related: Vec<GraphNodeRef>,
}

/// The result matching the request variant.
pub enum CodeGraphReply {
    Search(CodegraphSearchResult),
    Inspect(Box<CodegraphInspectResult>),
    Neighbors {
        result: CodegraphNeighborsResult,
        /// Edges left out because they touch a test.
        hidden_tests: u64,
        /// Ids (paths for whole files) of the nodes in `result` that are tests.
        test_nodes: HashSet<String>,
        /// For the callers of one Rust function.
        calls: Option<NamedCalls>,
    },
    Flow(CodegraphFlowResult),
    Impact(CodegraphImpactResult),
    EntryPoints(Vec<EntryPoint>),
}

pub struct CodeGraphAnswer {
    pub reply: CodeGraphReply,
    /// Type information lags behind the sources.
    pub semantic_stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeGraphError {
    /// No index (yet): the message says why.
    Unavailable(String),
    UnknownTarget {
        target: String,
        suggestions: Vec<String>,
    },
    Invalid(String),
}

pub trait CodeGraphService: Send + Sync {
    fn query<'a>(
        &'a self,
        workspace: &'a Workspace,
        request: CodeGraphRequest,
    ) -> BoxFuture<'a, Result<CodeGraphAnswer, CodeGraphError>>;

    /// Waits until the published graph covers `paths` (workspace-relative, `/`
    /// separators) and any change already seen. `false` when it cannot.
    fn ensure_fresh<'a>(
        &'a self,
        workspace: &'a Workspace,
        paths: Vec<String>,
    ) -> BoxFuture<'a, bool>;

    /// Runs a query and reports whether the graph actually used for the answer
    /// covers `paths`. `None` when the service does not know.
    fn query_fresh<'a>(
        &'a self,
        workspace: &'a Workspace,
        request: CodeGraphRequest,
        _paths: Vec<String>,
    ) -> BoxFuture<'a, Result<(CodeGraphAnswer, Option<bool>), CodeGraphError>> {
        Box::pin(async move { Ok((self.query(workspace, request).await?, None)) })
    }
}
