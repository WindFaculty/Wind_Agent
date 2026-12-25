mod common;

use std::collections::HashMap;
use std::sync::Arc;

use common::*;
use windagent_code_api::*;
use windagent_codegraph::facts::*;
use windagent_codegraph::graph::{Edge, Graph, Node};
use windagent_codegraph::query::{self, Observed, QueryError};

const RUST: GraphLanguage = GraphLanguage::Rust;

#[test]
fn map_folds_edges_between_files_and_skips_tests_by_default() {
    let mut lib = file("crates/a/src/lib.rs", RUST);
    lib.symbols = vec![func("main")];
    lib.calls = vec![
        path_call(Some(0), "crate::graph", "build", 5),
        path_call(Some(0), "crate::other", "run", 6),
    ];
    let mut graph_file = file("crates/a/src/graph.rs", RUST);
    graph_file.symbols = vec![func("build")];
    let mut other = file("crates/a/src/other.rs", RUST);
    other.symbols = vec![func("run")];
    let mut test_file = file("crates/a/src/tests/t.rs", RUST);
    test_file.symbols = vec![func("t")];
    test_file.calls = vec![path_call(Some(0), "crate::graph", "build", 4)];
    let graph = build(vec![lib, graph_file, other, test_file]);

    let result = query::map(&graph, sn(7), &map_params(None, false)).expect("map");
    assert_eq!(result.snapshot.get(), 7);
    assert!(!result.truncated);
    let paths: Vec<&str> = result.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "crates/a/src/graph.rs",
            "crates/a/src/lib.rs",
            "crates/a/src/other.rs"
        ]
    );
    assert!(
        result
            .files
            .iter()
            .all(|f| f.boundary != GraphBoundary::Test)
    );
    assert_eq!(result.links.len(), 2);
    for link in &result.links {
        assert_eq!(link.kind, GraphEdgeKind::Call);
        assert_eq!(link.resolved.get(), 1);
        assert_eq!(link.ambiguous.get(), 0);
    }

    let with_tests = query::map(&graph, sn(7), &map_params(None, true)).expect("map");
    assert_eq!(with_tests.files.len(), 4);
    assert_eq!(with_tests.links.len(), 3);
    assert!(
        with_tests
            .files
            .iter()
            .any(|f| f.boundary == GraphBoundary::Test)
    );

    let filtered =
        query::map(&graph, sn(7), &map_params(Some("crates/a/src/tests"), true)).expect("map");
    assert_eq!(filtered.files.len(), 1);
    assert_eq!(filtered.files[0].path, "crates/a/src/tests/t.rs");
    assert!(filtered.links.is_empty());
}

#[test]
fn map_links_fold_resolved_and_ambiguous_by_kind() {
    let mut a = file("crates/a/src/a.rs", RUST);
    a.symbols = vec![func("main"), func("helper")];
    a.calls = vec![
        bare(Some(0), "helper", 3),
        method_call(Some(0), Receiver::Other, "m", 4),
    ];
    let mut b = file("crates/a/src/b.rs", RUST);
    b.symbols = vec![method("T1", "m"), method("T2", "m")];
    let graph = build(vec![a, b]);
    let result = query::map(&graph, sn(1), &map_params(None, true)).expect("map");
    let a_idx = result
        .files
        .iter()
        .position(|f| f.path == "crates/a/src/a.rs")
        .unwrap() as u64;
    let b_idx = result
        .files
        .iter()
        .position(|f| f.path == "crates/a/src/b.rs")
        .unwrap() as u64;
    let ambiguous_link = result
        .links
        .iter()
        .find(|l| l.from.get() == a_idx && l.to.get() == b_idx)
        .expect("a to b");
    assert_eq!(ambiguous_link.ambiguous.get(), 2);
    assert_eq!(ambiguous_link.resolved.get(), 0);
    assert_eq!(ambiguous_link.kind, GraphEdgeKind::Call);
    let resolved_link = result
        .links
        .iter()
        .find(|l| l.from.get() == a_idx && l.to.get() == a_idx)
        .expect("a to a");
    assert_eq!(resolved_link.resolved.get(), 1);
}

