mod common;

use common::*;
use windagent_code_api::{
    GraphBoundary, GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguage, GraphSymbolKind,
};
use windagent_codegraph::facts::*;
use windagent_codegraph::graph::Node;
use windagent_codegraph::semantic::{SemanticFile, SemanticIndex, Target};

const RUST: GraphLanguage = GraphLanguage::Rust;
const TS: GraphLanguage = GraphLanguage::Typescript;
const TSX: GraphLanguage = GraphLanguage::Tsx;
const PY: GraphLanguage = GraphLanguage::Python;

#[test]
fn boundaries_follow_repo_conventions() {
    let paths = [
        ("tests/a.rs", RUST, GraphBoundary::Test),
        ("apps/desktop/src/foo.test.ts", TS, GraphBoundary::Test),
        ("apps/desktop/src/ipc/client.ts", TS, GraphBoundary::Ipc),
        ("apps/desktop/src/main.ts", TS, GraphBoundary::Ui),
        (
            "apps/desktop/src/generated/contract.ts",
            TS,
            GraphBoundary::Shared,
        ),
        (
            "crates/example-contract/src/methods/codegraph.rs",
            RUST,
            GraphBoundary::Ipc,
        ),
        ("crates/example-host/src/rpc/x.rs", RUST, GraphBoundary::Ipc),
        (
            "crates/codegraph/src/resolve.rs",
            RUST,
            GraphBoundary::Backend,
        ),
        ("src-tauri/src/main.rs", RUST, GraphBoundary::Ipc),
        ("tools/winddoc/src/x.ts", TS, GraphBoundary::Tooling),
        ("scripts/gen.ts", TS, GraphBoundary::Tooling),
        ("spikes/x.rs", RUST, GraphBoundary::Tooling),
    ];
    let mut files: Vec<FileFacts> = paths
        .iter()
        .map(|(path, lang, _)| file(path, *lang))
        .collect();
    // protocol file declares an RPC channel constant -> IPC boundary from facts.
    if let Some(proto) = files
        .iter_mut()
        .find(|f| f.path == "crates/example-contract/src/methods/codegraph.rs")
    {
        proto.channels = vec![channel(
            ChannelRole::Name,
            "codegraph/x",
            Some("RPC_X"),
            None,
            1,
        )];
    }
    // ... and only because something registers it.
    if let Some(handler) = files
        .iter_mut()
        .find(|f| f.path == "crates/example-host/src/rpc/x.rs")
    {
        handler.channels = vec![channel(ChannelRole::Handler, "RPC_X", None, None, 1)];
    }
    let manifests = manifests(&[(
        "apps/desktop/package.json",
        r#"{"name":"desktop","dependencies":{"react":"18"}}"#,
    )]);
    let graph = build_with_manifests(files, &manifests);
    let actual: Vec<GraphBoundary> = graph.boundaries.clone();
    let mut sorted = paths.to_vec();
    sorted.sort_by_key(|(path, _, _)| *path);
    let expected: Vec<GraphBoundary> = sorted.iter().map(|(_, _, b)| *b).collect();
    assert_eq!(actual, expected);
}

#[test]
fn unknown_repo_ts_is_ui_when_its_root_has_tsx() {
    let manifests = manifests(&[(
        "web/package.json",
        r#"{"name":"web","dependencies":{"react":"18"}}"#,
    )]);
    let graph = build_with_manifests(
        vec![
            file("web/App.tsx", TSX),
            file("web/lib/util.ts", TS),
            file("server/x.ts", TS),
            file("server/y.rs", RUST),
        ],
        &manifests,
    );
    assert_eq!(
        graph.boundaries,
        vec![
            GraphBoundary::Backend,
            GraphBoundary::Backend,
            GraphBoundary::Ui,
            GraphBoundary::Ui
        ]
    );
}

#[test]
fn ids_use_owner_dot_name_and_number_repeats() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        func("run"),
        method("A", "run"),
        method("A", "run"),
        method("B", "run"),
        func("run"),
    ];
    let graph = build(vec![facts]);
    for id in [
        "crates/a/src/x.rs#run",
        "crates/a/src/x.rs#A.run",
        "crates/a/src/x.rs#A.run~2",
        "crates/a/src/x.rs#B.run",
        "crates/a/src/x.rs#run~2",
    ] {
        assert!(graph.ids.contains_key(id), "missing id {id}");
    }
    assert_eq!(graph.ids.len(), 5);
    assert_eq!(graph.ids["crates/a/src/x.rs#A.run~2"].symbol, Some(2));
}

