mod common;

use common::*;
use windagent_code_api::*;
use windagent_codegraph::facts::*;
use windagent_codegraph::query::{self, Observed, QueryError};

const RUST: GraphLanguage = GraphLanguage::Rust;
const TS: GraphLanguage = GraphLanguage::Typescript;

fn step_lines(steps: &[GraphFlowStep]) -> Vec<u64> {
    steps.iter().map(|s| s.call_line.get()).collect()
}

#[test]
fn flow_walks_dfs_in_call_order_with_call_data() {
    let mut main = func("main");
    main.params = vec![
        ParamFacts {
            name: "input".to_string(),
            type_text: Some("u32".to_string()),
        },
        ParamFacts {
            name: "flag".to_string(),
            type_text: None,
        },
    ];
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![main, func("first"), func("leaf"), func("second")];
    let mut first_call = bare(Some(0), "first", 4);
    first_call.control = vec![ControlFacts {
        kind: GraphControlKind::If,
        label: "ready".to_string(),
        line: 3,
    }];
    first_call.awaited = true;
    first_call.args = vec!["x".to_string()];
    first_call.bound_to = Some("value".to_string());
    facts.calls = vec![
        first_call,
        bare(Some(0), "second", 8),
        bare(Some(1), "leaf", 6),
    ];
    let graph = build(vec![facts]);
    let mut observed = Observed::new();
    observed.insert((
        node(&graph, "crates/a/src/x.rs", "main"),
        node(&graph, "crates/a/src/x.rs", "first"),
    ));
    let result = query::flow(
        &graph,
        sn(2),
        &flow_params("crates/a/src/x.rs#main", None, None, None, false),
        &observed,
    )
    .expect("flow");
    assert_eq!(result.snapshot.get(), 2);
    assert_eq!(result.entry.name, "main");
    assert_eq!(result.entry_params, vec!["input: u32", "flag"]);
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["first", "leaf", "second"]);
    assert_eq!(step_lines(&result.steps), vec![4, 6, 8]);
    assert_eq!(result.steps[0].depth.get(), 1);
    assert_eq!(result.steps[1].depth.get(), 2);
    assert_eq!(result.steps[1].parent, Some(sn(0)));
    assert_eq!(result.steps[2].parent, None);
    assert_eq!(result.steps[0].control.len(), 1);
    assert_eq!(result.steps[0].control[0].kind, GraphControlKind::If);
    assert_eq!(result.steps[0].control[0].label, "ready");
    assert_eq!(result.steps[0].control[0].line.get(), 3);
    assert!(result.steps[0].awaited);
    assert_eq!(result.steps[0].args, vec!["x"]);
    assert_eq!(result.steps[0].bound_to.as_deref(), Some("value"));
    assert!(result.steps[0].observed);
    assert!(!result.steps[2].observed);
    assert!(!result.truncated);
}

#[test]
fn flow_shows_external_calls_only_when_requested() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main")];
    let mut external = bare(Some(0), "missing", 4);
    external.args = vec!["y".to_string()];
    facts.calls = vec![external];
    let graph = build(vec![facts]);
    let hidden = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#main", None, None, None, false),
        &empty_observed(),
    )
    .expect("flow");
    assert!(hidden.steps.is_empty());
    let shown = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#main", None, None, None, true),
        &empty_observed(),
    )
    .expect("flow");
    assert_eq!(shown.steps.len(), 1);
    let step = &shown.steps[0];
    assert_eq!(step.stop, Some(GraphFlowStop::External));
    assert_eq!(step.node.name, "missing");
    assert_eq!(step.node.line.get(), 4);
    assert_eq!(step.call_file, "crates/a/src/x.rs");
    assert_eq!(step.args, vec!["y"]);
}

#[test]
fn flow_stops_on_cycle() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a"), func("b")];
    facts.calls = vec![bare(Some(0), "b", 3), bare(Some(1), "a", 4)];
    let graph = build(vec![facts]);
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#a", None, None, None, false),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["b", "a"]);
    assert_eq!(result.steps[0].stop, None);
    assert_eq!(result.steps[1].stop, Some(GraphFlowStop::Cycle));
}

#[test]
fn flow_stops_at_depth() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a"), func("b"), func("c"), func("d")];
    facts.calls = vec![
        bare(Some(0), "b", 3),
        bare(Some(1), "c", 4),
        bare(Some(2), "d", 5),
    ];
    let graph = build(vec![facts]);
    let one = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#a", None, Some(1), None, false),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = one.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["b"]);
    assert_eq!(one.steps[0].stop, Some(GraphFlowStop::Depth));

    let two = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#a", None, Some(2), None, false),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = two.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["b", "c"]);
    assert_eq!(two.steps[0].stop, None);
    assert_eq!(two.steps[1].stop, Some(GraphFlowStop::Depth));
}

