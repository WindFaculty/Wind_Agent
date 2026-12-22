mod common;

use common::*;
use windagent_codegraph::facts::*;
use windagent_codegraph::graph::Node;
use windagent_codegraph::semantic::{SemanticFile, SemanticIndex, Target};
use windagent_protocol::v3::{
    GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguage, GraphSymbolKind,
};

const RUST: GraphLanguage = GraphLanguage::Rust;
const TS: GraphLanguage = GraphLanguage::Typescript;

fn make_semantic(path: &str, line: u32, col: u32, target: Option<(&str, u32)>) -> SemanticIndex {
    let mut semantic = SemanticIndex::default();
    semantic.files.insert(
        path.to_string(),
        SemanticFile {
            content_hash: "hash".to_string(),
            targets: [(
                (line, col),
                target.map(|(path, line)| Target {
                    path: path.to_string(),
                    line,
                }),
            )]
            .into_iter()
            .collect(),
        },
    );
    semantic
}

#[test]
fn handler_fact_prefers_the_symbol_over_its_enclosing_function() {
    let mut ui = file("apps/desktop/src/ipc/client.ts", TS);
    ui.symbols = vec![func("callHost")];
    ui.channels = vec![channel(ChannelRole::Request, "wt/list", None, Some(0), 4)];
    let mut backend = file("crates/runtime-host/src/rpc/mod.rs", RUST);
    backend.symbols = vec![func("register_runs"), func("worktree_list")];
    backend.imports = vec![import("crate::rpc::helpers", "helper_rpc", "helper_rpc")];
    backend.channels = vec![
        channel(
            ChannelRole::Handler,
            "wt/list",
            Some("worktree_list"),
            Some(0),
            9,
        ),
        channel(
            ChannelRole::Handler,
            "wt/helper",
            Some("helper_rpc"),
            Some(0),
            10,
        ),
    ];
    let mut helpers = file("crates/runtime-host/src/rpc/helpers.rs", RUST);
    helpers.symbols = vec![func("helper_rpc")];
    let mut ui2 = file("apps/desktop/src/ipc/client2.ts", TS);
    ui2.symbols = vec![func("callHelper")];
    ui2.channels = vec![channel(ChannelRole::Request, "wt/helper", None, Some(0), 4)];

    let graph = build(vec![ui, ui2, backend, helpers]);
    let handler = node(
        &graph,
        "crates/runtime-host/src/rpc/mod.rs",
        "worktree_list",
    );
    let register = node(
        &graph,
        "crates/runtime-host/src/rpc/mod.rs",
        "register_runs",
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.kind == GraphEdgeKind::Rpc && e.to == handler)
    );
    assert!(
        !graph
            .edges
            .iter()
            .any(|e| e.kind == GraphEdgeKind::Rpc && e.to == register)
    );

    let imported = node(
        &graph,
        "crates/runtime-host/src/rpc/helpers.rs",
        "helper_rpc",
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.kind == GraphEdgeKind::Rpc && e.to == imported)
    );
}

#[test]
fn wrapper_methods_stay_on_the_wrapper_and_other_methods_peel() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![method("Graph", "map"), method("Graph", "run"), func("main")];
    facts.calls = vec![
        typed_call(Some(2), "Option<Graph>", "map", 5),
        typed_call(Some(2), "Option<Graph>", "run", 6),
        typed_call(Some(2), "Mutex<Graph>", "lock", 7),
        typed_call(Some(2), "Mutex<Graph>", "run", 8),
        typed_call(Some(2), "Result<Graph, Error>", "ok", 9),
        typed_call(Some(2), "Result<Graph, Error>", "run", 10),
        typed_call(Some(2), "RefCell<Graph>", "borrow", 11),
        typed_call(Some(2), "RefCell<Graph>", "run", 12),
    ];
    let graph = build(vec![facts]);
    let main = node(&graph, "crates/a/src/x.rs", "main");
    let run = Node {
        file: 0,
        symbol: Some(1),
    };
    assert_eq!(
        resolved_targets(&graph, main, "run").len(),
        4,
        "Option/Mutex/Result/RefCell all peel for run"
    );
    assert!(
        resolved_targets(&graph, main, "run")
            .iter()
            .all(|(node, basis)| *node == run && *basis == GraphEdgeBasis::TypeHint)
    );
    for wrapper_method in ["map", "lock", "ok", "borrow"] {
        assert!(
            resolved_targets(&graph, main, wrapper_method).is_empty(),
            "{wrapper_method} must not jump to Graph"
        );
    }
    assert_eq!(graph.stats[0].external.get(), 4);
}

