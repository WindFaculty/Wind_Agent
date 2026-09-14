//! P17.5 graph queries over an immutable [`IndexSnapshot`]. Every query
//! returns deterministic order; unresolved names stay unresolved instead of
//! guessing.

mod port;

use crate::domain::{Edge, FileRecord, NodeRef, RelationKind, SymbolId, SymbolRecord};
use crate::graph::{Neighbor, RelationGraph};
use crate::ranking;
use crate::snapshot::IndexSnapshot;
use std::collections::BTreeSet;

pub use port::{CodeIntelligencePort, IndexReport};

/// Edge kinds followed by path/neighbor traversal by default.
const TRAVERSAL_KINDS: &[RelationKind] = &[
    RelationKind::Contains,
    RelationKind::Imports,
    RelationKind::Implements,
    RelationKind::References,
    RelationKind::Calls,
    RelationKind::TestedBy,
    RelationKind::DependsOn,
];

/// One immutable index plus its derived adjacency.
#[derive(Debug, Clone, Default)]
pub struct CodeIndex {
    snapshot: IndexSnapshot,
    graph: RelationGraph,
}

impl CodeIndex {
    pub fn new(snapshot: IndexSnapshot) -> Self {
        let graph = RelationGraph::build(snapshot.edges());
        Self { snapshot, graph }
    }

    pub fn snapshot(&self) -> &IndexSnapshot {
        &self.snapshot
    }

    /// Ranked symbol definitions for a name or qualified-name query.
    pub fn definition(&self, query: &str) -> Vec<&SymbolRecord> {
        ranking::rank(self.snapshot.symbols(), query)
    }

    /// Nodes that reference `node` (incoming `references` edges).
    pub fn references(&self, node: &NodeRef) -> Vec<NodeRef> {
        let mut result = BTreeSet::new();
        for index in self.graph.incoming(node) {
            let edge = &self.snapshot.edges()[*index];
            if edge.kind() == RelationKind::References {
                result.insert(edge.from().clone());
            }
        }
        result.into_iter().collect()
    }

    /// Symbols that call `symbol` (incoming `calls` edges).
    pub fn callers(&self, symbol: &SymbolId) -> Vec<&SymbolRecord> {
        let node = NodeRef::symbol(symbol.clone());
        self.sorted_symbols(
            self.graph
                .incoming(&node)
                .iter()
                .map(|index| &self.snapshot.edges()[*index])
                .filter(|edge| edge.kind() == RelationKind::Calls)
                .filter_map(|edge| edge.from().as_symbol())
                .filter_map(|id| self.snapshot.symbol(id)),
        )
    }

    /// Symbols that `symbol` calls (outgoing `calls` edges).
    pub fn callees(&self, symbol: &SymbolId) -> Vec<&SymbolRecord> {
        let node = NodeRef::symbol(symbol.clone());
        self.sorted_symbols(
            self.graph
                .outgoing(&node)
                .iter()
                .map(|index| &self.snapshot.edges()[*index])
                .filter(|edge| edge.kind() == RelationKind::Calls)
                .filter_map(|edge| edge.to().as_symbol())
                .filter_map(|id| self.snapshot.symbol(id)),
        )
    }

    /// Targets one file imports (outgoing `imports` edges).
    pub fn imports(&self, path: &str) -> Vec<NodeRef> {
        let node = NodeRef::file(path);
        let mut result = BTreeSet::new();
        for index in self.graph.outgoing(&node) {
            let edge = &self.snapshot.edges()[*index];
            if edge.kind() == RelationKind::Imports {
                result.insert(edge.to().clone());
            }
        }
        result.into_iter().collect()
    }

    /// Files that import `path` (incoming `imports` edges).
    pub fn dependents(&self, path: &str) -> Vec<&FileRecord> {
        let node = NodeRef::file(path);
        let mut files: Vec<&FileRecord> = self
            .graph
            .incoming(&node)
            .iter()
            .map(|index| &self.snapshot.edges()[*index])
            .filter(|edge| edge.kind() == RelationKind::Imports)
            .filter_map(|edge| edge.from().as_file())
            .filter_map(|from| self.snapshot.file(from))
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files.dedup_by(|a, b| a.path == b.path);
        files
    }

    /// Tests that cover `node` (outgoing `tested_by` edges).
    pub fn tests_for(&self, node: &NodeRef) -> Vec<&SymbolRecord> {
        self.sorted_symbols(
            self.graph
                .outgoing(node)
                .iter()
                .map(|index| &self.snapshot.edges()[*index])
                .filter(|edge| edge.kind() == RelationKind::TestedBy)
                .filter_map(|edge| edge.to().as_symbol())
                .filter_map(|id| self.snapshot.symbol(id)),
        )
    }

    /// Deterministic shortest dependency path between two nodes.
    pub fn dependency_path(
        &self,
        from: &NodeRef,
        to: &NodeRef,
        max_depth: u32,
    ) -> Option<Vec<NodeRef>> {
        self.graph
            .shortest_path(self.snapshot.edges(), from, to, max_depth, TRAVERSAL_KINDS)
    }

    /// Nodes reachable from `node` within `depth` hops.
    pub fn neighbors(&self, node: &NodeRef, depth: u32) -> Vec<Neighbor> {
        self.graph
            .bfs(self.snapshot.edges(), node, depth, TRAVERSAL_KINDS)
    }

    /// Edges matching a kind, in canonical order.
    pub fn edges_of_kind(&self, kind: RelationKind) -> Vec<&Edge> {
        self.snapshot
            .edges()
            .iter()
            .filter(|edge| edge.kind() == kind)
            .collect()
    }

    fn sorted_symbols<'a>(
        &'a self,
        symbols: impl IntoIterator<Item = &'a SymbolRecord>,
    ) -> Vec<&'a SymbolRecord> {
        let mut symbols: Vec<&SymbolRecord> = symbols.into_iter().collect();
        symbols.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line_range.start.cmp(&b.line_range.start))
                .then_with(|| a.symbol_id.cmp(&b.symbol_id))
        });
        symbols.dedup_by(|a, b| a.symbol_id == b.symbol_id);
        symbols
    }
}
