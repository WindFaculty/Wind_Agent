//! Tool-facing request/answer types shared by the agent tool and the code service.
//!
//! The host connects the agent tool; the code service only handles these values.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{
    CodegraphFlowParams, CodegraphFlowResult, CodegraphImpactParams, CodegraphImpactResult,
    CodegraphInspectParams, CodegraphInspectResult, CodegraphNeighborsParams,
    CodegraphNeighborsResult, CodegraphSearchParams, CodegraphSearchResult, GraphEdgeBasis,
    GraphEdgeStatus, GraphNodeRef,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeGraphAnswer {
    pub reply: CodeGraphReply,
    /// Type information lags behind the sources.
    pub semantic_stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeGraphError {
    /// No index (yet): the message says why.
    Unavailable(String),
    UnknownTarget {
        target: String,
        suggestions: Vec<String>,
    },
    Invalid(String),
}
