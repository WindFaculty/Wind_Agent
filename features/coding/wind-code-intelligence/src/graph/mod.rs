//! Relation graph traversal (P17.5). The graph stores adjacency indices into
//! the snapshot's canonical edge list, so traversal order is deterministic.
//! There is deliberately no semantic embedding here.

use crate::domain::{Edge, NodeRef, RelationKind};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// One node reached during a traversal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor {
    pub node: NodeRef,
    pub depth: u32,
    pub via: RelationKind,
}

/// Adjacency index over one canonical edge list.
#[derive(Debug, Clone, Default)]
pub struct RelationGraph {
    outgoing: BTreeMap<NodeRef, Vec<usize>>,
    incoming: BTreeMap<NodeRef, Vec<usize>>,
}

impl RelationGraph {
    pub fn build(edges: &[Edge]) -> Self {
        let mut graph = Self::default();
        for (index, edge) in edges.iter().enumerate() {
            graph
                .outgoing
                .entry(edge.from().clone())
                .or_default()
                .push(index);
            graph
                .incoming
                .entry(edge.to().clone())
                .or_default()
                .push(index);
        }
        graph
    }

    pub fn outgoing(&self, node: &NodeRef) -> &[usize] {
        self.outgoing.get(node).map_or(&[], Vec::as_slice)
    }

    pub fn incoming(&self, node: &NodeRef) -> &[usize] {
        self.incoming.get(node).map_or(&[], Vec::as_slice)
    }

    /// Every node that appears in at least one edge, in canonical order.
    pub fn nodes(&self) -> impl Iterator<Item = &NodeRef> {
        self.outgoing.keys().chain(self.incoming.keys())
    }

    /// Breadth-first traversal out of `from` up to `depth` hops. Only edges
    /// whose kind is in `kinds` are followed. Discovery order is deterministic:
    /// canonical edge order, then BFS level.
    pub fn bfs(
        &self,
        edges: &[Edge],
        from: &NodeRef,
        depth: u32,
        kinds: &[RelationKind],
    ) -> Vec<Neighbor> {
        let mut visited: BTreeSet<NodeRef> = BTreeSet::new();
        visited.insert(from.clone());
        let mut queue: VecDeque<(NodeRef, u32)> = VecDeque::new();
        queue.push_back((from.clone(), 0));
        let mut result = Vec::new();

        while let Some((node, level)) = queue.pop_front() {
            if level >= depth {
                continue;
            }
            for index in self.outgoing(&node) {
                let edge = &edges[*index];
                if !kinds.contains(&edge.kind()) {
                    continue;
                }
                let target = edge.to().clone();
                if visited.insert(target.clone()) {
                    result.push(Neighbor {
                        node: target.clone(),
                        depth: level + 1,
                        via: edge.kind(),
                    });
                    queue.push_back((target, level + 1));
                }
            }
        }
        result
    }

    /// Deterministic shortest path from `from` to `to` over the allowed edge
    /// kinds. Returns `from..to` inclusive, or `None` when unreachable within
    /// `max_depth` hops.
    pub fn shortest_path(
        &self,
        edges: &[Edge],
        from: &NodeRef,
        to: &NodeRef,
        max_depth: u32,
        kinds: &[RelationKind],
    ) -> Option<Vec<NodeRef>> {
        if from == to {
            return Some(vec![from.clone()]);
        }
        let mut visited: BTreeSet<NodeRef> = BTreeSet::new();
        visited.insert(from.clone());
        let mut parents: BTreeMap<NodeRef, NodeRef> = BTreeMap::new();
        let mut queue: VecDeque<(NodeRef, u32)> = VecDeque::new();
        queue.push_back((from.clone(), 0));

        while let Some((node, level)) = queue.pop_front() {
            if level >= max_depth {
                continue;
            }
            for index in self.outgoing(&node) {
                let edge = &edges[*index];
                if !kinds.contains(&edge.kind()) {
                    continue;
                }
                let target = edge.to().clone();
                if !visited.insert(target.clone()) {
                    continue;
                }
                parents.insert(target.clone(), node.clone());
                if &target == to {
                    return Some(reconstruct(from, to, &parents));
                }
                queue.push_back((target, level + 1));
            }
        }
        None
    }
}

fn reconstruct(from: &NodeRef, to: &NodeRef, parents: &BTreeMap<NodeRef, NodeRef>) -> Vec<NodeRef> {
    let mut path = vec![to.clone()];
    let mut cursor = to;
    while cursor != from {
        let Some(parent) = parents.get(cursor) else {
            break;
        };
        path.push(parent.clone());
        cursor = parent;
    }
    path.reverse();
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{RelationKind, SymbolId, SymbolKind};

    fn symbol(name: &str) -> NodeRef {
        NodeRef::symbol(SymbolId::derive("a.rs", name, SymbolKind::Function))
    }

    fn edges() -> Vec<Edge> {
        let mut edges = vec![
            Edge::new(symbol("a"), RelationKind::Calls, symbol("b")),
            Edge::new(symbol("b"), RelationKind::Calls, symbol("c")),
            Edge::new(symbol("a"), RelationKind::References, symbol("d")),
        ];
        edges.sort_by_key(Edge::sort_key);
        edges
    }

    #[test]
    fn bfs_respects_depth_and_kinds() {
        let edges = edges();
        let graph = RelationGraph::build(&edges);
        let all = graph.bfs(&edges, &symbol("a"), 3, &RelationKind::ALL);
        assert_eq!(all.len(), 3, "b, c, d reachable");
        assert_eq!(
            all.iter().map(|n| n.depth).collect::<Vec<_>>(),
            vec![1, 1, 2],
            "references rank before calls in canonical edge order"
        );
        assert_eq!(all[0].node, symbol("d"));
        assert_eq!(all[1].node, symbol("b"));

        let calls_only = graph.bfs(&edges, &symbol("a"), 3, &[RelationKind::Calls]);
        assert_eq!(calls_only.len(), 2, "only b then c");
        assert_eq!(calls_only[0].node, symbol("b"));
        assert_eq!(calls_only[1].node, symbol("c"));
        assert_eq!(calls_only[1].depth, 2);

        assert!(graph
            .bfs(&edges, &symbol("a"), 1, &[RelationKind::Calls])
            .iter()
            .all(|neighbor| neighbor.depth == 1));
    }

    #[test]
    fn shortest_path_is_deterministic() {
        let edges = edges();
        let graph = RelationGraph::build(&edges);
        let path = graph
            .shortest_path(
                &edges,
                &symbol("a"),
                &symbol("c"),
                4,
                &[RelationKind::Calls],
            )
            .expect("a -> b -> c");
        assert_eq!(path, vec![symbol("a"), symbol("b"), symbol("c")]);
        assert!(graph
            .shortest_path(
                &edges,
                &symbol("a"),
                &symbol("c"),
                1,
                &[RelationKind::Calls],
            )
            .is_none());
    }
}
