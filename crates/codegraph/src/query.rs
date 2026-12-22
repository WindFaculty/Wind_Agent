//! Bounded queries over a [`Graph`], returning protocol types.
//!
//! Every function is pure: it reads facts, never the disk. `snapshot` is only
//! copied into the result.

use std::collections::HashSet;

use windagent_protocol::v3::{
    CodegraphFlowParams, CodegraphFlowResult, CodegraphImpactParams, CodegraphImpactResult,
    CodegraphInspectParams, CodegraphInspectResult, CodegraphMapParams, CodegraphMapResult,
    CodegraphNeighborsParams, CodegraphNeighborsResult, CodegraphSearchParams,
    CodegraphSearchResult, SafeU64,
};

use crate::graph::{Graph, Node};

/// `(caller, callee)` pairs seen in runtime traces of this snapshot.
pub type Observed = HashSet<(Node, Node)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    /// No such file or symbol, or a short name that fits several. At most
    /// five ids that the caller probably meant.
    UnknownTarget {
        target: String,
        suggestions: Vec<String>,
    },
    InvalidParams(String),
}

/// Whole graph folded to file level; under 900 KB once serialized.
pub fn map(
    _graph: &Graph,
    _snapshot: SafeU64,
    _params: &CodegraphMapParams,
) -> Result<CodegraphMapResult, QueryError> {
    todo!("CG3")
}

pub fn search(
    _graph: &Graph,
    _snapshot: SafeU64,
    _params: &CodegraphSearchParams,
) -> Result<CodegraphSearchResult, QueryError> {
    todo!("CG3")
}

pub fn inspect(
    _graph: &Graph,
    _snapshot: SafeU64,
    _params: &CodegraphInspectParams,
    _observed: &Observed,
) -> Result<CodegraphInspectResult, QueryError> {
    todo!("CG3")
}

pub fn neighbors(
    _graph: &Graph,
    _snapshot: SafeU64,
    _params: &CodegraphNeighborsParams,
    _observed: &Observed,
) -> Result<CodegraphNeighborsResult, QueryError> {
    todo!("CG3")
}

pub fn flow(
    _graph: &Graph,
    _snapshot: SafeU64,
    _params: &CodegraphFlowParams,
    _observed: &Observed,
) -> Result<CodegraphFlowResult, QueryError> {
    todo!("CG3")
}

/// The host replaces empty `targets` with the changed files it knows; an
/// empty list here gives an empty result.
pub fn impact(
    _graph: &Graph,
    _snapshot: SafeU64,
    _params: &CodegraphImpactParams,
) -> Result<CodegraphImpactResult, QueryError> {
    todo!("CG3")
}
