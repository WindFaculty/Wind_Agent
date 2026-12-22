mod common;

use common::*;
use windagent_codegraph::facts::*;
use windagent_codegraph::graph::{Graph, Node};
use windagent_codegraph::query;
use windagent_codegraph::semantic::{SemanticFile, SemanticIndex, Target};
use windagent_protocol::v3::*;

const RUST: GraphLanguage = GraphLanguage::Rust;

fn decl(owner: &str, name: &str) -> SymbolFacts {
    let mut sym = method(owner, name);
    sym.signature = format!("fn {name}();");
    sym
}

fn default_method(owner: &str, name: &str) -> SymbolFacts {
    let mut sym = method(owner, name);
    sym.signature = format!("fn {name}()");
    sym
}

fn id_of(graph: &Graph, node: Node) -> String {
    graph.node_ids[&node].clone()
}

fn path_file(entry: &CodegraphFlowResult) -> Vec<String> {
    entry.steps.iter().map(|s| s.node.file.clone()).collect()
}

/// Trait `Runner::run` (no body), impl `Job::run`, callers `dyn_caller` and
/// `concrete_caller`.
fn single_impl_fixture() -> (Graph, Node, Node, Node, Node) {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        symbol("Runner", None, GraphSymbolKind::Trait).lines(1, 20),
        decl("Runner", "run").lines(3, 3),
        method("Job", "run").in_trait("Runner").lines(10, 12),
        func("dyn_caller").lines(20, 30),
        func("concrete_caller").lines(31, 40),
    ];
    facts.calls = vec![
        typed_call(Some(3), "Runner", "run", 25),
        typed_call(Some(4), "Job", "run", 35),
    ];
    // The concrete call resolves to the impl; syntax sees both the impl and
    // the trait default, so pin it with type information.
    let mut semantic = SemanticIndex::default();
    semantic.files.insert(
        "crates/a/src/x.rs".to_string(),
        SemanticFile {
            content_hash: "hash".to_string(),
            targets: [(
                (35, 1),
                Some(Target {
                    path: "crates/a/src/x.rs".to_string(),
                    line: 10,
                }),
            )]
            .into_iter()
            .collect(),
        },
    );
    let graph = build_with_semantic(vec![facts], &semantic);
    let trait_run = trait_run_node(&graph);
    let impl_run = Node {
        file: 0,
        symbol: Some(2),
    };
    let dyn_caller = node(&graph, "crates/a/src/x.rs", "dyn_caller");
    let concrete = node(&graph, "crates/a/src/x.rs", "concrete_caller");
    (graph, trait_run, impl_run, dyn_caller, concrete)
}

fn trait_run_node(_graph: &Graph) -> Node {
    Node {
        file: 0,
        symbol: Some(1),
    }
}

#[test]
fn graph_links_trait_method_and_impl_method_both_ways() {
    let (graph, _, impl_run, _, _) = single_impl_fixture();
    let trait_run = trait_run_node(&graph);
    assert_eq!(graph.implementations.get(&trait_run), Some(&vec![impl_run]));
    assert_eq!(graph.trait_method.get(&impl_run), Some(&vec![trait_run]));
    assert_eq!(graph.implementations.len(), 1);
    assert_eq!(graph.trait_method.len(), 1);
}

