//! Hand-built `FileFacts` so resolution tests do not depend on extraction.
#![allow(dead_code)]

use std::sync::Arc;

use windagent_code_api::{
    GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguage, GraphSymbolKind,
};
use windagent_codegraph::facts::{
    CallFacts, Callee, ChannelFacts, ChannelRole, FieldFacts, FileFacts, ImportFacts, ParamFacts,
    Receiver, SymbolFacts,
};
use windagent_codegraph::graph::{Graph, Node};
use windagent_codegraph::project::{ManifestFacts, read_manifest};
use windagent_codegraph::resolve;
use windagent_codegraph::semantic::SemanticIndex;

pub fn file(path: &str, language: GraphLanguage) -> FileFacts {
    FileFacts {
        path: path.to_string(),
        language,
        content_hash: "hash".to_string(),
        lines: 20,
        partial: false,
        symbols: Vec::new(),
        calls: Vec::new(),
        imports: Vec::new(),
        fields: Vec::new(),
        channels: Vec::new(),
    }
}

pub fn func(name: &str) -> SymbolFacts {
    symbol(name, None, GraphSymbolKind::Function)
}

pub fn method(owner: &str, name: &str) -> SymbolFacts {
    symbol(name, Some(owner), GraphSymbolKind::Method)
}

pub fn symbol(name: &str, owner: Option<&str>, kind: GraphSymbolKind) -> SymbolFacts {
    SymbolFacts {
        name: name.to_string(),
        owner: owner.map(str::to_string),
        trait_name: None,
        kind,
        start_line: 1,
        end_line: 10,
        signature: format!("fn {name}()"),
        exported: true,
        is_test: false,
        params: Vec::<ParamFacts>::new(),
        return_type: None,
    }
}

pub trait SymExt {
    fn lines(self, start: u32, end: u32) -> Self;
    fn returns(self, ty: &str) -> Self;
    fn in_trait(self, trait_name: &str) -> Self;
    fn test(self) -> Self;
}

impl SymExt for SymbolFacts {
    fn lines(mut self, start: u32, end: u32) -> Self {
        self.start_line = start;
        self.end_line = end;
        self
    }

    fn returns(mut self, ty: &str) -> Self {
        self.return_type = Some(ty.to_string());
        self
    }

    fn in_trait(mut self, trait_name: &str) -> Self {
        self.trait_name = Some(trait_name.to_string());
        self
    }

    fn test(mut self) -> Self {
        self.is_test = true;
        self
    }
}

fn call_facts(enclosing: Option<u32>, name: &str, callee: Callee, line: u32) -> CallFacts {
    CallFacts {
        enclosing,
        name: name.to_string(),
        callee,
        line,
        column: 1,
        snippet: format!("{name}(..)"),
        control: Vec::new(),
        awaited: false,
        args: Vec::new(),
        bound_to: None,
        shadowed: false,
    }
}

pub fn bare(enclosing: Option<u32>, name: &str, line: u32) -> CallFacts {
    call_facts(enclosing, name, Callee::Bare, line)
}

pub fn path_call(enclosing: Option<u32>, qualifier: &str, name: &str, line: u32) -> CallFacts {
    call_facts(enclosing, name, Callee::Path(qualifier.to_string()), line)
}

pub fn method_call(enclosing: Option<u32>, receiver: Receiver, name: &str, line: u32) -> CallFacts {
    call_facts(enclosing, name, Callee::Method(receiver), line)
}

pub fn self_call(enclosing: Option<u32>, name: &str, line: u32) -> CallFacts {
    method_call(enclosing, Receiver::SelfValue, name, line)
}

pub fn typed_call(enclosing: Option<u32>, type_text: &str, name: &str, line: u32) -> CallFacts {
    method_call(
        enclosing,
        Receiver::Local {
            name: "x".to_string(),
            type_text: Some(type_text.to_string()),
            fields: Vec::new(),
        },
        name,
        line,
    )
}

pub fn jsx(enclosing: Option<u32>, name: &str, line: u32) -> CallFacts {
    call_facts(enclosing, name, Callee::Jsx, line)
}

pub fn import(module: &str, imported: &str, local: &str) -> ImportFacts {
    ImportFacts {
        module: module.to_string(),
        imported: imported.to_string(),
        local: local.to_string(),
        reexport: false,
        line: 1,
    }
}

pub fn reexport(module: &str, imported: &str, local: &str) -> ImportFacts {
    ImportFacts {
        reexport: true,
        ..import(module, imported, local)
    }
}

pub fn field(owner: &str, name: &str, ty: &str) -> FieldFacts {
    FieldFacts {
        owner: owner.to_string(),
        name: name.to_string(),
        type_text: ty.to_string(),
    }
}

pub fn channel(
    role: ChannelRole,
    channel: &str,
    symbol: Option<&str>,
    enclosing: Option<u32>,
    line: u32,
) -> ChannelFacts {
    ChannelFacts {
        role,
        channel: channel.to_string(),
        symbol: symbol.map(str::to_string),
        enclosing,
        line,
        snippet: String::new(),
    }
}