#[test]
fn stats_count_each_call_once_per_language() {
    let mut rs = file("a/x.rs", RUST);
    rs.symbols = vec![func("main"), func("helper")];
    rs.calls = vec![bare(Some(0), "helper", 2), bare(Some(0), "missing", 3)];
    let mut ts = file("a/y.ts", TS);
    ts.symbols = vec![func("main"), method("Thing", "only")];
    ts.calls = vec![method_call(Some(0), Receiver::Other, "only", 2)];
    let graph = build(vec![ts, rs]);
    assert_eq!(graph.files[0].path, "a/x.rs", "files sorted by path");
    assert_eq!(graph.stats.len(), 2);
    assert_eq!(graph.stats[0].language, RUST);
    assert_eq!(graph.stats[0].calls.get(), 2);
    assert_eq!(graph.stats[0].resolved.get(), 1);
    assert_eq!(graph.stats[0].ambiguous.get(), 1);
    assert_eq!(graph.stats[1].resolved.get(), 0);
    assert_eq!(graph.stats[1].ambiguous.get(), 1);
}

#[test]
fn bare_call_in_same_file_is_resolved() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main"), func("helper")];
    facts.calls = vec![bare(Some(0), "helper", 4)];
    let graph = build(vec![facts]);
    let main = node(&graph, "crates/a/src/x.rs", "main");
    let helper = node(&graph, "crates/a/src/x.rs", "helper");
    assert_eq!(
        resolved_targets(&graph, main, "helper"),
        vec![(helper, GraphEdgeBasis::SameFile)]
    );
}

#[test]
fn two_types_with_same_method_name_go_to_their_own_owner() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![method("Alpha", "run"), method("Beta", "run"), func("main")];
    facts.calls = vec![
        typed_call(Some(2), "Alpha", "run", 4),
        typed_call(Some(2), "Beta", "run", 5),
    ];
    let graph = build(vec![facts]);
    let main = node(&graph, "crates/a/src/x.rs", "main");
    let alpha = Node {
        file: main.file,
        symbol: Some(0),
    };
    let beta = Node {
        file: main.file,
        symbol: Some(1),
    };
    let out = &graph.outgoing[&main];
    assert_eq!(graph.edges[out[0] as usize].to, alpha);
    assert_eq!(graph.edges[out[1] as usize].to, beta);
    assert_eq!(graph.edges[out[0] as usize].basis, GraphEdgeBasis::TypeHint);
    assert_eq!(graph.edges[out[1] as usize].basis, GraphEdgeBasis::TypeHint);
}

#[test]
fn a_unique_name_is_never_resolved_by_name() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![method("Parser", "parse"), func("main")];
    facts.calls = vec![method_call(Some(1), Receiver::Other, "parse", 4)];
    let graph = build(vec![facts]);
    let main = node(&graph, "crates/a/src/x.rs", "main");
    let parse = node(&graph, "crates/a/src/x.rs", "parse");
    let edge = &graph.edges[0];
    assert_eq!(edge.to, parse);
    assert_eq!(edge.status, GraphEdgeStatus::Ambiguous);
    assert_eq!(edge.basis, GraphEdgeBasis::NameOnly);
    assert_eq!(edge.from, main);
    assert!(resolved_targets(&graph, main, "parse").is_empty());
    assert_eq!(graph.stats[0].ambiguous.get(), 1);
}

#[test]
fn expect_is_not_linked_to_a_workspace_expect() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![method("Lsp", "expect"), func("main")];
    facts.calls = vec![method_call(Some(1), Receiver::Other, "expect", 4)];
    let graph = build(vec![facts]);
    assert!(graph.edges.is_empty());
    assert_eq!(graph.stats[0].ambiguous.get(), 1);
    assert_eq!(graph.stats[0].resolved.get(), 0);
}

#[test]
fn more_candidates_than_the_limit_are_only_counted() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    for i in 0..6 {
        facts.symbols.push(method(&format!("T{i}"), "handle"));
    }
    facts.symbols.push(func("main"));
    facts.calls = vec![method_call(Some(6), Receiver::Other, "handle", 4)];
    let graph = build(vec![facts]);
    assert!(graph.edges.is_empty());
    assert_eq!(graph.stats[0].ambiguous.get(), 1);
    assert_eq!(graph.stats[0].external.get(), 0);
}