#[test]
fn map_drops_smallest_links_to_stay_under_the_json_limit() {
    let count = 150usize;
    let mut files = Vec::with_capacity(count);
    let mut edges = Vec::new();
    let mut node_ids = HashMap::new();
    for i in 0..count {
        let facts = file(&format!("f{i:03}.rs"), RUST);
        let path = facts.path.clone();
        let mut facts = facts;
        facts.symbols = vec![func("f")];
        let node = Node {
            file: i as u32,
            symbol: Some(0),
        };
        node_ids.insert(node, format!("{path}#f"));
        files.push(Arc::new(facts));
    }
    for i in 0..count {
        for j in 0..count {
            if i == j {
                continue;
            }
            edges.push(Edge {
                from: Node {
                    file: i as u32,
                    symbol: Some(0),
                },
                to: Node {
                    file: j as u32,
                    symbol: Some(0),
                },
                kind: GraphEdgeKind::Call,
                status: GraphEdgeStatus::Resolved,
                basis: GraphEdgeBasis::SameFile,
                line: 1,
                call: Some(0),
            });
        }
    }
    let graph = Graph {
        files,
        boundaries: vec![GraphBoundary::Backend; count],
        edges,
        outgoing: HashMap::new(),
        incoming: HashMap::new(),
        ids: HashMap::new(),
        node_ids,
        implementations: HashMap::new(),
        trait_method: HashMap::new(),
        checks: Vec::new(),
        stats: Vec::new(),
    };
    let result = query::map(&graph, sn(1), &map_params(None, true)).expect("map");
    assert!(result.truncated);
    let bytes = serde_json::to_vec(&result).expect("json");
    assert!(
        bytes.len() <= 900_000,
        "serialized map was {} bytes",
        bytes.len()
    );
    assert!(result.links.len() < count * (count - 1));
    assert_eq!(result.files.len(), count);
}

#[test]
fn search_ranks_exact_prefix_words_and_path_with_reasons() {
    let mut build_file = file("repo/src/build.rs", RUST);
    build_file.symbols = vec![func("build"), func("buildGraph"), func("rebuild")];
    let mut word_file = file("repo/src/graph.rs", RUST);
    word_file.symbols = vec![func("build_graph"), func("zzz")];
    let mut resolve_file = file("repo/src/resolve.rs", RUST);
    resolve_file.symbols = vec![func("other")];
    let graph = build(vec![build_file, word_file, resolve_file]);

    let result = query::search(&graph, sn(1), &search_params("build", None)).expect("search");
    let scores: Vec<u64> = result.hits.iter().map(|h| h.score.get()).collect();
    assert!(
        scores.windows(2).all(|w| w[0] >= w[1]),
        "scores sorted: {scores:?}"
    );
    let first = &result.hits[0];
    assert_eq!(first.node.name, "build");
    assert_eq!(first.reason, "exact name");
    let prefix = result
        .hits
        .iter()
        .find(|h| h.node.name == "buildGraph")
        .expect("buildGraph");
    assert_eq!(prefix.reason, "name prefix");
    let contains = result
        .hits
        .iter()
        .find(|h| h.node.name == "rebuild")
        .expect("rebuild");
    assert_eq!(contains.reason, "name contains");
    assert!(result.total.get() >= result.hits.len() as u64);

    let words = query::search(&graph, sn(1), &search_params("graph build", None)).expect("search");
    let word_hit = words
        .hits
        .iter()
        .find(|h| h.node.name == "build_graph")
        .expect("build_graph");
    assert_eq!(word_hit.reason, "words 2/2");

    let partial =
        query::search(&graph, sn(1), &search_params("build missing", None)).expect("search");
    let partial_hit = partial
        .hits
        .iter()
        .find(|h| h.node.name == "build")
        .expect("build");
    assert_eq!(partial_hit.reason, "words 1/2");

    let path_hit = query::search(&graph, sn(1), &search_params("repo/src", None))
        .expect("search")
        .hits
        .into_iter()
        .find(|h| h.node.name == "other")
        .expect("other by path");
    assert_eq!(path_hit.reason, "path");
}

