mod common;

use common::*;
use windagent_codegraph::entry_points::{EntryPoint, entry_points};
use windagent_codegraph::facts::*;
use windagent_codegraph::query::{self, QueryError};
use windagent_protocol::v3::*;

const RUST: GraphLanguage = GraphLanguage::Rust;
const TS: GraphLanguage = GraphLanguage::Typescript;
const HOST: &str = "crates/host/src/rpc.rs";
const WORK: &str = "crates/host/src/work.rs";

fn names(points: &[EntryPoint]) -> Vec<&str> {
    points
        .iter()
        .map(|point| point.node.name.as_str())
        .collect()
}

fn via(point: &EntryPoint) -> Vec<&str> {
    point.via.iter().map(|node| node.name.as_str()).collect()
}

/// `save` and `retry` reach `write` through helpers, `list` does not; a test
/// and a startup function reach it too, and `register` only registers.
fn host() -> Vec<FileFacts> {
    let mut proto = file("crates/protocol/src/v3/x.rs", RUST);
    proto.symbols = vec![symbol("X_SAVE", None, GraphSymbolKind::Constant)];
    proto.channels = vec![channel(
        ChannelRole::Name,
        "x/save",
        Some("X_SAVE"),
        Some(0),
        1,
    )];
    let mut rpc = file(HOST, RUST);
    rpc.symbols = vec![
        func("register").lines(1, 10),
        func("save").lines(11, 20),
        func("retry").lines(21, 30),
        func("list").lines(31, 40),
    ];
    rpc.calls = vec![
        bare(Some(0), "save", 2),
        bare(Some(0), "retry", 3),
        bare(Some(0), "list", 4),
        path_call(Some(1), "crate::work", "step", 12),
        path_call(Some(2), "crate::work", "again", 22),
        path_call(Some(3), "crate::work", "read", 32),
    ];
    rpc.channels = vec![
        channel(ChannelRole::Handler, "X_SAVE", Some("save"), Some(0), 2),
        channel(ChannelRole::Handler, "x/retry", Some("retry"), Some(0), 3),
        channel(ChannelRole::Handler, "x/list", Some("list"), Some(0), 4),
    ];
    let mut work = file(WORK, RUST);
    work.symbols = vec![
        func("write").lines(1, 10),
        func("step").lines(11, 20),
        func("again").lines(21, 30),
        func("read").lines(31, 40),
        func("at_startup").lines(41, 50),
        func("checks_write").lines(51, 60).test(),
    ];
    work.calls = vec![
        bare(Some(1), "write", 12),
        bare(Some(2), "step", 22),
        // A cycle must not hang the walk.
        bare(Some(1), "again", 13),
        bare(Some(4), "write", 42),
        bare(Some(5), "write", 52),
    ];
    let mut ui = file("apps/desktop/src/x.ts", TS);
    ui.symbols = vec![func("onSave")];
    ui.channels = vec![channel(ChannelRole::Request, "x/save", None, Some(0), 5)];
    // `#[cfg(test)] mod tests;` in its own file: helpers there are tests too.
    let mut tests = file("crates/host/src/work/tests.rs", RUST);
    tests.symbols = vec![func("helper")];
    tests.calls = vec![path_call(Some(0), "crate::work", "write", 2)];
    vec![proto, rpc, work, ui, tests]
}

#[test]
fn handlers_come_with_their_method_the_way_and_the_sender() {
    let graph = build(host());
    let found = entry_points(&graph, &format!("{WORK}#write")).expect("entry points");
    assert_eq!(names(&found.handlers), ["save", "retry"]);
    assert_eq!(found.handlers[0].channels, ["x/save"]);
    assert_eq!(via(&found.handlers[0]), ["step", "write"]);
    assert_eq!(names_of(&found.handlers[0].senders), ["onSave"]);
    assert_eq!(found.handlers[1].channels, ["x/retry"]);
    assert_eq!(via(&found.handlers[1]), ["again", "step", "write"]);
    assert_eq!(found.handlers[0].status, GraphEdgeStatus::Resolved);
    // Neither the test nor `register` leads here.
    assert_eq!(names(&found.others), ["at_startup"]);
}