#[test]
fn unknown_name_is_external_and_draws_no_edge() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main")];
    facts.calls = vec![bare(Some(0), "nope", 4)];
    let graph = build(vec![facts]);
    assert!(graph.edges.is_empty());
    assert_eq!(graph.stats[0].ambiguous.get(), 1);
    assert_eq!(graph.stats[0].external.get(), 0);
}

#[test]
fn rust_import_resolves_and_links_files() {
    let mut main = file("crates/a/src/main.rs", RUST);
    main.symbols = vec![func("main")];
    main.imports = vec![import("crate::graph", "build", "build")];
    main.calls = vec![bare(Some(0), "build", 5)];
    let mut graph_file = file("crates/a/src/graph.rs", RUST);
    graph_file.symbols = vec![func("build")];
    let graph = build(vec![main, graph_file]);
    let main_node = node(&graph, "crates/a/src/main.rs", "main");
    let build = node(&graph, "crates/a/src/graph.rs", "build");
    assert_eq!(
        resolved_targets(&graph, main_node, "build"),
        vec![(build, GraphEdgeBasis::Import)]
    );
    let main_file = file_node(&graph, "crates/a/src/main.rs");
    let graph_node = file_node(&graph, "crates/a/src/graph.rs");
    let import_edges = edge_to(&graph, graph_node, GraphEdgeKind::Import);
    assert_eq!(import_edges.len(), 1);
    assert_eq!(import_edges[0].from, main_file);
    assert_eq!(import_edges[0].basis, GraphEdgeBasis::Import);
}

#[test]
fn crate_identifier_maps_to_declared_workspace_dependency() {
    let mut main = file("apps/app/src/main.rs", RUST);
    main.symbols = vec![func("main")];
    main.imports = vec![import(
        "example_contract::methods::codegraph",
        "helper",
        "helper",
    )];
    main.calls = vec![bare(Some(0), "helper", 5)];
    let mut proto_lib = file("crates/example-contract/src/lib.rs", RUST);
    proto_lib.symbols = vec![func("methods")];
    let mut proto = file("crates/example-contract/src/methods/codegraph.rs", RUST);
    proto.symbols = vec![func("helper")];
    let manifests = manifests(&[
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"apps/app\", \"crates/example-contract\"]\n[workspace.dependencies]\nexample-contract = { path = \"crates/example-contract\" }\n",
        ),
        (
            "apps/app/Cargo.toml",
            "[package]\nname = \"app\"\n[dependencies]\nexample-contract.workspace = true\n",
        ),
        (
            "crates/example-contract/Cargo.toml",
            "[package]\nname = \"example-contract\"\n",
        ),
    ]);
    let graph = build_with_manifests(vec![main, proto_lib, proto], &manifests);
    let main_node = node(&graph, "apps/app/src/main.rs", "main");
    let helper = node(
        &graph,
        "crates/example-contract/src/methods/codegraph.rs",
        "helper",
    );
    assert_eq!(
        resolved_targets(&graph, main_node, "helper"),
        vec![(helper, GraphEdgeBasis::Import)]
    );
}

#[test]
fn super_and_self_module_paths_resolve() {
    let mut mod_file = file("crates/a/src/x/mod.rs", RUST);
    mod_file.symbols = vec![func("main")];
    mod_file.imports = vec![
        import("super::util", "thing", "thing"),
        import("self::inner", "deep", "deep"),
    ];
    mod_file.calls = vec![bare(Some(0), "thing", 5), bare(Some(0), "deep", 6)];
    let mut util = file("crates/a/src/util.rs", RUST);
    util.symbols = vec![func("thing")];
    let mut inner = file("crates/a/src/x/inner.rs", RUST);
    inner.symbols = vec![func("deep")];
    let graph = build(vec![mod_file, util, inner]);
    let main = node(&graph, "crates/a/src/x/mod.rs", "main");
    let thing = node(&graph, "crates/a/src/util.rs", "thing");
    let deep = node(&graph, "crates/a/src/x/inner.rs", "deep");
    assert_eq!(
        resolved_targets(&graph, main, "thing"),
        vec![(thing, GraphEdgeBasis::Import)]
    );
    assert_eq!(
        resolved_targets(&graph, main, "deep"),
        vec![(deep, GraphEdgeBasis::Import)]
    );
}

