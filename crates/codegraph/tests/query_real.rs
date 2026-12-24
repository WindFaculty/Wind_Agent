//! Measures the six queries on a real checkout. Ignored unless
//! `CODEGRAPH_REPO` points at a repository root.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use windagent_code_api::*;
use windagent_codegraph::extract::{extract, language_of};
use windagent_codegraph::facts::FileFacts;
use windagent_codegraph::graph::{Graph, Node};
use windagent_codegraph::query::{self, Observed};
use windagent_codegraph::resolve;
use windagent_codegraph::semantic::decode_scip;
use windagent_types::{SafeU64, WorkspaceId};

fn load(root: &Path) -> Vec<Arc<FileFacts>> {
    let listed = std::process::Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .output()
        .expect("git ls-files");
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let paths: Vec<&str> = listed.split('\0').filter(|p| !p.is_empty()).collect();
    std::thread::scope(|scope| {
        let chunk = paths.len().div_ceil(8).max(1);
        let workers: Vec<_> = paths
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .filter_map(|path| {
                            let language = language_of(path)?;
                            let text = std::fs::read_to_string(root.join(path)).ok()?;
                            Some(Arc::new(extract(path, language, &text)))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("extract"))
            .collect()
    })
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn report(name: &str, samples: &mut [f64]) {
    samples.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
    println!(
        "{name}: p50={:.3}ms p95={:.3}ms max={:.3}ms n={}",
        percentile(samples, 0.50),
        percentile(samples, 0.95),
        samples.last().copied().unwrap_or(0.0),
        samples.len()
    );
}

fn evenly<T: Clone>(items: &[T], count: usize) -> Vec<T> {
    if items.is_empty() {
        return Vec::new();
    }
    let step = (items.len() / count.max(1)).max(1);
    items.iter().step_by(step).take(count).cloned().collect()
}

fn params_ws() -> WorkspaceId {
    WorkspaceId::new("bench")
}

fn ns(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

#[test]
#[ignore = "measures queries on a real repository; set CODEGRAPH_REPO"]
fn queries_on_real_repo() {
    let Ok(root) = std::env::var("CODEGRAPH_REPO") else {
        eprintln!("CODEGRAPH_REPO not set; skipping");
        return;
    };
    let root = std::path::PathBuf::from(root);
    assert!(root.is_dir(), "CODEGRAPH_REPO is not a directory");

    let extract_start = Instant::now();
    let files = load(&root);
    let files_for_semantic = files.clone();
    let semantic = std::env::var("CODEGRAPH_SCIP").ok().and_then(|path| {
        let bytes = std::fs::read(path).ok()?;
        let hashes: std::collections::HashMap<String, String> = files
            .iter()
            .map(|f| (f.path.clone(), f.content_hash.clone()))
            .collect();
        let scip_start = Instant::now();
        let index = decode_scip(&bytes, |path| hashes.get(path).cloned()).expect("decode scip");
        println!(
            "scip decode={:.1}ms",
            scip_start.elapsed().as_secs_f64() * 1000.0
        );
        Some(index)
    });
    let extract_ms = extract_start.elapsed().as_secs_f64() * 1000.0;
    let build_start = Instant::now();
    let graph: Graph = resolve::build(files, None);
    let build_ms = build_start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "repo files={} symbols={} edges={} trait_methods={} impl_methods={} extract={extract_ms:.1}ms build={build_ms:.1}ms",
        graph.files.len(),
        graph.ids.len(),
        graph.edges.len(),
        graph.implementations.len(),
        graph.trait_method.len()
    );

    let observed = Observed::new();
    let snapshot = ns(1);

    // Trait impact: changing an impl method must list its dynamic-dispatch
    // callers through the trait method.
    for (id, node) in &graph.ids {
        if id.ends_with("#Tool.execute") {
            let incoming = graph.incoming.get(node).map_or(0, Vec::len);
            let impls = graph.implementations.get(node).map_or(0, Vec::len);
            println!("tool_execute id={id} incoming={incoming} impls={impls}");
            if let Some(list) = graph.incoming.get(node) {
                for &ei in list.iter().take(30) {
                    let edge = &graph.edges[ei as usize];
                    let from = &graph.files[edge.from.file as usize];
                    let name = edge
                        .from
                        .symbol
                        .and_then(|si| from.symbols.get(si as usize))
                        .map_or("?", |s| s.name.as_str());
                    println!(
                        "  in from={}:{name} line={} status={:?} kind={:?}",
                        from.path, edge.line, edge.status, edge.kind
                    );
                }
            }
        }
    }
    let edit_execute = "crates/agent/src/tools/edit_tools.rs#EditTool.execute";
    if graph.ids.contains_key(edit_execute) {
        let params = CodegraphImpactParams {
            workspace_id: params_ws(),
            targets: vec![edit_execute.to_string()],
            depth: Some(ns(3)),
            limit: Some(ns(200)),
        };
        let result = query::impact(&graph, snapshot, &params).expect("impact edit");
        let callers: Vec<String> = result
            .items
            .iter()
            .map(|item| format!("{}:{}:{}", item.node.file, item.node.name, item.certain))
            .collect();
        println!(
            "edit_execute total={} callers={callers:?}",
            result.total.get()
        );
        println!(
            "edit_execute_syntax loop_rs={}",
            result
                .items
                .iter()
                .any(|item| item.node.file == "crates/agent/src/loop_.rs")
        );
    } else {
        println!("edit_execute target not found in graph ids");
    }
    if let Some(semantic) = &semantic {
        let sem_start = Instant::now();
        let sem_graph = resolve::build(files_for_semantic, Some(semantic));
        println!(
            "semantic build={:.1}ms edges={} trait_methods={} impl_methods={}",
            sem_start.elapsed().as_secs_f64() * 1000.0,
            sem_graph.edges.len(),
            sem_graph.implementations.len(),
            sem_graph.trait_method.len()
        );
        let params = CodegraphImpactParams {
            workspace_id: params_ws(),
            targets: vec![edit_execute.to_string()],
            depth: Some(ns(3)),
            limit: Some(ns(200)),
        };
        let result = query::impact(&sem_graph, snapshot, &params).expect("impact edit");
        let callers: Vec<String> = result
            .items
            .iter()
            .map(|item| format!("{}:{}:{}", item.node.file, item.node.name, item.certain))
            .collect();
        println!(
            "edit_execute total={} callers={callers:?}",
            result.total.get()
        );
        assert!(
            result
                .items
                .iter()
                .any(|item| item.node.file == "crates/agent/src/loop_.rs"),
            "loop_.rs must show up as an impacted caller of EditTool.execute"
        );
    }

    // map
    let mut map_ms = Vec::new();
    let mut map_max_json = 0usize;
    let mut map_max_links = 0usize;
    let mut map_truncated = false;
    let map_cases: Vec<CodegraphMapParams> = vec![
        CodegraphMapParams {
            workspace_id: params_ws(),
            path: None,
            include_tests: false,
        },
        CodegraphMapParams {
            workspace_id: params_ws(),
            path: None,
            include_tests: true,
        },
        CodegraphMapParams {
            workspace_id: params_ws(),
            path: Some("apps/desktop/src".to_string()),
            include_tests: true,
        },
        CodegraphMapParams {
            workspace_id: params_ws(),
            path: Some("crates".to_string()),
            include_tests: true,
        },
    ];
    for params in &map_cases {
        for _ in 0..10 {
            let start = Instant::now();
            let result = query::map(&graph, snapshot, params).expect("map");
            map_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            let bytes = serde_json::to_vec(&result).expect("json").len();
            map_max_json = map_max_json.max(bytes);
            map_max_links = map_max_links.max(result.links.len());
            map_truncated |= result.truncated;
            assert!(bytes <= 900_000, "map JSON {bytes} bytes exceeds 900 KB");
        }
    }
    report("map", &mut map_ms);
    println!(
        "map_max_json_bytes={map_max_json} max_links={map_max_links} truncated={map_truncated}"
    );

    // search
    let queries = [
        "build",
        "resolve",
        "handler",
        "node",
        "run",
        "config",
        "worktree",
        "session",
        "graph",
        "codegraph",
        "parse",
        "render",
    ];
    let mut search_ms = Vec::new();
    for query_text in queries {
        for _ in 0..6 {
            let params = CodegraphSearchParams {
                workspace_id: params_ws(),
                query: query_text.to_string(),
                limit: None,
            };
            let start = Instant::now();
            let result = query::search(&graph, snapshot, &params).expect("search");
            search_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            std::hint::black_box(result.hits.len());
        }
    }
    report("search", &mut search_ms);

    // sample targets
    let mut symbol_ids: Vec<String> = graph.ids.keys().cloned().collect();
    symbol_ids.sort();
    let symbol_samples: Vec<String> = evenly(&symbol_ids, 20);
    let file_paths: Vec<String> = graph.files.iter().map(|f| f.path.clone()).collect();
    let file_samples: Vec<String> = evenly(&file_paths, 10);
    let mut targets: Vec<String> = symbol_samples.clone();
    targets.extend(file_samples.clone());

    // flow entries: symbols that call something
    let mut entries: Vec<String> = Vec::new();
    for (id, &node) in &graph.ids {
        let has_call = graph.outgoing.get(&node).is_some_and(|list| {
            list.iter()
                .any(|&ei| graph.edges[ei as usize].kind != GraphEdgeKind::Import)
        });
        if has_call {
            entries.push(id.clone());
        }
    }
    entries.sort();
    let flow_entries: Vec<String> = evenly(&entries, 20);

    // inspect
    let mut inspect_ms = Vec::new();
    for target in &targets {
        for _ in 0..5 {
            let params = CodegraphInspectParams {
                workspace_id: params_ws(),
                target: target.clone(),
            };
            let start = Instant::now();
            let result = query::inspect(&graph, snapshot, &params, &observed).expect("inspect");
            inspect_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            std::hint::black_box(result.incoming_total.get());
        }
    }
    report("inspect", &mut inspect_ms);

    // neighbors
    let directions = [
        GraphDirection::Out,
        GraphDirection::In,
        GraphDirection::Both,
    ];
    let mut neighbors_ms = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        for _ in 0..3 {
            let params = CodegraphNeighborsParams {
                workspace_id: params_ws(),
                target: target.clone(),
                direction: directions[index % 3],
                kinds: Vec::new(),
                depth: Some(ns(2)),
                limit: Some(ns(100)),
                offset: None,
            };
            let start = Instant::now();
            let result = query::neighbors(&graph, snapshot, &params, &observed).expect("neighbors");
            neighbors_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            std::hint::black_box(result.total.get());
        }
    }
    report("neighbors", &mut neighbors_ms);

    // flow
    let mut flow_ms = Vec::new();
    let mut flow_steps = 0u64;
    for entry in &flow_entries {
        for include_external in [false, true] {
            let params = CodegraphFlowParams {
                workspace_id: params_ws(),
                entry: entry.clone(),
                goal: None,
                depth: Some(ns(5)),
                limit: Some(ns(120)),
                include_external,
            };
            let start = Instant::now();
            let result = query::flow(&graph, snapshot, &params, &observed).expect("flow");
            flow_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            flow_steps = flow_steps.max(result.steps.len() as u64);
        }
    }
    report("flow", &mut flow_ms);
    println!("flow_entries={} max_steps={flow_steps}", flow_entries.len());

    // flow with a goal that is actually reachable from the entry
    let mut entry_goals: Vec<(String, String)> = Vec::new();
    for entry in &flow_entries {
        let Some(&start_node) = graph.ids.get(entry) else {
            continue;
        };
        let mut seen = std::collections::HashSet::new();
        seen.insert(start_node);
        let mut frontier = vec![start_node];
        let mut candidates: Vec<(u32, String)> = Vec::new();
        for depth in 1..=4u32 {
            let mut next = Vec::new();
            for node in &frontier {
                let Some(out) = graph.outgoing.get(node) else {
                    continue;
                };
                for &ei in out {
                    let edge = &graph.edges[ei as usize];
                    if edge.kind == GraphEdgeKind::Import
                        || edge.status != GraphEdgeStatus::Resolved
                    {
                        continue;
                    }
                    if seen.insert(edge.to)
                        && let Some(id) = graph.node_ids.get(&edge.to)
                    {
                        next.push(edge.to);
                        candidates.push((depth, id.clone()));
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        if let Some((_, goal)) = candidates.into_iter().max_by_key(|(depth, _)| *depth) {
            entry_goals.push((entry.clone(), goal));
        }
    }
    let mut flow_goal_ms = Vec::new();
    let mut goal_steps = 0u64;
    let mut goal_reached = 0usize;
    for (entry, goal) in &entry_goals {
        let params = CodegraphFlowParams {
            workspace_id: params_ws(),
            entry: entry.clone(),
            goal: Some(goal.clone()),
            depth: Some(ns(5)),
            limit: Some(ns(120)),
            include_external: true,
        };
        let start = Instant::now();
        let result = query::flow(&graph, snapshot, &params, &observed).expect("flow goal");
        flow_goal_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        goal_steps = goal_steps.max(result.steps.len() as u64);
        if !result.steps.is_empty() {
            goal_reached += 1;
        }
    }
    report("flow_goal", &mut flow_goal_ms);
    println!(
        "flow_goal_max_steps={goal_steps} non_empty={goal_reached}/{}",
        flow_goal_ms.len()
    );

    // impact
    let mut impact_ms = Vec::new();
    for target in &targets {
        for _ in 0..3 {
            let params = CodegraphImpactParams {
                workspace_id: params_ws(),
                targets: vec![target.clone()],
                depth: Some(ns(3)),
                limit: Some(ns(200)),
            };
            let start = Instant::now();
            let result = query::impact(&graph, snapshot, &params).expect("impact");
            impact_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            std::hint::black_box(result.total.get());
        }
    }
    report("impact", &mut impact_ms);

    // sanity on a few boundary cases
    let file_node = Node {
        file: 0,
        symbol: None,
    };
    let _ = graph.node_ids.get(&file_node);
    let mut per_boundary: BTreeMap<&'static str, usize> = BTreeMap::new();
    for boundary in &graph.boundaries {
        let key = match boundary {
            GraphBoundary::Ui => "ui",
            GraphBoundary::Ipc => "ipc",
            GraphBoundary::Backend => "backend",
            GraphBoundary::Shared => "shared",
            GraphBoundary::Tooling => "tooling",
            GraphBoundary::Test => "test",
        };
        *per_boundary.entry(key).or_default() += 1;
    }
    println!(
        "boundaries={per_boundary:?} targets={} flow_entries={}",
        targets.len(),
        flow_entries.len()
    );
}

/// Prints the RPC handlers that lead to each function in `CODEGRAPH_TARGETS`
/// (comma separated), so the answer can be compared with the source.
#[test]
#[ignore = "prints entry points on a real repository; set CODEGRAPH_REPO"]
fn entry_points_on_real_repo() {
    use windagent_codegraph::entry_points::{EntryPoint, entry_points};

    let (Ok(root), Ok(targets)) = (
        std::env::var("CODEGRAPH_REPO"),
        std::env::var("CODEGRAPH_TARGETS"),
    ) else {
        eprintln!("CODEGRAPH_REPO or CODEGRAPH_TARGETS not set; skipping");
        return;
    };
    let files = load(Path::new(&root));
    let hashes: std::collections::HashMap<String, String> = files
        .iter()
        .map(|f| (f.path.clone(), f.content_hash.clone()))
        .collect();
    let semantic = std::env::var("CODEGRAPH_SCIP").ok().map(|path| {
        let bytes = std::fs::read(path).expect("scip file");
        decode_scip(&bytes, |path| hashes.get(path).cloned()).expect("decode scip")
    });
    let graph = resolve::build(files, semantic.as_ref());
    let print = |point: &EntryPoint| {
        let via: Vec<&str> = point.via.iter().map(|node| node.name.as_str()).collect();
        println!(
            "  {} {:?} [{:?}/{:?}] via {} senders={}",
            point.node.symbol_id.as_deref().unwrap_or(&point.node.file),
            point.channels,
            point.status,
            point.basis,
            via.join(" -> "),
            point.senders.len()
        );
    };
    for target in targets.split(',') {
        let start = Instant::now();
        match entry_points(&graph, target) {
            Ok(found) => {
                println!(
                    "{target}: {} handlers, {} others, {:.1}ms",
                    found.handlers.len(),
                    found.others.len(),
                    start.elapsed().as_secs_f64() * 1000.0
                );
                found.handlers.iter().for_each(print);
                println!("  -- others");
                found.others.iter().take(12).for_each(print);
            }
            Err(error) => println!("{target}: {error:?}"),
        }
    }
}