fn names_of(nodes: &[GraphNodeRef]) -> Vec<&str> {
    nodes.iter().map(|node| node.name.as_str()).collect()
}

#[test]
fn a_handler_leads_to_itself_and_an_unused_function_to_nothing() {
    let graph = build(host());
    let own = entry_points(&graph, &format!("{HOST}#save")).expect("entry points");
    assert_eq!(names(&own.handlers), ["save"]);
    assert!(own.handlers[0].via.is_empty());
    let unused = entry_points(&graph, &format!("{WORK}#at_startup")).expect("entry points");
    assert!(unused.handlers.is_empty() && unused.others.is_empty());
    assert!(matches!(
        entry_points(&graph, "nowhere.rs#x"),
        Err(QueryError::UnknownTarget { .. })
    ));
}

#[test]
fn a_handler_in_another_file_than_its_registration_is_found() {
    let mut files = host();
    let mut table = file("crates/host/src/table.rs", RUST);
    table.symbols = vec![func("register_more")];
    table.calls = vec![path_call(Some(0), "crate::work", "read", 3)];
    table.channels = vec![channel(
        ChannelRole::Handler,
        "x/read",
        Some("read"),
        Some(0),
        3,
    )];
    files.push(table);
    let graph = build(files);
    let found = entry_points(&graph, &format!("{WORK}#read")).expect("entry points");
    assert_eq!(names(&found.handlers), ["read", "list"]);
    assert!(found.others.is_empty(), "{:?}", names(&found.others));
}

#[test]
fn a_way_through_a_guess_is_uncertain_and_comes_last() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![
        symbol("Runner", None, GraphSymbolKind::Trait).lines(1, 5),
        {
            let mut declared = method("Runner", "run").lines(3, 3);
            declared.signature = "fn run();".to_string();
            declared
        },
        method("Job", "run").in_trait("Runner").lines(6, 9),
        method("Other", "run").in_trait("Runner").lines(10, 12),
        func("dynamic").lines(20, 30),
        func("direct").lines(31, 40),
    ];
    facts.calls = vec![
        typed_call(Some(4), "Runner", "run", 25),
        typed_call(Some(5), "Job", "run", 35),
    ];
    facts.channels = vec![
        channel(ChannelRole::Handler, "x/dynamic", Some("dynamic"), None, 50),
        channel(ChannelRole::Handler, "x/direct", Some("direct"), None, 51),
    ];
    let graph = build(vec![facts]);
    let found = entry_points(&graph, "crates/a/src/x.rs#Job.run").expect("entry points");
    let status: Vec<_> = found
        .handlers
        .iter()
        .map(|point| (point.node.name.as_str(), point.status))
        .collect();
    assert_eq!(
        status.last(),
        Some(&("dynamic", GraphEdgeStatus::Ambiguous))
    );
    assert_eq!(names(&found.handlers).len(), 2);
}

#[test]
fn neighbors_leaves_out_tests_only_when_asked() {
    let graph = build(host());
    let ask = |target: &str, tests: bool| {
        let params = CodegraphNeighborsParams {
            workspace_id: ws(),
            target: format!("{WORK}#{target}"),
            direction: GraphDirection::Both,
            kinds: Vec::new(),
            depth: None,
            limit: None,
            offset: None,
        };
        let (result, hidden) =
            query::neighbors_with(&graph, sn(1), &params, &observed_none(), tests)
                .expect("neighbors");
        (result.total.get(), hidden)
    };
    assert_eq!(ask("write", true), (4, 0));
    assert_eq!(ask("write", false), (2, 2));
    // The test itself still shows what it calls.
    assert_eq!(ask("checks_write", false), (1, 0));
}

fn observed_none() -> query::Observed {
    query::Observed::new()
}