#[test]
fn ts_relative_import_and_index_files_resolve() {
    let mut client = file("apps/desktop/src/ipc/client.ts", TS);
    client.symbols = vec![func("callHost")];
    client.imports = vec![
        import("../state/store", "send", "send"),
        import("./ui", "render", "render"),
    ];
    client.calls = vec![bare(Some(0), "send", 5), bare(Some(0), "render", 6)];
    let mut store = file("apps/desktop/src/state/store.ts", TS);
    store.symbols = vec![func("send")];
    let mut ui = file("apps/desktop/src/ipc/ui/index.ts", TS);
    ui.symbols = vec![func("render")];
    let graph = build(vec![client, store, ui]);
    let caller = node(&graph, "apps/desktop/src/ipc/client.ts", "callHost");
    let send = node(&graph, "apps/desktop/src/state/store.ts", "send");
    let render = node(&graph, "apps/desktop/src/ipc/ui/index.ts", "render");
    assert_eq!(
        resolved_targets(&graph, caller, "send"),
        vec![(send, GraphEdgeBasis::Import)]
    );
    assert_eq!(
        resolved_targets(&graph, caller, "render"),
        vec![(render, GraphEdgeBasis::Import)]
    );
}

#[test]
fn ts_reexport_chain_resolves_through_several_hops() {
    let mut a = file("apps/desktop/src/a.ts", TS);
    a.symbols = vec![func("main")];
    a.imports = vec![import("./b", "helper", "helper")];
    a.calls = vec![bare(Some(0), "helper", 5)];
    let mut b = file("apps/desktop/src/b.ts", TS);
    b.imports = vec![reexport("./c", "helper", "helper")];
    let mut c = file("apps/desktop/src/c.ts", TS);
    c.symbols = vec![func("helper")];
    let graph = build(vec![a, b, c]);
    let main = node(&graph, "apps/desktop/src/a.ts", "main");
    let helper = node(&graph, "apps/desktop/src/c.ts", "helper");
    assert_eq!(
        resolved_targets(&graph, main, "helper"),
        vec![(helper, GraphEdgeBasis::Import)]
    );
}

#[test]
fn cyclical_reexports_terminate_without_resolving() {
    let mut a = file("apps/desktop/src/a.ts", TS);
    a.symbols = vec![func("main")];
    a.imports = vec![import("./b", "helper", "helper")];
    a.calls = vec![bare(Some(0), "helper", 5)];
    let mut b = file("apps/desktop/src/b.ts", TS);
    b.imports = vec![reexport("./c", "*", "*")];
    let mut c = file("apps/desktop/src/c.ts", TS);
    c.imports = vec![reexport("./b", "*", "*")];
    let graph = build(vec![a, b, c]);
    assert!(graph.edges.iter().all(|e| e.kind == GraphEdgeKind::Import));
    assert_eq!(graph.stats[0].ambiguous.get(), 1);
    assert_eq!(graph.stats[0].external.get(), 0);
}

#[test]
fn aliased_import_resolves_the_original_name() {
    let mut a = file("apps/desktop/src/a.ts", TS);
    a.symbols = vec![func("main")];
    a.imports = vec![import("./lib", "runThing", "renamed")];
    a.calls = vec![bare(Some(0), "renamed", 5)];
    let mut lib = file("apps/desktop/src/lib.ts", TS);
    lib.symbols = vec![func("runThing")];
    let graph = build(vec![a, lib]);
    let main = node(&graph, "apps/desktop/src/a.ts", "main");
    let target = node(&graph, "apps/desktop/src/lib.ts", "runThing");
    assert_eq!(
        resolved_targets(&graph, main, "renamed"),
        vec![(target, GraphEdgeBasis::Import)]
    );
}

