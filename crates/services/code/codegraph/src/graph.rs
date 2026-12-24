//! Immutable resolved graph of one snapshot.

use std::collections::HashMap;
use std::sync::Arc;

use windagent_code_api::{
    GraphBoundary, GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguageStats,
};

use crate::facts::FileFacts;

/// A file, or one symbol of it. Indexes are only valid inside one [`Graph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Node {
    pub file: u32,
    /// Index into [`FileFacts::symbols`]; `None` for the file itself (calls
    /// at module level, imports).
    pub symbol: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub from: Node,
    pub to: Node,
    pub kind: GraphEdgeKind,
    pub status: GraphEdgeStatus,
    pub basis: GraphEdgeBasis,
    pub line: u32,
    /// Index into the calls of `from.file`; `None` for imports and channels.
    pub call: Option<u32>,
}

/// How the target of one call was settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallCheck {
    /// By the type checker.
    Typed,
    /// By syntax: one target, or certainly nothing in the workspace.
    Syntax,
    /// Not settled: guessed candidates, or no edge at all.
    Open,
}

/// Files are sorted by path. An ambiguous call yields one edge per candidate
/// (at most [`crate::resolve::MAX_CANDIDATES`]), all with the same `call`.
#[derive(Debug, Default)]
pub struct Graph {
    pub files: Vec<Arc<FileFacts>>,
    pub boundaries: Vec<GraphBoundary>,
    pub edges: Vec<Edge>,
    /// Edge indexes by source / target, in call order.
    pub outgoing: HashMap<Node, Vec<u32>>,
    pub incoming: HashMap<Node, Vec<u32>>,
    /// Symbol id to node, see `windagent_protocol::v3::codegraph`.
    pub ids: HashMap<String, Node>,
    /// Node to readable id: file path for file nodes, symbol id otherwise.
    pub node_ids: HashMap<Node, String>,
    /// Trait method declaration -> methods in matching `impl Trait for X` blocks.
    pub implementations: HashMap<Node, Vec<Node>>,
    /// Impl method -> trait method declaration it implements.
    pub trait_method: HashMap<Node, Vec<Node>>,
    /// Per file, one entry per call in [`FileFacts::calls`].
    pub checks: Vec<Vec<CallCheck>>,
    pub stats: Vec<GraphLanguageStats>,
}
