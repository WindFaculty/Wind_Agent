//! Immutable resolved graph of one snapshot.

use std::collections::HashMap;
use std::sync::Arc;

use windagent_protocol::v3::{
    GraphBoundary, GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguage,
    GraphLanguageStats, GraphSymbolKind,
};

use crate::facts::FileFacts;
use crate::resolve::module::Paths;
use crate::resolve::project::ProjectIndex;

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
