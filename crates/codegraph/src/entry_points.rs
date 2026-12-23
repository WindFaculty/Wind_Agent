//! Which RPC handlers and other starting points lead to a function.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use windagent_protocol::v3::{GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphNodeRef};

use crate::facts::ChannelRole;
use crate::graph::{Graph, Node};
use crate::query::{
    QueryError, is_bodyless_trait_method, node_is_test, node_ref, resolve_target,
    single_non_test_impl,
};

#[derive(Debug, Clone, PartialEq)]
pub struct EntryPoint {
    pub node: GraphNodeRef,
    /// Channels it handles; empty when it is no RPC handler but a function
    /// that nothing else in the graph calls.
    pub channels: Vec<String>,
    /// From the function `node` calls down to the target; empty for the target
    /// itself.
    pub via: Vec<GraphNodeRef>,
    /// Of the weakest edge on the way.
    pub status: GraphEdgeStatus,
    pub basis: GraphEdgeBasis,
    /// Functions that send one of `channels`.
    pub senders: Vec<GraphNodeRef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntryPoints {
    /// Certain ones first, then the closest.
    pub handlers: Vec<EntryPoint>,
    /// Startup code, background tasks, UI roots.
    pub others: Vec<EntryPoint>,
}

#[derive(Default)]
struct Handler {
    channels: BTreeSet<String>,
    /// Functions that only register the handler; their callers do not lead to it.
    registrars: HashSet<Node>,
}

fn rpc_handlers(graph: &Graph) -> HashMap<Node, Handler> {
    let mut literals: HashMap<&str, &str> = HashMap::new();
    for fact in graph.files.iter().flat_map(|file| &file.channels) {
        if let (ChannelRole::Name, Some(symbol)) = (fact.role, &fact.symbol) {
            literals.insert(symbol, &fact.channel);
        }
    }
    let mut handlers: HashMap<Node, Handler> = HashMap::new();
    for (fi, file) in graph.files.iter().enumerate() {
        let file_index = fi as u32;
        for fact in &file.channels {
            let (ChannelRole::Handler, Some(name)) = (fact.role, fact.symbol.as_deref()) else {
                continue;
            };
            let registrar = Node {
                file: file_index,
                symbol: fact.enclosing,
            };
            let named = |node: Node| {
                node.symbol
                    .and_then(|si| graph.files[node.file as usize].symbols.get(si as usize))
                    .is_some_and(|symbol| symbol.name == name)
            };
            let node = file
                .symbols
                .iter()
                .position(|symbol| symbol.owner.is_none() && symbol.name == name)
                .map(|si| Node {
                    file: file_index,
                    symbol: Some(si as u32),
                })
                // A handler defined in another file: the registrar calls it.
                .or_else(|| {
                    let calls = graph.outgoing.get(&registrar)?;
                    calls
                        .iter()
                        .map(|&ei| &graph.edges[ei as usize])
                        .find(|edge| {
                            edge.kind == GraphEdgeKind::Call
                                && edge.status == GraphEdgeStatus::Resolved
                                && named(edge.to)
                        })
                        .map(|edge| edge.to)
                });
            let Some(node) = node else { continue };
            let handler = handlers.entry(node).or_default();
            let channel = fact.channel.as_str();
            handler
                .channels
                .insert((*literals.get(channel).unwrap_or(&channel)).to_string());
            if registrar != node {
                handler.registrars.insert(registrar);
            }
        }
    }
    handlers
}

/// How a node leads to the target.
#[derive(Clone, Copy)]
struct Step {
    toward: Option<Node>,
    distance: u32,
    status: GraphEdgeStatus,
    basis: GraphEdgeBasis,
}

impl Step {
    fn before(&self, node: Node, status: GraphEdgeStatus, basis: GraphEdgeBasis) -> Self {
        Self {
            toward: Some(node),
            distance: self.distance + 1,
            status: if self.status == GraphEdgeStatus::Ambiguous {
                self.status
            } else {
                status
            },
            basis: if self.basis == GraphEdgeBasis::Semantic {
                basis
            } else {
                self.basis
            },
        }
    }
}

/// Walks callers of `target` at any depth. Tests are left out. Certain calls
/// are followed first; a way then may hold one uncertain call at most, so that
/// guesses do not multiply.
pub fn entry_points(graph: &Graph, target: &str) -> Result<EntryPoints, QueryError> {
    let start = resolve_target(graph, target)?.nodes(graph);
    let handlers = rpc_handlers(graph);
    let mut steps: HashMap<Node, Step> = HashMap::new();
    let mut order: Vec<Node> = Vec::new();
    let mut roots: HashSet<Node> = HashSet::new();
    let mut queue: VecDeque<(Node, Step)> = start
        .iter()
        .map(|&node| {
            let step = Step {
                toward: None,
                distance: 0,
                status: GraphEdgeStatus::Resolved,
                basis: GraphEdgeBasis::Semantic,
            };
            (node, step)
        })
        .collect();
    let mut uncertain: VecDeque<(Node, Step)> = VecDeque::new();
    while let Some((node, step)) = queue.pop_front().or_else(|| uncertain.pop_front()) {
        if steps.contains_key(&node) {
            continue;
        }
        steps.insert(node, step);
        order.push(node);
        let mut called = false;
        let mut reach = |from: Node, status: GraphEdgeStatus, basis: GraphEdgeBasis| {
            called = true;
            match (status, step.status) {
                (GraphEdgeStatus::Resolved, GraphEdgeStatus::Resolved) => {
                    queue.push_back((from, step.before(node, status, basis)));
                }
                (GraphEdgeStatus::Ambiguous, GraphEdgeStatus::Ambiguous) => {}
                _ => uncertain.push_back((from, step.before(node, status, basis))),
            }
        };
        for &ei in graph.incoming.get(&node).map_or(&[][..], Vec::as_slice) {
            let edge = &graph.edges[ei as usize];
            let followed = matches!(edge.kind, GraphEdgeKind::Call | GraphEdgeKind::Render)
                && !node_is_test(graph, edge.from)
                && !handlers
                    .get(&node)
                    .is_some_and(|handler| handler.registrars.contains(&edge.from));
            if followed {
                reach(edge.from, edge.status, edge.basis);
            }
        }
        for &trait_node in graph.trait_method.get(&node).map_or(&[][..], Vec::as_slice) {
            if !is_bodyless_trait_method(graph, trait_node) {
                continue;
            }
            // A call through the trait may reach another implementation.
            let status = if single_non_test_impl(graph, trait_node) == Some(node) {
                GraphEdgeStatus::Resolved
            } else {
                GraphEdgeStatus::Ambiguous
            };
            reach(trait_node, status, step.basis);
        }
        if !called && step.toward.is_some() {
            roots.insert(node);
        }
    }

    order.sort_by_key(|node| {
        let step = &steps[node];
        (
            step.status == GraphEdgeStatus::Ambiguous,
            step.distance,
            *node,
        )
    });
    let entry = |node: Node, channels: Vec<String>| {
        let step = steps[&node];
        let mut via = Vec::new();
        let mut next = step.toward;
        while let Some(current) = next {
            via.push(node_ref(graph, current));
            next = steps[&current].toward;
        }
        let mut senders: Vec<Node> = graph
            .incoming
            .get(&node)
            .into_iter()
            .flatten()
            .map(|&ei| &graph.edges[ei as usize])
            .filter(|edge| edge.kind == GraphEdgeKind::Rpc && !node_is_test(graph, edge.from))
            .map(|edge| edge.from)
            .collect();
        senders.sort();
        senders.dedup();
        EntryPoint {
            node: node_ref(graph, node),
            channels,
            via,
            status: step.status,
            basis: step.basis,
            senders: senders
                .into_iter()
                .map(|sender| node_ref(graph, sender))
                .collect(),
        }
    };
    let mut found = EntryPoints {
        handlers: Vec::new(),
        others: Vec::new(),
    };
    for node in order {
        if let Some(handler) = handlers.get(&node) {
            let channels = handler.channels.iter().cloned().collect();
            found.handlers.push(entry(node, channels));
        } else if roots.contains(&node) {
            found.others.push(entry(node, Vec::new()));
        }
    }
    Ok(found)
}