#[test]
fn impact_of_impl_adds_trait_callers_as_uncertain_through_the_trait_node() {
    let (graph, _, impl_run, dyn_caller, concrete) = single_impl_fixture();
    let trait_run = trait_run_node(&graph);
    let result = query::impact(
        &graph,
        sn(1),
        &impact_params(&[&id_of(&graph, impl_run)], None, None),
    )
    .expect("impact");
    let names: Vec<&str> = result.items.iter().map(|i| i.node.name.as_str()).collect();
    assert_eq!(names, vec!["concrete_caller", "dyn_caller"]);

    let concrete_item = &result.items[0];
    assert_eq!(
        concrete_item.node.symbol_id.as_deref(),
        Some(id_of(&graph, concrete).as_str())
    );
    assert_eq!(concrete_item.level, GraphImpactLevel::Direct);
    assert!(concrete_item.certain);
    assert_eq!(concrete_item.path.len(), 2);
    assert_eq!(
        concrete_item.path[0].symbol_id.as_deref(),
        Some(id_of(&graph, concrete).as_str())
    );
    assert_eq!(
        concrete_item.path[1].symbol_id.as_deref(),
        Some(id_of(&graph, impl_run).as_str())
    );

    let dyn_item = &result.items[1];
    assert_eq!(
        dyn_item.node.symbol_id.as_deref(),
        Some(id_of(&graph, dyn_caller).as_str())
    );
    assert_eq!(dyn_item.level, GraphImpactLevel::Direct);
    assert!(!dyn_item.certain);
    let ids: Vec<Option<&str>> = dyn_item
        .path
        .iter()
        .map(|r| r.symbol_id.as_deref())
        .collect();
    assert_eq!(
        ids,
        vec![
            Some(id_of(&graph, dyn_caller).as_str()),
            Some(id_of(&graph, trait_run).as_str()),
            Some(id_of(&graph, impl_run).as_str())
        ]
    );
}

#[test]
fn impact_of_trait_method_marks_impls_direct_and_certain_with_trait_in_path() {
    let (graph, _, impl_run, dyn_caller, concrete) = single_impl_fixture();
    let trait_run = trait_run_node(&graph);
    let result = query::impact(
        &graph,
        sn(1),
        &impact_params(&[&id_of(&graph, trait_run)], None, None),
    )
    .expect("impact");
    let names: Vec<&str> = result.items.iter().map(|i| i.node.name.as_str()).collect();
    assert_eq!(names, vec!["run", "dyn_caller", "concrete_caller"]);

    let impl_item = &result.items[0];
    assert_eq!(
        impl_item.node.symbol_id.as_deref(),
        Some(id_of(&graph, impl_run).as_str())
    );
    assert_eq!(impl_item.level, GraphImpactLevel::Direct);
    assert!(impl_item.certain);
    let ids: Vec<Option<&str>> = impl_item
        .path
        .iter()
        .map(|r| r.symbol_id.as_deref())
        .collect();
    assert_eq!(
        ids,
        vec![
            Some(id_of(&graph, impl_run).as_str()),
            Some(id_of(&graph, trait_run).as_str())
        ]
    );

    let dyn_item = &result.items[1];
    assert_eq!(
        dyn_item.node.symbol_id.as_deref(),
        Some(id_of(&graph, dyn_caller).as_str())
    );
    assert_eq!(dyn_item.level, GraphImpactLevel::Direct);
    assert!(dyn_item.certain);
    assert_eq!(dyn_item.path.len(), 2);

    let concrete_item = &result.items[2];
    assert_eq!(
        concrete_item.node.symbol_id.as_deref(),
        Some(id_of(&graph, concrete).as_str())
    );
    assert_eq!(concrete_item.level, GraphImpactLevel::Indirect);
    assert!(concrete_item.certain);
    let ids: Vec<Option<&str>> = concrete_item
        .path
        .iter()
        .map(|r| r.symbol_id.as_deref())
        .collect();
    assert_eq!(
        ids,
        vec![
            Some(id_of(&graph, concrete).as_str()),
            Some(id_of(&graph, impl_run).as_str()),
            Some(id_of(&graph, trait_run).as_str())
        ]
    );
}