#[test]
fn python_relative_and_absolute_imports_resolve() {
    let mut a = file("pkg/a.py", PY);
    a.symbols = vec![func("main"), func("extra")];
    a.imports = vec![
        import(".b", "f", "f"),
        import("pkg.b", "g", "g"),
        import(".c", "h", "h"),
    ];
    a.calls = vec![
        bare(Some(0), "f", 5),
        bare(Some(0), "g", 6),
        bare(Some(0), "h", 7),
    ];
    let mut b = file("pkg/b.py", PY);
    b.symbols = vec![func("f"), func("g")];
    let mut c = file("pkg/c/__init__.py", PY);
    c.symbols = vec![func("h")];
    let graph = build(vec![a, b, c]);
    let main = node(&graph, "pkg/a.py", "main");
    let f = node(&graph, "pkg/b.py", "f");
    let g = node(&graph, "pkg/b.py", "g");
    let h = node(&graph, "pkg/c/__init__.py", "h");
    assert_eq!(
        resolved_targets(&graph, main, "f"),
        vec![(f, GraphEdgeBasis::Import)]
    );
    assert_eq!(
        resolved_targets(&graph, main, "g"),
        vec![(g, GraphEdgeBasis::Import)]
    );
    assert_eq!(
        resolved_targets(&graph, main, "h"),
        vec![(h, GraphEdgeBasis::Import)]
    );
}

#[test]
fn path_call_to_type_in_same_file_resolves() {
    let mut facts = file("crates/a/src/graph.rs", RUST);
    facts.symbols = vec![
        symbol("Graph", None, GraphSymbolKind::Struct),
        method("Graph", "new"),
        func("main"),
    ];
    facts.calls = vec![path_call(Some(2), "Graph", "new", 5)];
    let graph = build(vec![facts]);
    let main = node(&graph, "crates/a/src/graph.rs", "main");
    let new = node(&graph, "crates/a/src/graph.rs", "new");
    assert_eq!(
        resolved_targets(&graph, main, "new"),
        vec![(new, GraphEdgeBasis::Path)]
    );
}

#[test]
fn imported_module_alias_resolves_path_call() {
    let mut main = file("crates/a/src/main.rs", RUST);
    main.symbols = vec![func("main")];
    main.imports = vec![import("crate::graph", "graph", "graph")];
    main.calls = vec![path_call(Some(0), "graph", "build", 5)];
    let mut graph_file = file("crates/a/src/graph.rs", RUST);
    graph_file.symbols = vec![func("build")];
    let graph = build(vec![main, graph_file]);
    let main_node = node(&graph, "crates/a/src/main.rs", "main");
    let build = node(&graph, "crates/a/src/graph.rs", "build");
    assert_eq!(
        resolved_targets(&graph, main_node, "build"),
        vec![(build, GraphEdgeBasis::Path)]
    );
}

#[test]
fn self_method_call_resolves_to_its_owner() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![method("Worker", "run"), method("Worker", "step")];
    facts.calls = vec![self_call(Some(0), "step", 5)];
    let graph = build(vec![facts]);
    let run = Node {
        file: 0,
        symbol: Some(0),
    };
    let step = Node {
        file: 0,
        symbol: Some(1),
    };
    assert_eq!(
        resolved_targets(&graph, run, "step"),
        vec![(step, GraphEdgeBasis::SelfType)]
    );
}

#[test]
fn self_call_falls_back_to_trait_default_method() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        method("Runner", "step"),
        method("Job", "run").in_trait("Runner"),
    ];
    facts.calls = vec![self_call(Some(1), "step", 5)];
    let graph = build(vec![facts]);
    let run = Node {
        file: 0,
        symbol: Some(1),
    };
    let step = Node {
        file: 0,
        symbol: Some(0),
    };
    assert_eq!(
        resolved_targets(&graph, run, "step"),
        vec![(step, GraphEdgeBasis::SelfType)]
    );
}

#[test]
fn type_hint_unwraps_arc_mutex_and_result() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        method("Graph", "run"),
        method("Factory", "make").returns("Result<Graph, Error>"),
        func("main"),
    ];
    facts.calls = vec![
        typed_call(Some(2), "Arc<Mutex<Graph>>", "run", 5),
        method_call(
            Some(2),
            Receiver::Local {
                name: "f".to_string(),
                type_text: Some("Factory".to_string()),
                fields: Vec::new(),
            },
            "make",
            6,
        ),
        method_call(Some(2), Receiver::CallResult(1), "run", 7),
    ];
    let graph = build(vec![facts]);
    let main = node(&graph, "crates/a/src/x.rs", "main");
    let run = Node {
        file: 0,
        symbol: Some(0),
    };
    assert_eq!(
        resolved_targets(&graph, main, "run"),
        vec![
            (run, GraphEdgeBasis::TypeHint),
            (run, GraphEdgeBasis::TypeHint)
        ]
    );
}