pub fn build(files: Vec<FileFacts>) -> Graph {
    let files: Vec<Arc<FileFacts>> = files.into_iter().map(Arc::new).collect();
    resolve::build(files, None)
}

pub fn build_with_semantic(files: Vec<FileFacts>, semantic: &SemanticIndex) -> Graph {
    let files: Vec<Arc<FileFacts>> = files.into_iter().map(Arc::new).collect();
    resolve::build(files, Some(semantic))
}

/// Node for the symbol `name` in `path` (first match).
pub fn node(graph: &Graph, path: &str, name: &str) -> Node {
    let fi = graph
        .files
        .iter()
        .position(|f| f.path == path)
        .unwrap_or_else(|| panic!("file {path} missing"));
    let si = graph.files[fi]
        .symbols
        .iter()
        .position(|s| s.name == name)
        .unwrap_or_else(|| panic!("symbol {name} missing in {path}"));
    Node {
        file: fi as u32,
        symbol: Some(si as u32),
    }
}

pub fn file_node(graph: &Graph, path: &str) -> Node {
    let fi = graph
        .files
        .iter()
        .position(|f| f.path == path)
        .unwrap_or_else(|| panic!("file {path} missing"));
    Node {
        file: fi as u32,
        symbol: None,
    }
}

pub fn edge_to(
    graph: &Graph,
    to: Node,
    kind: GraphEdgeKind,
) -> Vec<&windagent_codegraph::graph::Edge> {
    graph
        .edges
        .iter()
        .filter(|e| e.to == to && e.kind == kind)
        .collect()
}

pub fn resolved_targets(graph: &Graph, from: Node, name: &str) -> Vec<(Node, GraphEdgeBasis)> {
    let file = &graph.files[from.file as usize];
    let call_indexes: Vec<u32> = file
        .calls
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name == name)
        .map(|(i, _)| i as u32)
        .collect();
    graph
        .edges
        .iter()
        .filter(|e| {
            e.from == from
                && e.status == GraphEdgeStatus::Resolved
                && e.call.is_some_and(|c| call_indexes.contains(&c))
        })
        .map(|e| (e.to, e.basis))
        .collect()
}

use windagent_code_api::*;
use windagent_codegraph::query::Observed;
use windagent_types::{SafeU64, WorkspaceId};

pub fn ws() -> WorkspaceId {
    WorkspaceId::new("ws")
}

pub fn sn(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

pub fn empty_observed() -> Observed {
    Observed::new()
}

pub fn map_params(path: Option<&str>, include_tests: bool) -> CodegraphMapParams {
    CodegraphMapParams {
        workspace_id: ws(),
        path: path.map(str::to_string),
        include_tests,
    }
}

pub fn search_params(query: &str, limit: Option<u64>) -> CodegraphSearchParams {
    CodegraphSearchParams {
        workspace_id: ws(),
        query: query.to_string(),
        limit: limit.map(sn),
    }
}

pub fn inspect_params(target: &str) -> CodegraphInspectParams {
    CodegraphInspectParams {
        workspace_id: ws(),
        target: target.to_string(),
    }
}

pub fn neighbors_params(
    target: &str,
    direction: GraphDirection,
    kinds: Vec<GraphEdgeKind>,
    depth: Option<u64>,
    limit: Option<u64>,
    offset: Option<u64>,
) -> CodegraphNeighborsParams {
    CodegraphNeighborsParams {
        workspace_id: ws(),
        target: target.to_string(),
        direction,
        kinds,
        depth: depth.map(sn),
        limit: limit.map(sn),
        offset: offset.map(sn),
    }
}

pub fn flow_params(
    entry: &str,
    goal: Option<&str>,
    depth: Option<u64>,
    limit: Option<u64>,
    include_external: bool,
) -> CodegraphFlowParams {
    CodegraphFlowParams {
        workspace_id: ws(),
        entry: entry.to_string(),
        goal: goal.map(str::to_string),
        depth: depth.map(sn),
        limit: limit.map(sn),
        include_external,
    }
}

pub fn impact_params(
    targets: &[&str],
    depth: Option<u64>,
    limit: Option<u64>,
) -> CodegraphImpactParams {
    CodegraphImpactParams {
        workspace_id: ws(),
        targets: targets.iter().map(|s| s.to_string()).collect(),
        depth: depth.map(sn),
        limit: limit.map(sn),
    }
}

pub fn manifests(list: &[(&str, &str)]) -> Vec<Arc<ManifestFacts>> {
    list.iter()
        .map(|(path, text)| Arc::new(read_manifest(path, text).expect("manifest parses")))
        .collect()
}

pub fn build_with_manifests(files: Vec<FileFacts>, manifests: &[Arc<ManifestFacts>]) -> Graph {
    let files: Vec<Arc<FileFacts>> = files.into_iter().map(Arc::new).collect();
    resolve::build_project(files, manifests, None)
}