#[test]
fn search_finds_rpc_handler_and_callers_by_channel_name() {
    let mut first = file("apps/desktop/src/ipc/first.ts", GraphLanguage::Typescript);
    first.symbols = vec![func("openSettings"), func("refreshSettings")];
    first.channels = vec![
        channel(ChannelRole::Request, "settings/get", None, Some(0), 8),
        channel(ChannelRole::Request, "settings/get", None, Some(1), 12),
    ];
    let mut proto = file(
        "crates/example-contract/src/methods/settings.rs",
        GraphLanguage::Rust,
    );
    proto.symbols = vec![symbol("SETTINGS_GET", None, GraphSymbolKind::Constant)];
    proto.channels = vec![channel(
        ChannelRole::Name,
        "settings/get",
        Some("SETTINGS_GET"),
        Some(0),
        3,
    )];
    let mut host = file(
        "crates/runtime-host/src/rpc/settings.rs",
        GraphLanguage::Rust,
    );
    host.symbols = vec![func("handle_settings_get")];
    host.channels = vec![channel(
        ChannelRole::Handler,
        "SETTINGS_GET",
        Some("handle_settings_get"),
        None,
        20,
    )];
    let mut path_match = file("repo/src/settings/get.rs", GraphLanguage::Rust);
    path_match.symbols = vec![func("other")];
    let graph = build(vec![first, proto, host, path_match]);

    let result =
        query::search(&graph, sn(1), &search_params("settings/get", None)).expect("search");
    let reasons: Vec<&str> = result.hits.iter().map(|h| h.reason.as_str()).collect();
    assert_eq!(reasons[0], "rpc handler", "{reasons:?}");
    let handler = &result.hits[0];
    assert_eq!(handler.node.name, "handle_settings_get");
    assert_eq!(handler.node.file, "crates/runtime-host/src/rpc/settings.rs");
    let callers: Vec<&str> = result
        .hits
        .iter()
        .filter(|h| h.reason == "rpc caller")
        .map(|h| h.node.name.as_str())
        .collect();
    assert_eq!(callers, vec!["openSettings", "refreshSettings"]);
    let last_caller = result
        .hits
        .iter()
        .rposition(|h| h.reason == "rpc caller")
        .expect("callers");
    let path_hit = result
        .hits
        .iter()
        .position(|h| h.reason == "path")
        .expect("path hit");
    assert!(last_caller < path_hit, "{reasons:?}");
    assert_eq!(
        result
            .hits
            .iter()
            .filter(|h| h.node.name == "handle_settings_get")
            .count(),
        1,
        "RPC hit is not duplicated by a name match"
    );

    // The handler's own name is an ordinary name, not a channel.
    let by_name =
        query::search(&graph, sn(1), &search_params("handle_settings_get", None)).expect("search");
    assert_eq!(by_name.hits[0].node.name, "handle_settings_get");
    assert!(
        by_name.hits.iter().all(|h| !h.reason.starts_with("rpc")),
        "{:?}",
        by_name.hits
    );

    let by_constant =
        query::search(&graph, sn(1), &search_params("SETTINGS_GET", None)).expect("search");
    assert_eq!(by_constant.hits[0].reason, "rpc handler");
    assert_eq!(by_constant.hits[0].node.name, "handle_settings_get");
    assert_eq!(
        by_constant
            .hits
            .iter()
            .filter(|h| h.reason == "rpc caller")
            .count(),
        2
    );
}

#[test]
fn search_penalizes_tests_and_applies_limit_stably() {
    let mut src = file("repo/src/a.rs", RUST);
    src.symbols = vec![func("run")];
    let mut tests = file("repo/tests/t.rs", RUST);
    tests.symbols = vec![func("run")];
    let mut other = file("repo/src/b.rs", RUST);
    other.symbols = vec![func("run").test()];
    let graph = build(vec![src, tests, other]);

    let first = query::search(&graph, sn(1), &search_params("run", None)).expect("search");
    assert_eq!(first.hits.len(), 3);
    assert_eq!(first.hits[0].node.file, "repo/src/a.rs");
    assert_eq!(first.hits[0].score.get(), 1000);
    assert!(first.hits[1].score.get() <= 250);
    assert!(first.hits[2].score.get() <= 250);

    let second = query::search(&graph, sn(1), &search_params("run", None)).expect("search");
    assert_eq!(first, second, "results are stable");

    let limited = query::search(&graph, sn(1), &search_params("run", Some(2))).expect("search");
    assert_eq!(limited.hits.len(), 2);
    assert_eq!(limited.total.get(), 3);
    assert_eq!(limited.hits, first.hits[..2]);
}