#[test]
fn field_chain_types_the_receiver() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![method("Graph", "run"), method("App", "start"), func("main")];
    facts.fields = vec![
        field("App", "graph", "Arc<Graph>"),
        field("Holder", "inner", "Graph"),
    ];
    facts.calls = vec![
        method_call(
            Some(1),
            Receiver::SelfField(vec!["graph".to_string()]),
            "run",
            5,
        ),
        method_call(
            Some(2),
            Receiver::Local {
                name: "h".to_string(),
                type_text: Some("Holder".to_string()),
                fields: vec!["inner".to_string()],
            },
            "run",
            6,
        ),
    ];
    let graph = build(vec![facts]);
    let run = Node {
        file: 0,
        symbol: Some(0),
    };
    let start = Node {
        file: 0,
        symbol: Some(1),
    };
    let main = Node {
        file: 0,
        symbol: Some(2),
    };
    assert_eq!(
        resolved_targets(&graph, start, "run"),
        vec![(run, GraphEdgeBasis::TypeHint)]
    );
    assert_eq!(
        resolved_targets(&graph, main, "run"),
        vec![(run, GraphEdgeBasis::TypeHint)]
    );
}

#[test]
fn jsx_component_same_file_and_imported_render_edges() {
    let mut app = file("apps/desktop/src/App.tsx", TSX);
    app.symbols = vec![
        symbol("Panel", None, GraphSymbolKind::Component),
        symbol("App", None, GraphSymbolKind::Component),
    ];
    app.imports = vec![import("./Widget", "Widget", "Widget")];
    app.calls = vec![jsx(Some(1), "Panel", 5), jsx(Some(1), "Widget", 6)];
    let mut widget = file("apps/desktop/src/Widget.tsx", TSX);
    widget.symbols = vec![symbol("Widget", None, GraphSymbolKind::Component)];
    let graph = build(vec![widget, app]);
    let app_node = node(&graph, "apps/desktop/src/App.tsx", "App");
    let panel = node(&graph, "apps/desktop/src/App.tsx", "Panel");
    let widget_node = node(&graph, "apps/desktop/src/Widget.tsx", "Widget");
    assert_eq!(
        resolved_targets(&graph, app_node, "Panel"),
        vec![(panel, GraphEdgeBasis::SameFile)]
    );
    assert_eq!(
        resolved_targets(&graph, app_node, "Widget"),
        vec![(widget_node, GraphEdgeBasis::Import)]
    );
    let render_edges: Vec<_> = graph
        .edges
        .iter()
        .filter(|e| e.kind == GraphEdgeKind::Render)
        .collect();
    assert_eq!(render_edges.len(), 2);
}

#[test]
fn recursive_call_resolves_to_itself() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("walk")];
    facts.calls = vec![bare(Some(0), "walk", 4)];
    let graph = build(vec![facts]);
    let walk = Node {
        file: 0,
        symbol: Some(0),
    };
    assert_eq!(
        resolved_targets(&graph, walk, "walk"),
        vec![(walk, GraphEdgeBasis::SameFile)]
    );
}

#[test]
fn semantic_target_beats_syntax_when_hash_matches() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        method("Alpha", "run").lines(1, 10),
        method("Beta", "run").lines(11, 20),
        func("main").lines(21, 30),
    ];
    facts.calls = vec![typed_call(Some(2), "Alpha", "run", 25)];
    let beta = Target {
        path: "crates/a/src/x.rs".to_string(),
        line: 12,
    };
    let mut semantic = SemanticIndex::default();
    semantic.files.insert(
        "crates/a/src/x.rs".to_string(),
        SemanticFile {
            content_hash: "hash".to_string(),
            targets: [((25, 1), Some(beta))].into_iter().collect(),
        },
    );
    let graph = build_with_semantic(vec![facts], &semantic);
    let main = node(&graph, "crates/a/src/x.rs", "main");
    let beta_node = Node {
        file: 0,
        symbol: Some(1),
    };
    assert_eq!(
        resolved_targets(&graph, main, "run"),
        vec![(beta_node, GraphEdgeBasis::Semantic)]
    );
}

