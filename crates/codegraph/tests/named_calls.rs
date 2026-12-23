//! Whether a list of callers is complete, and what decides it.

mod common;

use std::collections::HashMap;

use common::*;
use windagent_codegraph::facts::*;
use windagent_codegraph::graph::Graph;
use windagent_codegraph::query::{self, NamedCalls, Neighbors, Observed};
use windagent_codegraph::semantic::{SemanticFile, SemanticIndex, Target};
use windagent_protocol::v3::*;

const FILE: &str = "crates/a/src/x.rs";

/// `Store.commit(change)`, called by `save` and `checks`; `other` calls a
/// `commit()` of some library.
fn facts(args: &[&str]) -> FileFacts {
    let mut facts = file(FILE, GraphLanguage::Rust);
    let mut commit = method("Store", "commit").lines(1, 5);
    commit.params = vec![ParamFacts {
        name: "change".into(),
        type_text: Some("Change".into()),
    }];
    facts.symbols = vec![
        commit,
        func("save").lines(10, 15),
        func("checks").lines(20, 25).test(),
        func("other").lines(30, 35),
    ];
    let call = |by: u32, line: u32, args: &[&str]| {
        let mut call = method_call(Some(by), Receiver::Other, "commit", line);
        call.args = args.iter().map(ToString::to_string).collect();
        call
    };
    facts.calls = vec![
        call(1, 12, &["change"]),
        call(2, 22, &["change"]),
        call(3, 32, args),
    ];
    facts
}

/// Type information for the first `lines`.
fn typed(facts: &FileFacts, lines: &[u32]) -> SemanticIndex {
    let targets: HashMap<_, _> = facts
        .calls
        .iter()
        .filter(|call| lines.contains(&call.line))
        .map(|call| {
            let target = Target {
                path: FILE.into(),
                line: 1,
            };
            ((call.line, call.column), Some(target))
        })
        .collect();
    let mut index = SemanticIndex::default();
    index.files.insert(
        FILE.into(),
        SemanticFile {
            content_hash: facts.content_hash.clone(),
            targets,
        },
    );
    index
}

fn callers(graph: &Graph, target: &str, direction: GraphDirection) -> Neighbors {
    let params = CodegraphNeighborsParams {
        workspace_id: ws(),
        target: target.into(),
        direction,
        kinds: Vec::new(),
        depth: None,
        limit: None,
        offset: None,
    };
    query::neighbors_with(graph, sn(1), &params, &Observed::new(), true).expect("neighbors")
}

fn commit_calls(args: &[&str], lines: &[u32]) -> (u64, NamedCalls) {
    let facts = facts(args);
    let semantic = typed(&facts, lines);
    let graph = build_with_semantic(vec![facts], &semantic);
    let found = callers(&graph, &format!("{FILE}#Store.commit"), GraphDirection::In);
    (found.result.total.get(), found.calls.expect("calls"))
}

#[test]
fn a_call_with_too_few_arguments_is_no_caller() {
    let (total, calls) = commit_calls(&[], &[12, 22]);
    assert_eq!(total, 2);
    assert_eq!((calls.typed, calls.syntax), (2, 1));
    assert!(calls.open.is_empty(), "{:?}", calls.open);
}

#[test]
fn a_call_nobody_settled_is_named() {
    let (total, calls) = commit_calls(&["value"], &[12, 22]);
    assert_eq!(total, 3, "the guess stays in the list");
    assert_eq!((calls.typed, calls.syntax), (2, 0));
    assert_eq!(calls.open, [(FILE.to_string(), 32)]);
}

#[test]
fn tests_are_named_and_only_callers_get_an_account() {
    let facts = facts(&[]);
    let semantic = typed(&facts, &[12, 22]);
    let graph = build_with_semantic(vec![facts], &semantic);
    let id = format!("{FILE}#Store.commit");
    let found = callers(&graph, &id, GraphDirection::Both);
    assert_eq!(
        found.test_nodes.into_iter().collect::<Vec<_>>(),
        [format!("{FILE}#checks")]
    );
    assert!(callers(&graph, &id, GraphDirection::Out).calls.is_none());
    assert!(callers(&graph, FILE, GraphDirection::In).calls.is_none());
}

#[test]
fn an_implementation_names_its_trait_method_and_back() {
    let mut facts = file(FILE, GraphLanguage::Rust);
    facts.symbols = vec![
        symbol("Runner", None, GraphSymbolKind::Trait).lines(1, 5),
        method("Runner", "run").lines(3, 3),
        method("Job", "run").in_trait("Runner").lines(6, 9),
    ];
    let graph = build(vec![facts]);
    let related = |name: &str| -> Vec<String> {
        callers(&graph, &format!("{FILE}#{name}"), GraphDirection::In)
            .calls
            .expect("calls")
            .related
            .into_iter()
            .filter_map(|node| node.symbol_id)
            .collect()
    };
    assert_eq!(related("Job.run"), [format!("{FILE}#Runner.run")]);
    assert_eq!(related("Runner.run"), [format!("{FILE}#Job.run")]);
}

#[test]
fn search_understands_an_owner_or_a_module() {
    let mut other = file("crates/a/src/y.rs", GraphLanguage::Rust);
    other.symbols = vec![
        func("commit"),
        func("store_commit_path"),
        method("Shop", "commit"),
    ];
    let graph = build(vec![facts(&[]), other]);
    let first = |query: &str| -> String {
        let params = CodegraphSearchParams {
            workspace_id: ws(),
            query: query.into(),
            limit: None,
        };
        let found = query::search(&graph, sn(1), &params).expect("search");
        found.hits[0].node.symbol_id.clone().expect("symbol")
    };
    let wanted = format!("{FILE}#Store.commit");
    for query in [
        "Store::commit",
        "Store.commit",
        "Store commit",
        "crate::x::Store::commit",
        "crates/a/src/x.rs#Store.commit",
    ] {
        assert_eq!(first(query), wanted, "{query}");
    }
    assert_eq!(first("y::commit"), "crates/a/src/y.rs#commit");
    assert_eq!(
        first("crates/a/src/y.rs#commit"),
        "crates/a/src/y.rs#commit"
    );
}