#[test]
fn known_targets_outside_the_workspace_are_external_not_name_only() {
    // TS value imported from a package.
    let mut ui = file("apps/desktop/src/App.tsx", GraphLanguage::Tsx);
    ui.symbols = vec![func("App")];
    ui.imports = vec![import("react", "useState", "useState")];
    ui.calls = vec![bare(Some(0), "useState", 4)];
    // Rust std type as receiver and as path qualifier.
    let mut rs = file("crates/a/src/x.rs", RUST);
    rs.symbols = vec![
        method("Thing", "insert"),
        method("Thing", "run"),
        func("now"),
        func("main"),
    ];
    rs.imports = vec![
        import("std::collections", "HashMap", "HashMap"),
        import("std::time", "Instant", "Instant"),
    ];
    rs.calls = vec![
        typed_call(Some(3), "HashMap<String, u32>", "insert", 5),
        typed_call(Some(3), "String", "run", 6),
        path_call(Some(3), "Instant", "now", 7),
    ];
    let graph = build(vec![ui, rs]);
    assert!(
        graph
            .edges
            .iter()
            .all(|e| e.kind == GraphEdgeKind::Import && e.status == GraphEdgeStatus::Resolved),
        "no call edges into guessed targets: {:?}",
        graph.edges
    );
    let ts = graph
        .stats
        .iter()
        .find(|s| s.language == GraphLanguage::Tsx)
        .expect("tsx stats");
    assert_eq!(ts.external.get(), 1);
    assert_eq!(ts.ambiguous.get(), 0);
    let rust = graph
        .stats
        .iter()
        .find(|s| s.language == RUST)
        .expect("rust stats");
    assert_eq!(rust.external.get(), 3);
    assert_eq!(rust.ambiguous.get(), 0);
}

#[test]
fn semantic_alias_name_and_enum_variant_constructor() {
    // Alias: call is written `alias`, definition is `real`.
    let mut a = file("crates/a/src/a.rs", RUST);
    a.symbols = vec![func("main")];
    a.imports = vec![import("crate::b", "real", "alias")];
    a.calls = vec![bare(Some(0), "alias", 20)];
    let mut b = file("crates/a/src/b.rs", RUST);
    b.symbols = vec![func("real").lines(5, 10)];
    let alias_sem = make_semantic("crates/a/src/a.rs", 20, 1, Some(("crates/a/src/b.rs", 6)));
    let graph = build_with_semantic(vec![a.clone(), b.clone()], &alias_sem);
    let real = node(&graph, "crates/a/src/b.rs", "real");
    let main = node(&graph, "crates/a/src/a.rs", "main");
    assert_eq!(
        resolved_targets(&graph, main, "alias"),
        vec![(real, GraphEdgeBasis::Semantic)]
    );

    // Enum variant constructor: the target line sits inside the enum.
    let mut caller = file("crates/a/src/a.rs", RUST);
    caller.symbols = vec![func("main")];
    caller.calls = vec![bare(Some(0), "Variant", 20)];
    let mut en = file("crates/a/src/b.rs", RUST);
    en.symbols = vec![symbol("Status", None, GraphSymbolKind::Enum).lines(1, 10)];
    let enum_sem = make_semantic("crates/a/src/a.rs", 20, 1, Some(("crates/a/src/b.rs", 6)));
    let graph = build_with_semantic(vec![caller, en], &enum_sem);
    assert!(graph.edges.is_empty());
    assert_eq!(graph.stats[0].external.get(), 1);
}

