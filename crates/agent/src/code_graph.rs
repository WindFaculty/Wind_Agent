//! Agent-side interface to the host-owned code graph index (DOC-AUTO-006).
//!
//! The host implements it over its index service; this crate only sees protocol
//! types.

use futures_util::future::BoxFuture;
use windagent_protocol::v3::{
    CodegraphFlowParams, CodegraphFlowResult, CodegraphImpactParams, CodegraphImpactResult,
    CodegraphInspectParams, CodegraphInspectResult, CodegraphNeighborsParams,
    CodegraphNeighborsResult, CodegraphSearchParams, CodegraphSearchResult,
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
    Neighbors(CodegraphNeighborsParams),
    Flow(CodegraphFlowParams),
    Impact(CodegraphImpactParams),
}

/// The result matching the request variant.
pub enum CodeGraphReply {
    Search(CodegraphSearchResult),
    Inspect(Box<CodegraphInspectResult>),
    Neighbors(CodegraphNeighborsResult),
    Flow(CodegraphFlowResult),
    Impact(CodegraphImpactResult),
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
