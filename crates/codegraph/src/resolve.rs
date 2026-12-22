//! Turns facts into edges.

mod calls;
mod module;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use windagent_protocol::v3::{
    GraphBoundary, GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguage,
    GraphLanguageStats, SafeU64,
};

use crate::facts::{Callee, ChannelRole, FileFacts};
use crate::graph::{Edge, Graph, Node};
use crate::semantic::SemanticIndex;

use calls::{Outcome, Resolver, SemanticHit};

/// An ambiguous call with more candidates than this is only counted.
pub const MAX_CANDIDATES: usize = 5;

/// Builds the graph. `semantic` wins over syntax for every file whose
/// `content_hash` it still matches.
#[must_use]
pub fn build(mut files: Vec<Arc<FileFacts>>, semantic: Option<&SemanticIndex>) -> Graph {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let boundaries = boundaries(&files);
    let paths: module::Paths = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.clone(), i as u32))
        .collect();
    let (ids, node_ids) = build_ids(&files);
    let (implementations, trait_method) = crate::graph::build_trait_links(&files);

    let mut edges: Vec<Edge> = Vec::new();
    let mut outgoing: HashMap<Node, Vec<u32>> = HashMap::new();
    let mut incoming: HashMap<Node, Vec<u32>> = HashMap::new();
    let mut stats: BTreeMap<GraphLanguage, LangAcc> = BTreeMap::new();

    {
        let resolver = Resolver::new(&files, paths);
        let channels = collect_channels(&files, &resolver);
        for (fi, file) in files.iter().enumerate() {
            let fidx = fi as u32;
            let acc = stats.entry(file.language).or_default();
            acc.files += 1;
            acc.symbols += file.symbols.len() as u64;
            acc.calls += file.calls.len() as u64;

            let mut results: Vec<Option<Node>> = vec![None; file.calls.len()];
            for ci in 0..file.calls.len() {
                let call = &file.calls[ci];
                let outcome = if call.shadowed {
                    Outcome::Counted
                } else {
                    match semantic.and_then(|s| resolver.semantic_target(fidx, call, s)) {
                        Some(SemanticHit::Resolved(node)) => Outcome::Resolved {
                            node,
                            basis: GraphEdgeBasis::Semantic,
                        },
                        Some(SemanticHit::External) => Outcome::External,
                        Some(SemanticHit::Unknown) | None => {
                            resolver.resolve_syntax(fidx, ci, &results)
                        }
                    }
                };
                let kind = match call.callee {
                    Callee::Jsx => GraphEdgeKind::Render,
                    _ => GraphEdgeKind::Call,
                };
                let line = call.line;
                let enclosing = call
                    .enclosing
                    .filter(|&i| (i as usize) < file.symbols.len());
                let from = Node {
                    file: fidx,
                    symbol: enclosing,
                };
                match outcome {
                    Outcome::Resolved { node, basis } => {
                        acc.resolved += 1;
                        results[ci] = Some(node);
                        push_edge(
                            &mut edges,
                            &mut outgoing,
                            &mut incoming,
                            Edge {
                                from,
                                to: node,
                                kind,
                                status: GraphEdgeStatus::Resolved,
                                basis,
                                line,
                                call: Some(ci as u32),
                            },
                        );
                    }
                    Outcome::Ambiguous { nodes, basis } => {
                        acc.ambiguous += 1;
                        for node in nodes {
                            push_edge(
                                &mut edges,
                                &mut outgoing,
                                &mut incoming,
                                Edge {
                                    from,
                                    to: node,
                                    kind,
                                    status: GraphEdgeStatus::Ambiguous,
                                    basis,
                                    line,
                                    call: Some(ci as u32),
                                },
                            );
                        }
                    }
                    Outcome::Counted => acc.ambiguous += 1,
                    Outcome::External => acc.external += 1,
                }
            }

            let mut seen_imports: HashSet<(u32, u32)> = HashSet::new();
            for (ii, import) in file.imports.iter().enumerate() {
                let Some((target, _)) = resolver.module_file_import(fidx, ii) else {
                    continue;
                };
                if target == fidx || !seen_imports.insert((target, import.line)) {
                    continue;
                }
                push_edge(
                    &mut edges,
                    &mut outgoing,
                    &mut incoming,
                    Edge {
                        from: Node {
                            file: fidx,
                            symbol: None,
                        },
                        to: Node {
                            file: target,
                            symbol: None,
                        },
                        kind: GraphEdgeKind::Import,
                        status: GraphEdgeStatus::Resolved,
                        basis: GraphEdgeBasis::Import,
                        line: import.line,
                        call: None,
                    },
                );
            }

            channels.emit_rpc_for(fidx, &mut |from, to, line, kind| {
                push_edge(
                    &mut edges,
                    &mut outgoing,
                    &mut incoming,
                    Edge {
                        from,
                        to,
                        kind,
                        status: GraphEdgeStatus::Resolved,
                        basis: GraphEdgeBasis::RpcName,
                        line,
                        call: None,
                    },
                );
            });
        }
    }

    let stats = stats
        .into_iter()
        .map(|(language, acc)| GraphLanguageStats {
            language,
            files: SafeU64::saturating(acc.files),
            symbols: SafeU64::saturating(acc.symbols),
            calls: SafeU64::saturating(acc.calls),
            resolved: SafeU64::saturating(acc.resolved),
            ambiguous: SafeU64::saturating(acc.ambiguous),
            external: SafeU64::saturating(acc.external),
        })
        .collect();

    Graph {
        files,
        boundaries,
        edges,
        outgoing,
        incoming,
        ids,
        node_ids,
        implementations,
        trait_method,
        stats,
    }
}