#[test]
fn rust_grouped_use_expands_module_and_alias() {
    let mut lib = file("crates/a/src/lib.rs", RUST);
    lib.symbols = vec![func("main")];
    lib.imports = vec![
        import("crate", "graph", "graph"),
        import("crate", "helper", "h"),
    ];
    lib.calls = vec![
        path_call(Some(0), "graph", "build", 5),
        path_call(Some(0), "h", "run", 6),
    ];
    let mut graph_file = file("crates/a/src/graph.rs", RUST);
    graph_file.symbols = vec![func("build")];
    let mut helper = file("crates/a/src/helper.rs", RUST);
    helper.symbols = vec![func("run")];
    let graph = build(vec![lib, graph_file, helper]);
    let main = node(&graph, "crates/a/src/lib.rs", "main");
    let build = node(&graph, "crates/a/src/graph.rs", "build");
    let run = node(&graph, "crates/a/src/helper.rs", "run");
    assert_eq!(
        resolved_targets(&graph, main, "build"),
        vec![(build, GraphEdgeBasis::Path)]
    );
    assert_eq!(
        resolved_targets(&graph, main, "run"),
        vec![(run, GraphEdgeBasis::Path)]
    );
}

#[test]
fn local_mod_declarations_resolve_submodule_and_same_crate_files() {
    let mut lib = file("crates/a/src/lib.rs", RUST);
    lib.symbols = vec![func("main")];
    lib.imports = vec![import("foo", "bar", "bar")];
    lib.calls = vec![path_call(Some(0), "foo", "bar", 5)];
    let mut foo = file("crates/a/src/foo.rs", RUST);
    foo.symbols = vec![func("bar")];
    let mut util = file("crates/a/src/util.rs", RUST);
    util.symbols = vec![func("call")];
    util.calls = vec![path_call(Some(0), "sub", "deep", 5)];
    let mut sub = file("crates/a/src/util/sub.rs", RUST);
    sub.symbols = vec![func("deep")];
    let graph = build(vec![lib, foo, util, sub]);
    let main = node(&graph, "crates/a/src/lib.rs", "main");
    let bar = node(&graph, "crates/a/src/foo.rs", "bar");
    let call = node(&graph, "crates/a/src/util.rs", "call");
    let deep = node(&graph, "crates/a/src/util/sub.rs", "deep");
    assert_eq!(
        resolved_targets(&graph, main, "bar"),
        vec![(bar, GraphEdgeBasis::Path)]
    );
    assert_eq!(
        resolved_targets(&graph, call, "deep"),
        vec![(deep, GraphEdgeBasis::Path)]
    );
}

#[test]
fn super_with_empty_rest_resolves_the_parent_module_file() {
    let mut calls = file("crates/a/src/resolve/calls.rs", RUST);
    calls.symbols = vec![func("inner")];
    calls.imports = vec![import("super", "build", "build")];
    calls.calls = vec![bare(Some(0), "build", 5)];
    let mut resolve = file("crates/a/src/resolve.rs", RUST);
    resolve.symbols = vec![func("build")];
    let graph = build(vec![calls, resolve]);
    let inner = node(&graph, "crates/a/src/resolve/calls.rs", "inner");
    let build = node(&graph, "crates/a/src/resolve.rs", "build");
    assert_eq!(
        resolved_targets(&graph, inner, "build"),
        vec![(build, GraphEdgeBasis::Import)]
    );
    let from = file_node(&graph, "crates/a/src/resolve/calls.rs");
    let to = file_node(&graph, "crates/a/src/resolve.rs");
    let import_edges = edge_to(&graph, to, GraphEdgeKind::Import);
    assert!(import_edges.iter().any(|e| e.from == from));
}