#[test]
fn search_rejects_empty_query_and_zero_limit() {
    let mut facts = file("a.rs", RUST);
    facts.symbols = vec![func("run")];
    let graph = build(vec![facts]);
    assert!(matches!(
        query::search(&graph, sn(1), &search_params("   ", None)),
        Err(QueryError::InvalidParams(_))
    ));
    assert!(matches!(
        query::search(&graph, sn(1), &search_params("run", Some(0))),
        Err(QueryError::InvalidParams(_))
    ));
}

#[test]
fn inspect_file_aggregates_symbols_and_edges() {
    let mut g = file("crates/a/src/g.rs", RUST);
    g.symbols = vec![
        symbol("Graph", None, GraphSymbolKind::Struct),
        func("build"),
        func("helper"),
    ];
    g.calls = vec![
        bare(Some(1), "helper", 4),
        path_call(Some(2), "crate::h", "h", 6),
    ];
    let mut h = file("crates/a/src/h.rs", RUST);
    h.symbols = vec![func("h")];
    let mut main = file("crates/a/src/main.rs", RUST);
    main.symbols = vec![func("main")];
    main.calls = vec![path_call(Some(0), "crate::g", "build", 3)];
    let graph = build(vec![g, h, main]);
    let build_node = node(&graph, "crates/a/src/g.rs", "build");
    let helper_node = node(&graph, "crates/a/src/g.rs", "helper");
    let mut observed = Observed::new();
    observed.insert((build_node, helper_node));

    let result = query::inspect(
        &graph,
        sn(3),
        &inspect_params("crates/a/src/g.rs"),
        &observed,
    )
    .expect("inspect");
    assert_eq!(result.file.path, "crates/a/src/g.rs");
    assert_eq!(result.symbols.len(), 3);
    assert_eq!(result.outgoing_total.get(), 2);
    assert_eq!(result.incoming_total.get(), 2);
    assert_eq!(result.outgoing.len(), 2);
    assert_eq!(result.incoming.len(), 2);
    let observed_edge = result
        .outgoing
        .iter()
        .find(|e| e.to.name == "helper")
        .expect("call helper");
    assert!(observed_edge.observed);
    assert_eq!(
        observed_edge.from.symbol_id.as_deref(),
        Some("crates/a/src/g.rs#build")
    );
    let incoming = result
        .incoming
        .iter()
        .find(|e| e.from.file == "crates/a/src/main.rs")
        .expect("main calls build");
    assert_eq!(incoming.to.name, "build");
}

#[test]
fn inspect_accepts_symbol_id_and_unique_short_id() {
    let mut facts = file("crates/a/src/graph.rs", RUST);
    facts.symbols = vec![
        symbol("Graph", None, GraphSymbolKind::Struct),
        method("Graph", "new"),
        func("main"),
    ];
    facts.calls = vec![path_call(Some(2), "Graph", "new", 4)];
    let graph = build(vec![facts]);

    let full = query::inspect(
        &graph,
        sn(1),
        &inspect_params("crates/a/src/graph.rs#Graph.new"),
        &empty_observed(),
    )
    .expect("inspect full");
    assert_eq!(full.symbols.len(), 1);
    assert_eq!(full.symbols[0].name, "new");
    assert_eq!(full.symbols[0].owner.as_deref(), Some("Graph"));
    assert_eq!(full.incoming.len(), 1);
    assert_eq!(full.outgoing_total.get(), 0);

    let short = query::inspect(
        &graph,
        sn(1),
        &inspect_params("Graph.new"),
        &empty_observed(),
    )
    .expect("inspect short");
    assert_eq!(short, full);

    let file_view = query::inspect(
        &graph,
        sn(1),
        &inspect_params("crates/a/src/graph.rs"),
        &empty_observed(),
    )
    .expect("inspect file");
    assert_eq!(file_view.symbols.len(), 3);
}

#[test]
fn inspect_short_ids_reject_ambiguity_and_suggest() {
    let mut a = file("crates/a/src/a.rs", RUST);
    a.symbols = vec![method("A", "run")];
    let mut b = file("crates/a/src/b.rs", RUST);
    b.symbols = vec![method("A", "run")];
    let graph = build(vec![a, b]);
    match query::inspect(&graph, sn(1), &inspect_params("A.run"), &empty_observed()) {
        Err(QueryError::UnknownTarget {
            target,
            suggestions,
        }) => {
            assert_eq!(target, "A.run");
            assert_eq!(suggestions.len(), 2);
            assert!(suggestions.iter().all(|s| s.ends_with("#A.run")));
        }
        other => panic!("expected UnknownTarget, got {other:?}"),
    }
}