#[test]
fn flow_marks_ambiguous_steps_and_does_not_follow_them() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![method("T1", "handle"), method("T2", "handle"), func("main")];
    facts.calls = vec![method_call(Some(2), Receiver::Other, "handle", 5)];
    let graph = build(vec![facts]);
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#main", None, None, None, false),
        &empty_observed(),
    )
    .expect("flow");
    assert_eq!(result.steps.len(), 2);
    for step in &result.steps {
        assert_eq!(step.status, GraphEdgeStatus::Ambiguous);
        assert_eq!(step.stop, Some(GraphFlowStop::Ambiguous));
    }
}

#[test]
fn flow_goal_keeps_only_branches_that_reach_it() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        func("main"),
        func("a"),
        func("target"),
        func("b"),
        func("other"),
    ];
    facts.calls = vec![
        bare(Some(0), "a", 3),
        bare(Some(0), "b", 4),
        bare(Some(1), "target", 5),
        bare(Some(3), "other", 6),
    ];
    let graph = build(vec![facts]);
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(
            "crates/a/src/x.rs#main",
            Some("crates/a/src/x.rs#target"),
            None,
            None,
            false,
        ),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["a", "target"]);
    assert_eq!(result.steps[0].index.get(), 0);
    assert_eq!(result.steps[1].index.get(), 1);
    assert_eq!(result.steps[1].parent, Some(sn(0)));
}

#[test]
fn flow_limit_sets_truncated_and_marks_the_stopped_parent() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main"), func("a"), func("x"), func("y"), func("z")];
    facts.calls = vec![
        bare(Some(0), "a", 3),
        bare(Some(1), "x", 4),
        bare(Some(1), "y", 5),
        bare(Some(1), "z", 6),
    ];
    let graph = build(vec![facts]);
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#main", None, None, Some(2), false),
        &empty_observed(),
    )
    .expect("flow");
    assert!(result.truncated);
    assert_eq!(result.steps.len(), 2);
    assert_eq!(result.steps[0].node.name, "a");
    assert_eq!(result.steps[0].stop, Some(GraphFlowStop::Limit));
    assert_eq!(result.steps[1].node.name, "x");
}

#[test]
fn flow_follows_rpc_edges_into_the_handler() {
    let mut ui = file("apps/desktop/src/ipc/client.ts", TS);
    ui.symbols = vec![func("callHost")];
    ui.channels = vec![channel(ChannelRole::Request, "a/b", None, Some(0), 5)];
    let mut proto = file("crates/example-contract/src/methods/vm.rs", RUST);
    proto.symbols = vec![symbol("CH", None, GraphSymbolKind::Constant)];
    proto.channels = vec![channel(ChannelRole::Name, "a/b", Some("CH"), Some(0), 1)];
    let mut backend = file("crates/runtime-host/src/rpc/vm.rs", RUST);
    backend.symbols = vec![func("handle"), func("leaf")];
    backend.calls = vec![bare(Some(0), "leaf", 8)];
    backend.channels = vec![channel(
        ChannelRole::Handler,
        "CH",
        Some("handle"),
        None,
        20,
    )];
    let graph = build(vec![ui, proto, backend]);
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(
            "apps/desktop/src/ipc/client.ts#callHost",
            None,
            None,
            None,
            false,
        ),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["handle", "leaf"]);
    assert_eq!(result.steps[0].kind, GraphEdgeKind::Rpc);
    assert_eq!(result.steps[0].call_file, "apps/desktop/src/ipc/client.ts");
    assert_eq!(result.steps[0].call_line.get(), 5);
    assert_eq!(result.steps[1].parent, Some(sn(0)));
    assert_eq!(result.steps[1].depth.get(), 2);
}