#[test]
fn flow_single_impl_continues_into_impl_body_and_keeps_trait_in_goal_path() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        symbol("Runner", None, GraphSymbolKind::Trait).lines(1, 20),
        decl("Runner", "run").lines(3, 3),
        method("Job", "run").in_trait("Runner").lines(10, 15),
        func("helper").lines(16, 18),
        func("dyn_caller").lines(20, 30),
    ];
    facts.calls = vec![
        typed_call(Some(4), "Runner", "run", 25),
        bare(Some(2), "helper", 12),
    ];
    let graph = build(vec![facts]);
    let entry_id = id_of(&graph, node(&graph, "crates/a/src/x.rs", "dyn_caller"));
    let trait_run = trait_run_node(&graph);
    let impl_run = Node {
        file: 0,
        symbol: Some(2),
    };
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(&entry_id, None, None, None, false),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["run", "run", "helper"]);
    assert_eq!(
        result.steps[0].node.symbol_id.as_deref(),
        Some(id_of(&graph, trait_run).as_str())
    );
    let impl_step = &result.steps[1];
    assert_eq!(
        impl_step.node.symbol_id.as_deref(),
        Some(id_of(&graph, impl_run).as_str())
    );
    assert_eq!(impl_step.status, GraphEdgeStatus::Ambiguous);
    assert_eq!(impl_step.stop, None);
    assert_eq!(impl_step.parent, Some(sn(0)));
    assert_eq!(impl_step.depth.get(), 2);
    assert_eq!(result.steps[2].parent, Some(sn(1)));
    assert_eq!(result.steps[2].depth.get(), 3);

    let helper_id = id_of(&graph, node(&graph, "crates/a/src/x.rs", "helper"));
    let goal = query::flow(
        &graph,
        sn(1),
        &flow_params(&entry_id, Some(&helper_id), None, None, false),
        &empty_observed(),
    )
    .expect("flow goal");
    let names: Vec<&str> = goal.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["run", "run", "helper"]);
    assert_eq!(path_file(&goal).len(), 3);
}

#[test]
fn flow_multiple_impls_are_ambiguous_leaves_and_more_than_five_truncates() {
    let mut two = file("crates/a/src/two.rs", RUST);
    two.symbols = vec![
        symbol("Runner", None, GraphSymbolKind::Trait).lines(1, 20),
        decl("Runner", "run").lines(3, 3),
        method("JobA", "run").in_trait("Runner").lines(10, 12),
        method("JobB", "run").in_trait("Runner").lines(13, 15),
        func("dyn_caller").lines(20, 30),
    ];
    two.calls = vec![typed_call(Some(4), "Runner", "run", 25)];
    let graph = build(vec![two]);
    let entry = id_of(&graph, node(&graph, "crates/a/src/two.rs", "dyn_caller"));
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(&entry, None, None, None, false),
        &empty_observed(),
    )
    .expect("flow");
    assert_eq!(result.steps.len(), 3);
    assert!(!result.truncated);
    for step in &result.steps[1..] {
        assert_eq!(step.status, GraphEdgeStatus::Ambiguous);
        assert_eq!(step.stop, Some(GraphFlowStop::Ambiguous));
    }

    let mut many = file("crates/a/src/many.rs", RUST);
    let mut symbols = vec![
        symbol("Runner", None, GraphSymbolKind::Trait).lines(1, 30),
        decl("Runner", "run").lines(3, 3),
    ];
    for i in 0..6 {
        let sym = method(&format!("Job{i}"), "run")
            .in_trait("Runner")
            .lines(10 + i as u32, 11 + i as u32);
        symbols.push(sym);
    }
    symbols.push(func("dyn_caller").lines(40, 50));
    many.symbols = symbols;
    many.calls = vec![typed_call(Some(8), "Runner", "run", 45)];
    let graph = build(vec![many]);
    let entry = id_of(&graph, node(&graph, "crates/a/src/many.rs", "dyn_caller"));
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(&entry, None, None, None, false),
        &empty_observed(),
    )
    .expect("flow");
    assert_eq!(result.steps.len(), 6);
    assert!(result.truncated);
    for step in &result.steps[1..] {
        assert_eq!(step.status, GraphEdgeStatus::Ambiguous);
        assert_eq!(step.stop, Some(GraphFlowStop::Ambiguous));
    }
}