#[derive(Default)]
struct LangAcc {
    files: u64,
    symbols: u64,
    calls: u64,
    resolved: u64,
    ambiguous: u64,
    external: u64,
}

fn push_edge(
    edges: &mut Vec<Edge>,
    outgoing: &mut HashMap<Node, Vec<u32>>,
    incoming: &mut HashMap<Node, Vec<u32>>,
    edge: Edge,
) {
    let index = edges.len() as u32;
    outgoing.entry(edge.from).or_default().push(index);
    incoming.entry(edge.to).or_default().push(index);
    edges.push(edge);
}

fn build_ids(files: &[Arc<FileFacts>]) -> (HashMap<String, Node>, HashMap<Node, String>) {
    let mut ids = HashMap::new();
    let mut node_ids = HashMap::new();
    for (fi, file) in files.iter().enumerate() {
        let fidx = fi as u32;
        node_ids.insert(
            Node {
                file: fidx,
                symbol: None,
            },
            file.path.clone(),
        );
        let mut counts: HashMap<String, u32> = HashMap::new();
        for (si, sym) in file.symbols.iter().enumerate() {
            let base = match &sym.owner {
                Some(owner) => format!("{}#{owner}.{}", file.path, sym.name),
                None => format!("{}#{}", file.path, sym.name),
            };
            let count = counts.entry(base.clone()).or_insert(0);
            *count += 1;
            let id = if *count == 1 {
                base
            } else {
                format!("{base}~{}", *count)
            };
            let node = Node {
                file: fidx,
                symbol: Some(si as u32),
            };
            ids.insert(id.clone(), node);
            node_ids.insert(node, id);
        }
    }
    (ids, node_ids)
}

fn has_segment(path: &str, wanted: &str) -> bool {
    path.split('/').any(|s| s == wanted)
}

