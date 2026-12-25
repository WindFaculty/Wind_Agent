mod common;

use common::*;
use windagent_code_api::{
    GraphEdgeBasis, GraphEdgeKind, GraphEdgeStatus, GraphLanguage, GraphSymbolKind,
};
use windagent_codegraph::facts::*;

const RUST: GraphLanguage = GraphLanguage::Rust;
const TS: GraphLanguage = GraphLanguage::Typescript;

#[test]
fn rpc_request_links_to_handler_through_name_constant() {
    let mut ui = file("apps/desktop/src/ipc/client.ts", TS);
    ui.symbols = vec![func("callHost")];
    ui.channels = vec![channel(
        ChannelRole::Request,
        "settings/get",
        None,
        Some(0),
        8,
    )];
    let mut proto = file("crates/example-contract/src/methods/settings.rs", RUST);
    proto.symbols = vec![symbol("SETTINGS_GET", None, GraphSymbolKind::Constant)];
    proto.channels = vec![channel(
        ChannelRole::Name,
        "settings/get",
        Some("SETTINGS_GET"),
        Some(0),
        3,
    )];
    let mut host = file("crates/runtime-host/src/rpc/settings.rs", RUST);
    host.symbols = vec![func("handle_settings_get")];
    host.channels = vec![channel(
        ChannelRole::Handler,
        "SETTINGS_GET",
        Some("handle_settings_get"),
        None,
        20,
    )];
    let graph = build(vec![ui, proto, host]);
    let caller = node(&graph, "apps/desktop/src/ipc/client.ts", "callHost");
    let handler = node(
        &graph,
        "crates/runtime-host/src/rpc/settings.rs",
        "handle_settings_get",
    );
    let edge = graph
        .edges
        .iter()
        .find(|e| e.kind == GraphEdgeKind::Rpc)
        .expect("rpc edge");
    assert_eq!(edge.from, caller);
    assert_eq!(edge.to, handler);
    assert_eq!(edge.basis, GraphEdgeBasis::RpcName);
    assert_eq!(edge.status, GraphEdgeStatus::Resolved);
    assert_eq!(edge.line, 8);
}

#[test]
fn rpc_without_handler_links_to_the_name_constant() {
    let mut ui = file("apps/desktop/src/ipc/client.ts", TS);
    ui.symbols = vec![func("callHost")];
    ui.channels = vec![channel(ChannelRole::Request, "vm/start", None, Some(0), 4)];
    let mut proto = file("crates/example-contract/src/methods/vm.rs", RUST);
    proto.symbols = vec![symbol("VM_START", None, GraphSymbolKind::Constant)];
    proto.channels = vec![channel(
        ChannelRole::Name,
        "vm/start",
        Some("VM_START"),
        None,
        1,
    )];
    let graph = build(vec![ui, proto]);
    let caller = node(&graph, "apps/desktop/src/ipc/client.ts", "callHost");
    let constant = node(
        &graph,
        "crates/example-contract/src/methods/vm.rs",
        "VM_START",
    );
    let edge = graph
        .edges
        .iter()
        .find(|e| e.kind == GraphEdgeKind::Rpc)
        .expect("rpc edge");
    assert_eq!(edge.from, caller);
    assert_eq!(edge.to, constant);
}

#[test]
fn tauri_invoke_links_to_command_handler() {
    let mut ui = file("apps/desktop/src/ipc/tauri.ts", TS);
    ui.symbols = vec![func("greetUser")];
    ui.channels = vec![channel(ChannelRole::Request, "greet", None, Some(0), 6)];
    let mut backend = file("src-tauri/src/commands.rs", RUST);
    backend.symbols = vec![func("greet")];
    backend.channels = vec![channel(
        ChannelRole::Handler,
        "greet",
        Some("greet"),
        Some(0),
        10,
    )];
    let graph = build(vec![ui, backend]);
    let caller = node(&graph, "apps/desktop/src/ipc/tauri.ts", "greetUser");
    let handler = node(&graph, "src-tauri/src/commands.rs", "greet");
    let edge = graph
        .edges
        .iter()
        .find(|e| e.kind == GraphEdgeKind::Rpc)
        .expect("rpc edge");
    assert_eq!(edge.from, caller);
    assert_eq!(edge.to, handler);
    assert_eq!(edge.basis, GraphEdgeBasis::RpcName);
}

#[test]
fn request_without_name_or_handler_draws_no_rpc_edge() {
    let mut ui = file("apps/desktop/src/ipc/client.ts", TS);
    ui.symbols = vec![func("callHost")];
    ui.channels = vec![channel(
        ChannelRole::Request,
        "nothing/here",
        None,
        Some(0),
        4,
    )];
    let graph = build(vec![ui]);
    assert!(graph.edges.iter().all(|e| e.kind != GraphEdgeKind::Rpc));
}

#[test]
fn emit_links_to_subscriber_on_the_same_channel() {
    let mut backend = file("crates/runtime-host/src/rpc/events.rs", RUST);
    backend.symbols = vec![func("tick")];
    backend.channels = vec![channel(ChannelRole::Emit, "vm/tick", None, Some(0), 12)];
    let mut ui = file("apps/desktop/src/ipc/events.ts", TS);
    ui.symbols = vec![func("onTick")];
    ui.channels = vec![channel(ChannelRole::Subscribe, "vm/tick", None, Some(0), 5)];
    let graph = build(vec![backend, ui]);
    let emitter = node(&graph, "crates/runtime-host/src/rpc/events.rs", "tick");
    let subscriber = node(&graph, "apps/desktop/src/ipc/events.ts", "onTick");
    let edge = graph
        .edges
        .iter()
        .find(|e| e.kind == GraphEdgeKind::Emit)
        .expect("emit edge");
    assert_eq!(edge.from, emitter);
    assert_eq!(edge.to, subscriber);
}

#[test]
fn outgoing_edges_follow_call_order_and_incoming_edges_are_indexed() {
    let mut facts = file("crates/a/src/x.rs", RUST);
    facts.symbols = vec![func("main"), func("first"), func("second")];
    facts.calls = vec![bare(Some(0), "second", 3), bare(Some(0), "first", 4)];
    let graph = build(vec![facts]);
    let main = node(&graph, "crates/a/src/x.rs", "main");
    let first = node(&graph, "crates/a/src/x.rs", "first");
    let second = node(&graph, "crates/a/src/x.rs", "second");
    let out = &graph.outgoing[&main];
    assert_eq!(out.len(), 2);
    assert_eq!(graph.edges[out[0] as usize].call, Some(0));
    assert_eq!(graph.edges[out[0] as usize].to, second);
    assert_eq!(graph.edges[out[1] as usize].call, Some(1));
    assert_eq!(graph.edges[out[1] as usize].to, first);
    let inc = &graph.incoming[&first];
    assert_eq!(inc.len(), 1);
    assert_eq!(graph.edges[inc[0] as usize].from, main);
}