#[test]
fn semantic_none_marks_call_external_without_edge() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main"), func("other")];
    facts.calls = vec![bare(Some(0), "other", 25)];
    let mut semantic = SemanticIndex::default();
    semantic.files.insert(
        "crates/a/src/x.rs".to_string(),
        SemanticFile {
            content_hash: "hash".to_string(),
            targets: [((25, 1), None)].into_iter().collect(),
        },
    );
    let graph = build_with_semantic(vec![facts], &semantic);
    assert!(graph.edges.is_empty());
    assert_eq!(graph.stats[0].external.get(), 1);
    assert_eq!(graph.stats[0].resolved.get(), 0);
}

#[test]
fn semantic_file_with_stale_hash_falls_back_to_syntax() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main"), func("other")];
    facts.calls = vec![bare(Some(0), "other", 4)];
    let mut semantic = SemanticIndex::default();
    semantic.files.insert(
        "crates/a/src/x.rs".to_string(),
        SemanticFile {
            content_hash: "older".to_string(),
            targets: [((4, 1), None)].into_iter().collect(),
        },
    );
    let graph = build_with_semantic(vec![facts], &semantic);
    let other = Node {
        file: 0,
        symbol: Some(1),
    };
    assert_eq!(
        resolved_targets(
            &graph,
            Node {
                file: 0,
                symbol: Some(0)
            },
            "other"
        ),
        vec![(other, GraphEdgeBasis::SameFile)]
    );
}

#[test]
fn semantic_target_with_different_name_is_ignored() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        method("Alpha", "run").lines(1, 10),
        func("other").lines(11, 20),
        func("main").lines(21, 30),
    ];
    facts.calls = vec![typed_call(Some(2), "Alpha", "run", 25)];
    let mut semantic = SemanticIndex::default();
    semantic.files.insert(
        "crates/a/src/x.rs".to_string(),
        SemanticFile {
            content_hash: "hash".to_string(),
            targets: [(
                (25, 1),
                Some(Target {
                    path: "crates/a/src/x.rs".to_string(),
                    line: 12,
                }),
            )]
            .into_iter()
            .collect(),
        },
    );
    let graph = build_with_semantic(vec![facts], &semantic);
    let run = Node {
        file: 0,
        symbol: Some(0),
    };
    assert_eq!(
        resolved_targets(
            &graph,
            Node {
                file: 0,
                symbol: Some(2)
            },
            "run"
        ),
        vec![(run, GraphEdgeBasis::TypeHint)]
    );
}

#[test]
fn semantic_picks_the_narrowest_symbol_containing_the_line() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        method("Outer", "run").lines(1, 30),
        method("Apply", "run").lines(12, 16),
        func("main").lines(40, 50),
    ];
    facts.calls = vec![method_call(Some(2), Receiver::Other, "run", 45)];
    let mut semantic = SemanticIndex::default();
    semantic.files.insert(
        "crates/a/src/x.rs".to_string(),
        SemanticFile {
            content_hash: "hash".to_string(),
            targets: [(
                (45, 1),
                Some(Target {
                    path: "crates/a/src/x.rs".to_string(),
                    line: 14,
                }),
            )]
            .into_iter()
            .collect(),
        },
    );
    let graph = build_with_semantic(vec![facts], &semantic);
    let narrow = Node {
        file: 0,
        symbol: Some(1),
    };
    assert_eq!(
        resolved_targets(
            &graph,
            Node {
                file: 0,
                symbol: Some(2)
            },
            "run"
        ),
        vec![(narrow, GraphEdgeBasis::Semantic)]
    );
}

#[test]
fn semantic_target_outside_workspace_is_external() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main"), func("other")];
    facts.calls = vec![bare(Some(0), "other", 4)];
    let mut semantic = SemanticIndex::default();
    semantic.files.insert(
        "crates/a/src/x.rs".to_string(),
        SemanticFile {
            content_hash: "hash".to_string(),
            targets: [(
                (4, 1),
                Some(Target {
                    path: "other-workspace/lib.rs".to_string(),
                    line: 3,
                }),
            )]
            .into_iter()
            .collect(),
        },
    );
    let graph = build_with_semantic(vec![facts], &semantic);
    assert!(graph.edges.is_empty());
    assert_eq!(graph.stats[0].external.get(), 1);
}
