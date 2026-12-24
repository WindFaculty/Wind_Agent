//! `map` on a repository far larger than one RPC frame can describe.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use windagent_code_api::{
    CodegraphMapParams, CodegraphMapResult, GraphBoundary, GraphEdgeBasis, GraphEdgeKind,
    GraphEdgeStatus, GraphLanguage,
};
use windagent_codegraph::extract::extract;
use windagent_codegraph::graph::{Edge, Graph, Node};
use windagent_codegraph::query;
use windagent_types::{SafeU64, WorkspaceId};

const FOLDERS: usize = 400;
const PER_FOLDER: usize = 100;

fn graph(paths: &[String], edges_per_file: usize) -> Graph {
    let template = extract("x.rs", GraphLanguage::Rust, "");
    let files: Vec<_> = paths
        .iter()
        .map(|path| {
            let mut facts = template.clone();
            facts.path = path.clone();
            Arc::new(facts)
        })
        .collect();
    let count = files.len() as u32;
    let node = |file| Node { file, symbol: None };
    let edges = (0..count)
        .flat_map(|from| {
            // Early files of a folder are called the most.
            (0..edges_per_file as u32).map(move |n| Edge {
                from: node(from),
                to: node((from * 7 + n * 13) % count),
                kind: GraphEdgeKind::Call,
                status: GraphEdgeStatus::Resolved,
                basis: GraphEdgeBasis::Import,
                line: 1,
                call: None,
            })
        })
        .collect();
    Graph {
        boundaries: vec![GraphBoundary::Backend; files.len()],
        files,
        edges,
        ..Graph::default()
    }
}

fn map(graph: &Graph, path: Option<&str>) -> (CodegraphMapResult, usize) {
    let params = CodegraphMapParams {
        workspace_id: WorkspaceId::from("ws".to_string()),
        path: path.map(str::to_string),
        include_tests: true,
    };
    let result = query::map(graph, SafeU64::new(1), &params).expect("map");
    let bytes = serde_json::to_vec(&result).expect("encode").len();
    (result, bytes)
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn check_links(result: &CodegraphMapResult) {
    let files = result.files.len() as u64;
    for link in &result.links {
        assert!(link.from.get() < files && link.to.get() < files);
    }
}

#[test]
fn a_huge_map_fits_keeps_every_folder_and_can_be_drilled_into() {
    let mut paths: Vec<String> = (0..FOLDERS)
        .flat_map(|d| {
            (0..PER_FOLDER).map(move |f| format!("pkg{:02}/mod{d:03}/f{f:03}.rs", d % 20))
        })
        .collect();
    // A graph lists its files by path.
    paths.sort();
    let graph = graph(&paths, 3);

    let started = Instant::now();
    let (result, bytes) = map(&graph, None);
    println!(
        "map of {} files: {:?}, {bytes} bytes, {} files, {} links",
        paths.len(),
        started.elapsed(),
        result.files.len(),
        result.links.len()
    );

    assert!(bytes <= 900_000, "{bytes}");
    assert!(result.truncated);
    assert_eq!(result.files_total.get(), paths.len() as u64);
    assert!(!result.links.is_empty());
    check_links(&result);
    let shown: HashSet<&str> = result.files.iter().map(|f| folder(&f.path)).collect();
    assert_eq!(shown.len(), FOLDERS);
    assert!(
        result
            .files
            .windows(2)
            .all(|pair| pair[0].path < pair[1].path)
    );

    let left_out = paths
        .iter()
        .find(|path| !result.files.iter().any(|f| &f.path == *path))
        .expect("something was left out");
    let (inside, _) = map(&graph, Some(folder(left_out)));
    assert!(!inside.truncated);
    assert_eq!(inside.files.len(), PER_FOLDER);
    assert!(inside.files.iter().any(|f| &f.path == left_out));
}

#[test]
fn folders_that_cannot_all_fit_are_merged_into_their_parents() {
    let paths: Vec<String> = (0..20_000)
        .map(|d| format!("top{:02}/folder{d:05}/only.rs", d % 30))
        .collect();
    let graph = graph(&paths, 1);

    let (result, bytes) = map(&graph, None);

    assert!(bytes <= 900_000, "{bytes}");
    let tops: HashSet<&str> = result
        .files
        .iter()
        .filter_map(|f| f.path.split('/').next())
        .collect();
    assert_eq!(tops.len(), 30);
    check_links(&result);
}

#[test]
fn a_small_map_is_complete() {
    let paths = ["a/x.rs", "a/y.rs", "b/z.rs"].map(String::from);
    let (result, _) = map(&graph(&paths, 1), None);

    assert!(!result.truncated);
    assert_eq!(result.files.len(), 3);
    assert_eq!(result.files_total.get(), 3);
}
