//! Turns facts into edges.

mod calls;
pub(crate) mod module;
pub(crate) mod project;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use windagent_code_api::{
    GraphBoundary, GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguage,
    GraphLanguageStats, GraphSymbolKind,
};
use windagent_types::SafeU64;

use crate::facts::{Callee, ChannelRole, FileFacts};
use crate::graph::{CallCheck, Edge, Graph, Node};
use crate::semantic::SemanticIndex;

use calls::{Outcome, Resolver, SemanticHit};
use module::Paths;
use project::ProjectIndex;

/// An ambiguous call with more candidates than this is only counted.
pub const MAX_CANDIDATES: usize = 5;

/// Builds the graph without project manifests.
#[must_use]
pub fn build(files: Vec<Arc<FileFacts>>, semantic: Option<&SemanticIndex>) -> Graph {
    build_project(files, &[], semantic)
}

/// Builds the graph using project manifests. `semantic` wins over syntax for
/// every file whose `content_hash` it still matches.
#[must_use]
pub fn build_project(
    mut files: Vec<Arc<FileFacts>>,
    manifests: &[Arc<crate::project::ManifestFacts>],
    semantic: Option<&SemanticIndex>,
) -> Graph {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let paths: module::Paths = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.clone(), i as u32))
        .collect();
    let projects = project::ProjectIndex::new(&files, manifests, &paths);
    let boundaries = boundaries(&files, &projects);
    let (ids, node_ids) = build_ids(&files);
    let (implementations, trait_method) = build_trait_links(&files, &paths, &projects);

    let mut edges: Vec<Edge> = Vec::new();
    let mut outgoing: HashMap<Node, Vec<u32>> = HashMap::new();
    let mut incoming: HashMap<Node, Vec<u32>> = HashMap::new();
    let mut stats: BTreeMap<GraphLanguage, LangAcc> = BTreeMap::new();
    let mut checks: Vec<Vec<CallCheck>> = Vec::with_capacity(files.len());

    {
        let resolver = Resolver::new(&files, paths, projects);
        let channels = collect_channels(&files, &resolver);
        for (fi, file) in files.iter().enumerate() {
            let fidx = fi as u32;
            let acc = stats.entry(file.language).or_default();
            acc.files += 1;
            acc.symbols += file.symbols.len() as u64;
            acc.calls += file.calls.len() as u64;

            let mut results: Vec<Option<Node>> = vec![None; file.calls.len()];
            let mut file_checks = Vec::with_capacity(file.calls.len());
            for ci in 0..file.calls.len() {
                let call = &file.calls[ci];
                let mut check = CallCheck::Typed;
                let outcome = if call.shadowed {
                    // The name is a local value, so no function of that name.
                    check = CallCheck::Syntax;
                    Outcome::Counted
                } else {
                    match semantic.and_then(|s| resolver.semantic_target(fidx, call, s)) {
                        Some(SemanticHit::Resolved(node)) => Outcome::Resolved {
                            node,
                            basis: GraphEdgeBasis::Semantic,
                        },
                        Some(SemanticHit::External) => Outcome::External,
                        Some(SemanticHit::Unknown) | None => {
                            let outcome = resolver.resolve_syntax(fidx, ci, &results);
                            check = match outcome {
                                Outcome::Resolved { .. } | Outcome::External => CallCheck::Syntax,
                                Outcome::Ambiguous { .. } | Outcome::Counted => CallCheck::Open,
                            };
                            outcome
                        }
                    }
                };
                file_checks.push(check);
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

            checks.push(file_checks);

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
        checks,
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

fn root_key(path: &str) -> &str {
    path.split_once('/').map(|(root, _)| root).unwrap_or("")
}

fn boundaries(files: &[Arc<FileFacts>], projects: &project::ProjectIndex) -> Vec<GraphBoundary> {
    // Names something in the workspace registers or calls. Constants that only
    // look like a channel ("application/json") do not make a file IPC.
    let used: HashSet<&str> = files
        .iter()
        .flat_map(|file| &file.channels)
        .filter(|fact| matches!(fact.role, ChannelRole::Handler | ChannelRole::Request))
        .map(|fact| fact.channel.as_str())
        .collect();
    files
        .iter()
        .map(|file| boundary_of(file, projects, &used))
        .collect()
}

fn declares_ipc(file: &FileFacts, used: &HashSet<&str>) -> bool {
    file.channels.iter().any(|fact| match fact.role {
        ChannelRole::Handler => true,
        ChannelRole::Name => {
            used.contains(fact.channel.as_str())
                || fact
                    .symbol
                    .as_deref()
                    .is_some_and(|name| used.contains(name))
        }
        _ => false,
    })
}

fn is_test_path(path: &str, language: GraphLanguage) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if path.split('/').any(|s| s == "tests" || s == "__tests__") {
        return true;
    }
    if name.contains(".test.") || name.contains(".spec.") {
        return true;
    }
    // The usual body of `#[cfg(test)] mod tests;`, whose attribute sits in the
    // parent file.
    if language == GraphLanguage::Rust && name == "tests.rs" {
        return true;
    }
    language == GraphLanguage::Python
        && (name.starts_with("test_") || name.ends_with("_test.py") || name.ends_with("_test.pyi"))
}

fn boundary_of(
    file: &FileFacts,
    projects: &project::ProjectIndex,
    used: &HashSet<&str>,
) -> GraphBoundary {
    let path = file.path.as_str();
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let web = matches!(
        file.language,
        GraphLanguage::Typescript | GraphLanguage::Tsx | GraphLanguage::Javascript
    );
    if is_test_path(path, file.language) {
        return GraphBoundary::Test;
    }
    if has_segment(path, "src-tauri") || has_segment(path, "ipc") || has_segment(path, "rpc") {
        return GraphBoundary::Ipc;
    }
    if has_segment(path, "generated") && file_name != "generated" {
        return GraphBoundary::Shared;
    }
    if matches!(
        root_key(path),
        "tools" | "scripts" | "spikes" | "bench" | "benches"
    ) {
        return GraphBoundary::Tooling;
    }
    if web && projects.package_ui(path) {
        return GraphBoundary::Ui;
    }
    if declares_ipc(file, used) {
        return GraphBoundary::Ipc;
    }
    if web && (path.ends_with(".tsx") || path.ends_with(".jsx")) {
        return GraphBoundary::Ui;
    }
    GraphBoundary::Backend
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

fn choose_trait_defs(
    file: &FileFacts,
    file_index: u32,
    trait_name: &str,
    candidates: &[Node],
    files: &[Arc<FileFacts>],
    paths: &Paths,
    projects: &ProjectIndex,
) -> Vec<Node> {
    if candidates.len() == 1 {
        return candidates.to_vec();
    }
    let same_file: Vec<Node> = candidates
        .iter()
        .copied()
        .filter(|node| node.file == file_index)
        .collect();
    if !same_file.is_empty() {
        return same_file;
    }
    let caller_crate = projects.rust_crate_key(Some(file_index), &file.path);
    if let Some(caller_crate) = &caller_crate {
        let same_crate: Vec<Node> = candidates
            .iter()
            .copied()
            .filter(|node| {
                projects
                    .rust_crate_key(Some(node.file), &files[node.file as usize].path)
                    .as_ref()
                    == Some(caller_crate)
            })
            .collect();
        if !same_crate.is_empty() {
            return same_crate;
        }
    }
    let mut imported: Vec<Node> = Vec::new();
    for import in &file.imports {
        if import.local != trait_name && import.imported != trait_name {
            continue;
        }
        let Some(target) = projects.module_file(
            paths,
            Some(file_index),
            &file.path,
            GraphLanguage::Rust,
            &import.module,
        ) else {
            continue;
        };
        let target_crate = projects.rust_crate_key(Some(target), &files[target as usize].path);
        for &candidate in candidates {
            let same_file = candidate.file == target;
            let same_target_crate = target_crate.is_some()
                && projects
                    .rust_crate_key(Some(candidate.file), &files[candidate.file as usize].path)
                    == target_crate;
            if same_file || same_target_crate {
                imported.push(candidate);
            }
        }
    }
    imported.sort();
    imported.dedup();
    if !imported.is_empty() {
        return imported;
    }
    candidates.to_vec()
}

/// Links trait method declarations with methods of `impl Trait for Type`
/// blocks. Only traits defined in the workspace are linked; external traits
/// (`Display`, `Drop`, …) are ignored.
pub(crate) fn build_trait_links(
    files: &[Arc<FileFacts>],
    paths: &Paths,
    projects: &ProjectIndex,
) -> (HashMap<Node, Vec<Node>>, HashMap<Node, Vec<Node>>) {
    let mut trait_defs: HashMap<&str, Vec<Node>> = HashMap::new();
    for (fi, file) in files.iter().enumerate() {
        for (si, sym) in file.symbols.iter().enumerate() {
            if sym.kind == GraphSymbolKind::Trait && sym.owner.is_none() {
                trait_defs.entry(sym.name.as_str()).or_default().push(Node {
                    file: fi as u32,
                    symbol: Some(si as u32),
                });
            }
        }
    }
    let mut implementations: HashMap<Node, Vec<Node>> = HashMap::new();
    let mut trait_method: HashMap<Node, Vec<Node>> = HashMap::new();
    if trait_defs.is_empty() {
        return (implementations, trait_method);
    }
    for (fi, file) in files.iter().enumerate() {
        let fidx = fi as u32;
        for (si, sym) in file.symbols.iter().enumerate() {
            if sym.kind != GraphSymbolKind::Method {
                continue;
            }
            let Some(trait_name) = sym.trait_name.as_deref() else {
                continue;
            };
            let Some(candidates) = trait_defs.get(trait_name) else {
                continue;
            };
            let chosen =
                choose_trait_defs(file, fidx, trait_name, candidates, files, paths, projects);
            let impl_node = Node {
                file: fidx,
                symbol: Some(si as u32),
            };
            for trait_node in chosen {
                let trait_file = &files[trait_node.file as usize];
                let Some(trait_sym) = trait_node
                    .symbol
                    .and_then(|index| trait_file.symbols.get(index as usize))
                else {
                    continue;
                };
                for (mi, method) in trait_file.symbols.iter().enumerate() {
                    if method.kind != GraphSymbolKind::Method
                        || method.name != sym.name
                        || method.owner.as_deref() != Some(trait_name)
                    {
                        continue;
                    }
                    if method.start_line < trait_sym.start_line
                        || method.start_line > trait_sym.end_line
                    {
                        continue;
                    }
                    let trait_method_node = Node {
                        file: trait_node.file,
                        symbol: Some(mi as u32),
                    };
                    implementations
                        .entry(trait_method_node)
                        .or_default()
                        .push(impl_node);
                    trait_method
                        .entry(impl_node)
                        .or_default()
                        .push(trait_method_node);
                }
            }
        }
    }
    for list in implementations.values_mut() {
        list.sort();
        list.dedup();
    }
    for list in trait_method.values_mut() {
        list.sort();
        list.dedup();
    }
    (implementations, trait_method)
}