fn under_prefix(path: &str, prefix: &str) -> bool {
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn root_key(path: &str) -> &str {
    path.split_once('/').map(|(root, _)| root).unwrap_or("")
}

fn boundaries(files: &[Arc<FileFacts>]) -> Vec<GraphBoundary> {
    let tsx_roots: HashSet<&str> = files
        .iter()
        .filter(|f| f.path.ends_with(".tsx"))
        .map(|f| root_key(&f.path))
        .collect();
    files
        .iter()
        .map(|file| boundary_of(file, &tsx_roots))
        .collect()
}

fn boundary_of(file: &FileFacts, tsx_roots: &HashSet<&str>) -> GraphBoundary {
    let path = file.path.as_str();
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if (has_segment(path, "tests") && file_name != "tests") || file_name.contains(".test.") {
        return GraphBoundary::Test;
    }
    if under_prefix(path, "apps/desktop/src/ipc")
        || has_segment(path, "src-tauri")
        || under_prefix(path, "crates/protocol")
        || under_prefix(path, "crates/runtime-host/src/rpc")
    {
        return GraphBoundary::Ipc;
    }
    if has_segment(path, "generated") && file_name != "generated" {
        return GraphBoundary::Shared;
    }
    if under_prefix(path, "apps/desktop/src") {
        return GraphBoundary::Ui;
    }
    if matches!(root_key(path), "tools" | "scripts" | "spikes") {
        return GraphBoundary::Tooling;
    }
    match file.language {
        GraphLanguage::Typescript | GraphLanguage::Tsx => {
            if path.ends_with(".tsx") || tsx_roots.contains(root_key(path)) {
                GraphBoundary::Ui
            } else {
                GraphBoundary::Backend
            }
        }
        _ => GraphBoundary::Backend,
    }
}

/// Channel facts grouped for matching requests to handlers.
struct Channels {
    names: Vec<(String, Option<String>, Node)>,
    handlers: Vec<(String, Option<String>, Node)>,
    /// Per source file, in fact order: channel, source node, line.
    requests: Vec<(u32, String, Node, u32)>,
    emits: Vec<(String, Node, u32)>,
    subscribes: Vec<(String, Node)>,
}

fn collect_channels(files: &[Arc<FileFacts>], resolver: &Resolver<'_>) -> Channels {
    let mut channels = Channels {
        names: Vec::new(),
        handlers: Vec::new(),
        requests: Vec::new(),
        emits: Vec::new(),
        subscribes: Vec::new(),
    };
    for (fi, file) in files.iter().enumerate() {
        let fidx = fi as u32;
        let enclosing_node = |enclosing: Option<u32>| -> Option<Node> {
            enclosing
                .filter(|&i| (i as usize) < file.symbols.len())
                .map(|i| Node {
                    file: fidx,
                    symbol: Some(i),
                })
        };
        let node_of = |enclosing: Option<u32>, name: Option<&str>| -> Node {
            let symbol_node = name.and_then(|name| resolver.resolve_channel_symbol(fidx, name));
            symbol_node
                .or_else(|| enclosing_node(enclosing))
                .unwrap_or(Node {
                    file: fidx,
                    symbol: None,
                })
        };
        for fact in &file.channels {
            match fact.role {
                ChannelRole::Name => {
                    let node = node_of(fact.enclosing, fact.symbol.as_deref());
                    channels
                        .names
                        .push((fact.channel.clone(), fact.symbol.clone(), node));
                }
                ChannelRole::Handler => {
                    let node = node_of(fact.enclosing, fact.symbol.as_deref());
                    channels
                        .handlers
                        .push((fact.channel.clone(), fact.symbol.clone(), node));
                }
                ChannelRole::Request => {
                    let node = node_of(fact.enclosing, None);
                    channels
                        .requests
                        .push((fidx, fact.channel.clone(), node, fact.line));
                }
                ChannelRole::Emit => {
                    let node = node_of(fact.enclosing, None);
                    channels.emits.push((fact.channel.clone(), node, fact.line));
                }
                ChannelRole::Subscribe => {
                    let node = node_of(fact.enclosing, None);
                    channels.subscribes.push((fact.channel.clone(), node));
                }
            }
        }
    }
    channels
}

impl Channels {
    /// RPC edges sourced in `file` plus emit/subscribe links touching it,
    /// in a stable order.
    fn emit_rpc_for(&self, file: u32, push: &mut impl FnMut(Node, Node, u32, GraphEdgeKind)) {
        for (source_file, channel, from, line) in &self.requests {
            if *source_file != file {
                continue;
            }
            let mut keys: HashSet<&str> = HashSet::new();
            keys.insert(channel.as_str());
            let mut name_nodes: Vec<Node> = Vec::new();
            for (literal, symbol, node) in &self.names {
                let matches = literal == channel || symbol.as_deref() == Some(channel.as_str());
                if matches {
                    keys.insert(literal.as_str());
                    if let Some(symbol) = symbol {
                        keys.insert(symbol.as_str());
                    }
                    name_nodes.push(*node);
                }
            }
            let mut targets: Vec<Node> = Vec::new();
            for (handler_channel, symbol, node) in &self.handlers {
                let matches = keys.contains(handler_channel.as_str())
                    || symbol.as_deref().is_some_and(|s| keys.contains(s));
                if matches {
                    targets.push(*node);
                }
            }
            if targets.is_empty() {
                targets = name_nodes;
            }
            targets.sort();
            targets.dedup();
            for to in targets {
                push(*from, to, *line, GraphEdgeKind::Rpc);
            }
        }
        for (channel, from, line) in &self.emits {
            if from.file != file {
                continue;
            }
            let mut targets: Vec<Node> = Vec::new();
            for (sub_channel, to) in &self.subscribes {
                let matches = sub_channel == channel
                    || self.names.iter().any(|(literal, symbol, _)| {
                        (literal == channel || symbol.as_deref() == Some(channel.as_str()))
                            && (literal == sub_channel
                                || symbol.as_deref() == Some(sub_channel.as_str()))
                    });
                if matches {
                    targets.push(*to);
                }
            }
            targets.sort();
            targets.dedup();
            for to in targets {
                push(*from, to, *line, GraphEdgeKind::Emit);
            }
        }
    }
}