#[test]
fn flow_rejects_bad_entry_and_bounds() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a")];
    let graph = build(vec![facts]);
    assert!(matches!(
        query::flow(
            &graph,
            sn(1),
            &flow_params("crates/a/src/x.rs", None, None, None, false),
            &empty_observed(),
        ),
        Err(QueryError::InvalidParams(_))
    ));
    assert!(matches!(
        query::flow(
            &graph,
            sn(1),
            &flow_params("missing#x", None, None, None, false),
            &empty_observed(),
        ),
        Err(QueryError::UnknownTarget { .. })
    ));
    for (depth, limit) in [
        (Some(0), None),
        (Some(13), None),
        (None, Some(0)),
        (None, Some(401)),
    ] {
        assert!(matches!(
            query::flow(
                &graph,
                sn(1),
                &flow_params("crates/a/src/x.rs#a", None, depth, limit, false),
                &empty_observed(),
            ),
            Err(QueryError::InvalidParams(_))
        ));
    }
}

#[test]
fn impact_lists_direct_then_indirect_with_proving_paths() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a"), func("b"), func("c")];
    facts.calls = vec![bare(Some(2), "b", 4), bare(Some(1), "a", 5)];
    let graph = build(vec![facts]);
    let result = query::impact(
        &graph,
        sn(4),
        &impact_params(&["crates/a/src/x.rs#a"], None, None),
    )
    .expect("impact");
    assert_eq!(result.changed.len(), 1);
    assert_eq!(result.changed[0].name, "a");
    assert_eq!(result.items.len(), 2);
    assert_eq!(result.total.get(), 2);
    assert!(!result.truncated);

    let direct = &result.items[0];
    assert_eq!(direct.level, GraphImpactLevel::Direct);
    assert_eq!(direct.node.name, "b");
    assert!(direct.certain);
    assert!(!direct.is_test);
    let path: Vec<&str> = direct.path.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(path, vec!["b", "a"]);

    let indirect = &result.items[1];
    assert_eq!(indirect.level, GraphImpactLevel::Indirect);
    assert_eq!(indirect.node.name, "c");
    assert!(indirect.certain);
    let path: Vec<&str> = indirect.path.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(path, vec!["c", "b", "a"]);
}

#[test]
fn impact_marks_ambiguous_edges_uncertain() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![method("T1", "m"), func("b"), func("c")];
    facts.calls = vec![
        method_call(Some(1), Receiver::Other, "m", 4),
        bare(Some(2), "b", 5),
    ];
    let graph = build(vec![facts]);
    let result = query::impact(
        &graph,
        sn(1),
        &impact_params(&["crates/a/src/x.rs#T1.m"], None, None),
    )
    .expect("impact");
    assert_eq!(result.items.len(), 2);
    let direct = &result.items[0];
    assert_eq!(direct.level, GraphImpactLevel::Direct);
    assert_eq!(direct.node.name, "b");
    assert!(!direct.certain);
    let path: Vec<&str> = direct.path.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(path, vec!["b", "m"]);
    let indirect = &result.items[1];
    assert_eq!(indirect.level, GraphImpactLevel::Indirect);
    assert!(!indirect.certain);
    let path: Vec<&str> = indirect.path.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(path, vec!["c", "b", "m"]);
}

#[test]
fn impact_flags_and_separates_tests() {
    let mut x = file("crates/a/src/x.rs", RUST);
    x.symbols = vec![func("a"), func("b")];
    x.calls = vec![bare(Some(1), "a", 4)];
    let mut tests = file("crates/a/src/tests/t.rs", RUST);
    tests.symbols = vec![func("t")];
    tests.calls = vec![path_call(Some(0), "crate::x", "a", 4)];
    let graph = build(vec![x, tests]);
    let result = query::impact(
        &graph,
        sn(1),
        &impact_params(&["crates/a/src/x.rs#a"], None, None),
    )
    .expect("impact");
    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[0].node.name, "b");
    assert!(!result.items[0].is_test);
    assert_eq!(result.items[1].node.name, "t");
    assert!(result.items[1].is_test);
    assert_eq!(result.items[1].level, GraphImpactLevel::Direct);
}

#[test]
fn impact_file_target_aggregates_the_whole_file() {
    let mut f = file("crates/a/src/f.rs", RUST);
    f.symbols = vec![func("a"), func("b")];
    let mut g = file("crates/a/src/g.rs", RUST);
    g.symbols = vec![func("c")];
    g.calls = vec![
        path_call(Some(0), "crate::f", "a", 4),
        path_call(Some(0), "crate::f", "b", 5),
    ];
    let graph = build(vec![f, g]);
    let result = query::impact(
        &graph,
        sn(1),
        &impact_params(&["crates/a/src/f.rs"], None, None),
    )
    .expect("impact");
    assert_eq!(result.changed.len(), 1);
    assert_eq!(result.changed[0].file, "crates/a/src/f.rs");
    assert!(result.changed[0].symbol_id.is_none());
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].node.name, "c");
    assert_eq!(result.items[0].level, GraphImpactLevel::Direct);
}