#[test]
fn inspect_unknown_target_offers_close_suggestions() {
    let mut facts = file("crates/a/src/graph.rs", RUST);
    facts.symbols = vec![func("build")];
    let graph = build(vec![facts]);
    match query::inspect(
        &graph,
        sn(1),
        &inspect_params("crates/a/src/graph.ru"),
        &empty_observed(),
    ) {
        Err(QueryError::UnknownTarget {
            target,
            suggestions,
        }) => {
            assert_eq!(target, "crates/a/src/graph.ru");
            assert!(!suggestions.is_empty() && suggestions.len() <= 5);
            assert!(suggestions.iter().any(|s| s == "crates/a/src/graph.rs"));
        }
        other => panic!("expected UnknownTarget, got {other:?}"),
    }
}

#[test]
fn neighbors_directions_depth_and_kinds() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a"), func("b"), func("c"), func("d"), func("e")];
    facts.calls = vec![
        bare(Some(0), "b", 3),
        bare(Some(4), "b", 4),
        bare(Some(1), "c", 5),
        bare(Some(2), "d", 6),
    ];
    let graph = build(vec![facts]);
    let b = node(&graph, "crates/a/src/x.rs", "b");

    let out1 = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            "crates/a/src/x.rs#b",
            GraphDirection::Out,
            Vec::new(),
            Some(1),
            None,
            None,
        ),
        &empty_observed(),
    )
    .expect("out1");
    assert_eq!(out1.total.get(), 1);
    assert_eq!(out1.edges[0].to.name, "c");

    let out2 = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            "crates/a/src/x.rs#b",
            GraphDirection::Out,
            Vec::new(),
            Some(2),
            None,
            None,
        ),
        &empty_observed(),
    )
    .expect("out2");
    assert_eq!(out2.total.get(), 2);
    let names: Vec<&str> = out2.edges.iter().map(|e| e.to.name.as_str()).collect();
    assert_eq!(names, vec!["c", "d"]);

    let in1 = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            "crates/a/src/x.rs#b",
            GraphDirection::In,
            Vec::new(),
            None,
            None,
            None,
        ),
        &empty_observed(),
    )
    .expect("in1");
    assert_eq!(in1.total.get(), 2);
    let callers: Vec<String> = in1.edges.iter().map(|e| e.from.name.clone()).collect();
    assert_eq!(callers, vec!["a", "e"]);
    assert!(in1.edges.iter().all(|e| e.to.name == "b"));
    let _ = b;

    let both = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            "crates/a/src/x.rs#b",
            GraphDirection::Both,
            vec![],
            Some(1),
            None,
            None,
        ),
        &empty_observed(),
    )
    .expect("both");
    assert_eq!(both.total.get(), 3);
    let both_names: Vec<(String, String)> = both
        .edges
        .iter()
        .map(|e| (e.from.name.clone(), e.to.name.clone()))
        .collect();
    assert_eq!(
        both_names,
        vec![
            ("b".to_string(), "c".to_string()),
            ("a".to_string(), "b".to_string()),
            ("e".to_string(), "b".to_string())
        ]
    );

    let filtered = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            "crates/a/src/x.rs#b",
            GraphDirection::Out,
            vec![GraphEdgeKind::Import],
            None,
            None,
            None,
        ),
        &empty_observed(),
    )
    .expect("filtered");
    assert_eq!(filtered.total.get(), 0);
}