#[test]
fn super_inside_inline_test_module_is_the_current_file() {
    let mut resolve = file("crates/a/src/resolve.rs", RUST);
    resolve.symbols = vec![
        func("build").lines(1, 5),
        func("test_build").lines(10, 20).test(),
    ];
    resolve.calls = vec![path_call(Some(1), "super", "build", 14)];
    let graph = build(vec![resolve]);
    let test_fn = Node {
        file: 0,
        symbol: Some(1),
    };
    let build_node = Node {
        file: 0,
        symbol: Some(0),
    };
    assert_eq!(
        resolved_targets(&graph, test_fn, "build"),
        vec![(build_node, GraphEdgeBasis::Path)]
    );

    // Import line inside an inline test: `super::helper as aliased`.
    let mut calls = file("crates/a/src/resolve/calls.rs", RUST);
    calls.symbols = vec![
        func("helper_fn").lines(1, 5),
        func("test_fn").lines(10, 20).test(),
    ];
    let mut import = import("super", "helper_fn", "aliased");
    import.line = 12;
    calls.imports = vec![import];
    calls.calls = vec![bare(Some(1), "aliased", 14)];
    let graph = build(vec![calls]);
    let test_fn = Node {
        file: 0,
        symbol: Some(1),
    };
    let helper = Node {
        file: 0,
        symbol: Some(0),
    };
    assert_eq!(
        resolved_targets(&graph, test_fn, "aliased"),
        vec![(helper, GraphEdgeBasis::Import)]
    );
}

#[test]
fn impl_in_another_file_of_the_same_crate_is_found_but_other_crates_are_not_mixed() {
    let mut graph_file = file("crates/a/src/graph.rs", RUST);
    graph_file.symbols = vec![symbol("Graph", None, GraphSymbolKind::Struct)];
    let mut impls = file("crates/a/src/impls.rs", RUST);
    impls.symbols = vec![method("Graph", "run")];
    let mut main = file("crates/a/src/main.rs", RUST);
    main.symbols = vec![func("main")];
    main.imports = vec![import("crate::graph", "Graph", "Graph")];
    main.calls = vec![typed_call(Some(0), "Graph", "run", 5)];
    let mut other_crate = file("crates/b/src/impls.rs", RUST);
    other_crate.symbols = vec![method("Graph", "run")];
    let graph = build(vec![graph_file, impls, main, other_crate]);
    let main_node = node(&graph, "crates/a/src/main.rs", "main");
    let expected = node(&graph, "crates/a/src/impls.rs", "run");
    assert_eq!(
        resolved_targets(&graph, main_node, "run"),
        vec![(expected, GraphEdgeBasis::TypeHint)]
    );

    // Two impls in the same crate: ambiguous, not arbitrarily resolved.
    let mut impls2 = file("crates/a/src/impls2.rs", RUST);
    impls2.symbols = vec![method("Graph", "run")];
    let mut graph_file = file("crates/a/src/graph.rs", RUST);
    graph_file.symbols = vec![symbol("Graph", None, GraphSymbolKind::Struct)];
    let mut impls = file("crates/a/src/impls.rs", RUST);
    impls.symbols = vec![method("Graph", "run")];
    let mut main = file("crates/a/src/main.rs", RUST);
    main.symbols = vec![func("main")];
    main.imports = vec![import("crate::graph", "Graph", "Graph")];
    main.calls = vec![typed_call(Some(0), "Graph", "run", 5)];
    let graph = build(vec![graph_file, impls, impls2, main]);
    let main_node = node(&graph, "crates/a/src/main.rs", "main");
    let ambiguous: Vec<_> = graph
        .edges
        .iter()
        .filter(|e| {
            e.from == main_node
                && e.kind == GraphEdgeKind::Call
                && e.status == GraphEdgeStatus::Ambiguous
        })
        .collect();
    assert_eq!(ambiguous.len(), 2);
    assert!(
        ambiguous
            .iter()
            .all(|e| e.basis == GraphEdgeBasis::TypeHint)
    );
}

#[test]
fn duplicate_import_names_on_one_line_yield_one_import_edge() {
    let mut a = file("apps/desktop/src/a.ts", TS);
    let mut first = import("./lib", "x", "x");
    first.line = 1;
    let mut second = import("./lib", "y", "y");
    second.line = 1;
    let mut third = import("./lib", "z", "z");
    third.line = 2;
    a.imports = vec![first, second, third];
    let mut lib = file("apps/desktop/src/lib.ts", TS);
    lib.symbols = vec![func("x"), func("y"), func("z")];
    let graph = build(vec![a, lib]);
    let to = file_node(&graph, "apps/desktop/src/lib.ts");
    let import_edges = edge_to(&graph, to, GraphEdgeKind::Import);
    assert_eq!(import_edges.len(), 2, "one edge per (from, to, line)");
}