#[test]
fn impact_respects_depth_limit_and_bounds() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a"), func("b"), func("c"), func("d")];
    facts.calls = vec![
        bare(Some(1), "a", 3),
        bare(Some(2), "b", 4),
        bare(Some(3), "c", 5),
    ];
    let graph = build(vec![facts]);
    let one = query::impact(
        &graph,
        sn(1),
        &impact_params(&["crates/a/src/x.rs#a"], Some(1), None),
    )
    .expect("depth 1");
    assert_eq!(one.items.len(), 1);
    assert_eq!(one.items[0].node.name, "b");
    assert_eq!(one.total.get(), 1);

    let three = query::impact(
        &graph,
        sn(1),
        &impact_params(&["crates/a/src/x.rs#a"], Some(3), None),
    )
    .expect("depth 3");
    let names: Vec<&str> = three.items.iter().map(|i| i.node.name.as_str()).collect();
    assert_eq!(names, vec!["b", "c", "d"]);

    let limited = query::impact(
        &graph,
        sn(1),
        &impact_params(&["crates/a/src/x.rs#a"], Some(3), Some(1)),
    )
    .expect("limit");
    assert_eq!(limited.items.len(), 1);
    assert_eq!(limited.total.get(), 3);
    assert!(limited.truncated);

    for (depth, limit) in [
        (Some(0), None),
        (Some(7), None),
        (None, Some(0)),
        (None, Some(501)),
    ] {
        assert!(matches!(
            query::impact(
                &graph,
                sn(1),
                &impact_params(&["crates/a/src/x.rs#a"], depth, limit),
            ),
            Err(QueryError::InvalidParams(_))
        ));
    }
}

#[test]
fn impact_empty_targets_and_unknown_targets() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("a")];
    let graph = build(vec![facts]);
    let empty = query::impact(&graph, sn(1), &impact_params(&[], None, None)).expect("empty");
    assert!(empty.changed.is_empty());
    assert!(empty.items.is_empty());
    assert_eq!(empty.total.get(), 0);
    assert!(!empty.truncated);
    assert!(matches!(
        query::impact(&graph, sn(1), &impact_params(&["nope"], None, None)),
        Err(QueryError::UnknownTarget { .. })
    ));
}

#[test]
fn flow_goal_is_found_after_hundreds_of_calls_that_do_not_reach_it() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    let mut symbols = vec![func("main")];
    for i in 0..500 {
        symbols.push(func(&format!("leaf_{i}")));
    }
    symbols.push(func("bridge"));
    symbols.push(func("goal"));
    facts.symbols = symbols;
    let mut calls = Vec::new();
    for i in 0..500 {
        calls.push(bare(Some(0), &format!("leaf_{i}"), 10 + i as u32));
    }
    calls.push(bare(Some(0), "bridge", 600));
    calls.push(bare(Some(501), "goal", 601));
    facts.calls = calls;
    let graph = build(vec![facts]);

    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(
            "crates/a/src/x.rs#main",
            Some("crates/a/src/x.rs#goal"),
            None,
            Some(10),
            false,
        ),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["bridge", "goal"]);
    assert!(!result.truncated);
    assert_eq!(result.steps[0].parent, None);
    assert_eq!(result.steps[1].parent, Some(sn(0)));

    let limited = query::flow(
        &graph,
        sn(1),
        &flow_params(
            "crates/a/src/x.rs#main",
            Some("crates/a/src/x.rs#goal"),
            None,
            Some(1),
            false,
        ),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = limited.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["bridge", "goal"]);
    assert_eq!(limited.steps[0].stop, None);
    assert_eq!(limited.steps[1].parent, Some(sn(0)));
    assert!(!limited.truncated);
}