#[test]
fn trait_with_same_name_in_two_crates_picks_the_same_crate_one() {
    let mut a_t = file("crates/a/src/t.rs", RUST);
    a_t.symbols = vec![
        symbol("Handler", None, GraphSymbolKind::Trait).lines(1, 10),
        decl("Handler", "handle").lines(3, 3),
    ];
    let mut a_impl = file("crates/a/src/impls.rs", RUST);
    a_impl.symbols = vec![method("JobA", "handle").in_trait("Handler")];
    let mut b_t = file("crates/b/src/t.rs", RUST);
    b_t.symbols = vec![
        symbol("Handler", None, GraphSymbolKind::Trait).lines(1, 10),
        decl("Handler", "handle").lines(3, 3),
    ];
    let mut b_impl = file("crates/b/src/impls.rs", RUST);
    b_impl.symbols = vec![method("JobB", "handle").in_trait("Handler")];
    let graph = build(vec![a_t, a_impl, b_t, b_impl]);
    let trait_a = node(&graph, "crates/a/src/t.rs", "Handler");
    let method_a = Node {
        file: trait_a.file,
        symbol: Some(1),
    };
    let trait_b = node(&graph, "crates/b/src/t.rs", "Handler");
    let method_b = Node {
        file: trait_b.file,
        symbol: Some(1),
    };
    let job_a = node(&graph, "crates/a/src/impls.rs", "handle");
    let job_b = node(&graph, "crates/b/src/impls.rs", "handle");
    assert_eq!(graph.implementations.get(&method_a), Some(&vec![job_a]));
    assert_eq!(graph.implementations.get(&method_b), Some(&vec![job_b]));
    assert_eq!(graph.trait_method.get(&job_a), Some(&vec![method_a]));
    assert_eq!(graph.trait_method.get(&job_b), Some(&vec![method_b]));
}

#[test]
fn trait_imported_from_another_crate_wins_over_unrelated_same_name() {
    let mut a_t = file("crates/a/src/t.rs", RUST);
    a_t.symbols = vec![
        symbol("Handler", None, GraphSymbolKind::Trait).lines(1, 10),
        decl("Handler", "handle").lines(3, 3),
    ];
    let mut c_t = file("crates/c/src/t.rs", RUST);
    c_t.symbols = vec![
        symbol("Handler", None, GraphSymbolKind::Trait).lines(1, 10),
        decl("Handler", "handle").lines(3, 3),
    ];
    let mut a_lib = file("crates/a/src/lib.rs", RUST);
    a_lib.symbols = vec![func("a_root")];
    let mut b_impl = file("crates/b/src/x.rs", RUST);
    b_impl.symbols = vec![method("JobB", "handle").in_trait("Handler")];
    b_impl.imports = vec![import("windagent_a::t", "Handler", "Handler")];
    let manifests = manifests(&[
        ("crates/a/Cargo.toml", "[package]\nname = \"windagent-a\"\n"),
        (
            "crates/b/Cargo.toml",
            "[package]\nname = \"b\"\n[dependencies]\nwindagent-a = { path = \"../a\" }\n",
        ),
    ]);
    let graph = build_with_manifests(vec![a_t, a_lib, c_t, b_impl], &manifests);
    let trait_a = node(&graph, "crates/a/src/t.rs", "Handler");
    let method_a = Node {
        file: trait_a.file,
        symbol: Some(1),
    };
    let trait_c = node(&graph, "crates/c/src/t.rs", "Handler");
    let method_c = Node {
        file: trait_c.file,
        symbol: Some(1),
    };
    let job = node(&graph, "crates/b/src/x.rs", "handle");
    assert_eq!(graph.trait_method.get(&job), Some(&vec![method_a]));
    assert!(!graph.implementations.contains_key(&method_c));
}

#[test]
fn default_method_with_body_is_followed_and_not_expanded_to_impls() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        symbol("Runner", None, GraphSymbolKind::Trait).lines(1, 30),
        default_method("Runner", "run").lines(3, 8),
        method("Job", "run").in_trait("Runner").lines(10, 15),
        func("helper").lines(16, 18),
        func("dyn_caller").lines(20, 30),
    ];
    facts.calls = vec![
        typed_call(Some(4), "Runner", "run", 25),
        bare(Some(1), "helper", 5),
    ];
    let graph = build(vec![facts]);
    let trait_run = trait_run_node(&graph);
    let impl_run = Node {
        file: 0,
        symbol: Some(2),
    };
    let entry = id_of(&graph, node(&graph, "crates/a/src/x.rs", "dyn_caller"));
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(&entry, None, None, None, false),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["run", "helper"]);
    assert!(
        result
            .steps
            .iter()
            .all(|s| s.node.symbol_id.as_deref() != Some(id_of(&graph, impl_run).as_str()))
    );

    let impact = query::impact(
        &graph,
        sn(1),
        &impact_params(&[&id_of(&graph, trait_run)], None, None),
    )
    .expect("impact");
    assert_eq!(
        impact.items[0].node.symbol_id.as_deref(),
        Some(id_of(&graph, impl_run).as_str())
    );
    assert_eq!(impact.items[0].level, GraphImpactLevel::Direct);
    assert!(impact.items[0].certain);
}