#[test]
fn neighbors_pagination_never_repeats_or_skips_edges() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a"), func("b")];
    facts.calls = vec![
        bare(Some(0), "b", 3),
        bare(Some(0), "b", 4),
        bare(Some(0), "b", 5),
    ];
    let graph = build(vec![facts]);
    let all = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            "crates/a/src/x.rs#a",
            GraphDirection::Out,
            Vec::new(),
            None,
            None,
            None,
        ),
        &empty_observed(),
    )
    .expect("all");
    assert_eq!(all.total.get(), 3);
    assert!(all.next_offset.is_none());

    let mut seen = Vec::new();
    let mut offset = 0u64;
    loop {
        let page = query::neighbors(
            &graph,
            sn(1),
            &neighbors_params(
                "crates/a/src/x.rs#a",
                GraphDirection::Out,
                Vec::new(),
                None,
                Some(1),
                Some(offset),
            ),
            &empty_observed(),
        )
        .expect("page");
        seen.extend(page.edges.iter().map(|e| e.line.get()));
        match page.next_offset {
            Some(next) => offset = next.get(),
            None => break,
        }
    }
    assert_eq!(seen, vec![3, 4, 5]);
}

#[test]
fn neighbors_file_target_groups_all_symbols_and_marks_observed() {
    let mut f = file("crates/a/src/f.rs", RUST);
    f.symbols = vec![func("s1"), func("s2")];
    f.calls = vec![
        path_call(Some(0), "crate::other", "x", 3),
        path_call(Some(1), "crate::other", "y", 4),
    ];
    let mut other = file("crates/a/src/other.rs", RUST);
    other.symbols = vec![func("x"), func("y")];
    let graph = build(vec![f, other]);
    let mut observed = Observed::new();
    observed.insert((
        node(&graph, "crates/a/src/f.rs", "s1"),
        node(&graph, "crates/a/src/other.rs", "x"),
    ));
    let result = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            "crates/a/src/f.rs",
            GraphDirection::Out,
            Vec::new(),
            None,
            None,
            None,
        ),
        &observed,
    )
    .expect("neighbors");
    assert_eq!(result.total.get(), 2);
    assert!(result.edges.iter().any(|e| e.observed));
    assert!(result.edges.iter().any(|e| !e.observed));
}

#[test]
fn neighbors_deduplicates_edges_in_cycles() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a"), func("b")];
    facts.calls = vec![bare(Some(0), "b", 3), bare(Some(1), "a", 4)];
    let graph = build(vec![facts]);
    let result = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            "crates/a/src/x.rs#a",
            GraphDirection::Both,
            Vec::new(),
            Some(2),
            None,
            None,
        ),
        &empty_observed(),
    )
    .expect("neighbors");
    assert_eq!(result.total.get(), 2);
    let mut pairs: Vec<(String, String)> = result
        .edges
        .iter()
        .map(|e| (e.from.name.clone(), e.to.name.clone()))
        .collect();
    pairs.sort();
    assert_eq!(
        pairs,
        vec![
            ("a".to_string(), "b".to_string()),
            ("b".to_string(), "a".to_string())
        ]
    );
}

#[test]
fn neighbors_rejects_bad_depth_limit_and_unknown_target() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a")];
    let graph = build(vec![facts]);
    for (depth, limit) in [
        (Some(0), None),
        (Some(5), None),
        (None, Some(0)),
        (None, Some(501)),
    ] {
        let err = query::neighbors(
            &graph,
            sn(1),
            &neighbors_params(
                "crates/a/src/x.rs#a",
                GraphDirection::Out,
                Vec::new(),
                depth,
                limit,
                None,
            ),
            &empty_observed(),
        )
        .expect_err("invalid params");
        assert!(matches!(err, QueryError::InvalidParams(_)));
    }
    let err = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params("nope", GraphDirection::Out, Vec::new(), None, None, None),
        &empty_observed(),
    )
    .expect_err("unknown target");
    assert!(matches!(err, QueryError::UnknownTarget { .. }));
}

#[test]
fn search_by_path_finds_that_file_without_drowning_it() {
    let mut store = file("crates/agent-store/src/store.rs", RUST);
    store.symbols = vec![func("open")];
    let mut errors = file("crates/other/src/error.rs", RUST);
    errors.symbols = vec![func("store_agent"), func("src_only")];
    let graph = build(vec![errors, store]);

    for query in [
        "agent-store/src/store.rs",
        "crates\\agent-store\\src\\store.rs",
    ] {
        let found = query::search(&graph, sn(1), &search_params(query, None)).expect("search");
        assert_eq!(found.hits[0].node.file, "crates/agent-store/src/store.rs");
        assert_eq!(found.hits[0].node.symbol_id, None, "{query}");
        // One word out of four or five says nothing.
        assert!(found.hits.iter().all(|hit| hit.node.name != "src_only"));
    }
}