#[test]
fn flow_limit_keeps_shallow_steps_and_returns_dfs_order() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        func("main"),
        func("deep"),
        func("mid"),
        func("bottom"),
        func("shallow"),
    ];
    facts.calls = vec![
        bare(Some(0), "deep", 3),
        bare(Some(0), "shallow", 4),
        bare(Some(1), "mid", 5),
        bare(Some(2), "bottom", 6),
    ];
    let graph = build(vec![facts]);
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#main", None, None, Some(2), false),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["deep", "shallow"]);
    assert_eq!(result.steps[0].stop, Some(GraphFlowStop::Limit));
    assert_eq!(result.steps[0].parent, None);
    assert_eq!(result.steps[1].stop, None);
    assert_eq!(result.steps[1].parent, None);
    assert!(result.truncated);

    let three = query::flow(
        &graph,
        sn(1),
        &flow_params("crates/a/src/x.rs#main", None, None, Some(3), false),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = three.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["deep", "mid", "shallow"]);
    for (index, step) in three.steps.iter().enumerate() {
        assert_eq!(step.index.get(), index as u64);
        if let Some(parent) = step.parent {
            assert!(parent.get() < index as u64);
            assert_eq!(
                three.steps[parent.get() as usize].depth.get() + 1,
                step.depth.get()
            );
        }
    }
    assert_eq!(three.steps[0].stop, None);
    assert_eq!(three.steps[1].stop, Some(GraphFlowStop::Limit));
    assert_eq!(three.steps[2].stop, None);
    assert_eq!(three.steps[1].parent, Some(sn(0)));
    assert_eq!(three.steps[2].parent, None);
    assert!(three.truncated);
}

#[test]
fn flow_goal_is_never_cut_by_the_limit() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main"), func("a"), func("b"), func("target")];
    facts.calls = vec![
        bare(Some(0), "a", 3),
        bare(Some(0), "b", 4),
        bare(Some(1), "target", 5),
        bare(Some(2), "target", 6),
    ];
    let graph = build(vec![facts]);
    let result = query::flow(
        &graph,
        sn(1),
        &flow_params(
            "crates/a/src/x.rs#main",
            Some("crates/a/src/x.rs#target"),
            None,
            Some(2),
            false,
        ),
        &empty_observed(),
    )
    .expect("flow");
    let names: Vec<&str> = result.steps.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, vec!["a", "target"]);
    assert_eq!(result.steps[1].parent, Some(sn(0)));
    assert_eq!(result.steps[0].stop, None);
    assert!(result.truncated);
}

#[test]
fn impact_prefers_an_all_resolved_path_and_sorts_certain_first() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        method("T1", "m"),
        symbol("T1", None, GraphSymbolKind::Struct),
        func("z_uncertain"),
        func("y_certain"),
    ];
    facts.calls = vec![
        method_call(Some(2), Receiver::Other, "m", 10),
        method_call(Some(3), Receiver::Other, "m", 11),
        path_call(Some(3), "T1", "m", 12),
    ];
    let graph = build(vec![facts]);
    let result = query::impact(
        &graph,
        sn(1),
        &impact_params(&["crates/a/src/x.rs#T1.m"], None, None),
    )
    .expect("impact");
    let names: Vec<&str> = result.items.iter().map(|i| i.node.name.as_str()).collect();
    assert_eq!(names, vec!["y_certain", "z_uncertain"]);
    assert_eq!(result.items[0].level, GraphImpactLevel::Direct);
    assert!(result.items[0].certain);
    let path: Vec<&str> = result.items[0]
        .path
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(path, vec!["y_certain", "m"]);
    assert_eq!(result.items[1].level, GraphImpactLevel::Direct);
    assert!(!result.items[1].certain);
    let path: Vec<&str> = result.items[1]
        .path
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(path, vec!["z_uncertain", "m"]);
}

#[test]
fn a_cut_impact_list_keeps_room_for_tests_and_indirect_callers() {
    let mut x = file("crates/a/src/x.rs", RUST);
    // `a`, thirty direct callers, and ten callers of the first one.
    x.symbols = std::iter::once(func("a"))
        .chain((0..30).map(|n| func(&format!("direct{n}"))))
        .chain((0..10).map(|n| func(&format!("indirect{n}"))))
        .collect();
    x.calls = (1..=30)
        .map(|n| bare(Some(n), "a", 4))
        .chain((31..=40).map(|n| bare(Some(n), "direct0", 5)))
        .collect();
    let mut tests = file("crates/a/src/tests/t.rs", RUST);
    tests.symbols = vec![func("t")];
    tests.calls = vec![path_call(Some(0), "crate::x", "a", 4)];
    let graph = build(vec![x, tests]);
    let result = query::impact(
        &graph,
        sn(1),
        &impact_params(&["crates/a/src/x.rs#a"], None, Some(20)),
    )
    .expect("impact");

    let names: Vec<&str> = result.items.iter().map(|i| i.node.name.as_str()).collect();
    let count = |prefix: &str| names.iter().filter(|name| name.starts_with(prefix)).count();
    assert_eq!([count("direct"), count("t"), count("indirect")], [15, 1, 4]);
    assert_eq!(result.total.get(), 41);
    assert!(result.truncated);
}