#[test]
fn external_trait_impls_are_ignored() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        symbol("X", None, GraphSymbolKind::Struct),
        method("X", "fmt").in_trait("Display"),
        func("main"),
    ];
    facts.calls = vec![typed_call(Some(2), "X", "fmt", 5)];
    let graph = build(vec![facts]);
    assert!(graph.implementations.is_empty());
    assert!(graph.trait_method.is_empty());
    let target = id_of(
        &graph,
        Node {
            file: 0,
            symbol: Some(1),
        },
    );
    let result =
        query::impact(&graph, sn(1), &impact_params(&[&target], None, None)).expect("impact");
    assert_eq!(result.items.len(), 1);
    assert!(result.items[0].certain);
}

#[test]
fn trait_impl_cycle_stops_at_cycle_without_hanging() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        symbol("Runner", None, GraphSymbolKind::Trait).lines(1, 20),
        decl("Runner", "run").lines(3, 3),
        method("Job", "run").in_trait("Runner").lines(10, 15),
        func("dyn_caller").lines(20, 30),
    ];
    facts.calls = vec![
        typed_call(Some(3), "Runner", "run", 25),
        typed_call(Some(2), "Runner", "run", 12),
    ];
    let graph = build(vec![facts]);
    let entry = id_of(&graph, node(&graph, "crates/a/src/x.rs", "dyn_caller"));
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(&entry, None, None, None, false),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["run", "run", "run"]);
    assert_eq!(result.steps[2].stop, Some(GraphFlowStop::Cycle));
    let impact = query::impact(
        &graph,
        sn(1),
        &impact_params(&[&id_of(&graph, trait_run_node(&graph))], None, None),
    )
    .expect("impact");
    assert!(impact.items.len() >= 2);
}

#[test]
fn inspect_and_neighbors_do_not_see_synthetic_trait_edges() {
    let (graph, _, impl_run, dyn_caller, concrete) = single_impl_fixture();
    let trait_run = trait_run_node(&graph);
    let edge_count = graph.edges.len();

    let inspected = query::inspect(
        &graph,
        sn(1),
        &inspect_params(&id_of(&graph, trait_run)),
        &empty_observed(),
    )
    .expect("inspect");
    assert_eq!(inspected.incoming_total.get(), 1);
    assert_eq!(inspected.outgoing_total.get(), 0);
    let inspected_impl = query::inspect(
        &graph,
        sn(1),
        &inspect_params(&id_of(&graph, impl_run)),
        &empty_observed(),
    )
    .expect("inspect impl");
    assert_eq!(inspected_impl.incoming_total.get(), 1);
    assert_eq!(inspected_impl.outgoing_total.get(), 0);

    let neighbors = query::neighbors(
        &graph,
        sn(1),
        &neighbors_params(
            &id_of(&graph, impl_run),
            GraphDirection::In,
            Vec::new(),
            None,
            None,
            None,
        ),
        &empty_observed(),
    )
    .expect("neighbors");
    assert_eq!(neighbors.total.get(), 1);
    assert_eq!(
        neighbors.edges[0].from.symbol_id.as_deref(),
        Some(id_of(&graph, concrete).as_str())
    );
    assert_ne!(
        neighbors.edges[0].from.symbol_id.as_deref(),
        Some(id_of(&graph, dyn_caller).as_str())
    );
    assert_eq!(graph.edges.len(), edge_count);
}
