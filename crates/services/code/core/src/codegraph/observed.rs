//! Joins recorded runtime traces to the code graph by RPC method name.

use std::collections::{BTreeSet, HashSet};

use windagent_code_api::{GraphEdgeKind, GraphNodeRef};
use windagent_codegraph::facts::ChannelRole;
use windagent_codegraph::graph::{Graph, Node};
use windagent_codegraph::query::Observed;
use windagent_platform::trace::GLOBAL;
use windagent_types::SafeU64;

/// RPC edges the recorded traces confirm.
///
/// A trace knows which method ran, not who called it, so an edge counts only
/// when its method has exactly one caller in the graph. With two or more
/// callers none of them is marked.
pub fn observed(graph: &Graph) -> Observed {
    let mut methods = BTreeSet::new();
    for summary in GLOBAL.summaries() {
        if let Some((_, spans)) = GLOBAL.trace(&summary.trace_id) {
            methods.extend(
                spans
                    .into_iter()
                    .filter(|span| span.category == "rpc")
                    .map(|span| span.name),
            );
        }
    }
    observed_for(graph, methods.iter().map(String::as_str))
}

fn observed_for<'a>(graph: &Graph, methods: impl Iterator<Item = &'a str>) -> Observed {
    methods
        .filter_map(|method| match rpc_edges(graph, method)[..] {
            [edge] => Some(edge),
            _ => None,
        })
        .collect()
}

/// Channel names that mean `method`: the literal itself and its constants.
fn channel_keys<'a>(graph: &'a Graph, method: &'a str) -> HashSet<&'a str> {
    let constants = graph
        .files
        .iter()
        .flat_map(|file| &file.channels)
        .filter(|fact| fact.role == ChannelRole::Name && fact.channel == method)
        .filter_map(|fact| fact.symbol.as_deref());
    std::iter::once(method).chain(constants).collect()
}

/// RPC edges (caller, handler) that request `method`.
fn rpc_edges(graph: &Graph, method: &str) -> Vec<(Node, Node)> {
    let keys = channel_keys(graph, method);
    let mut edges: Vec<(Node, Node)> = graph
        .edges
        .iter()
        .filter(|edge| edge.kind == GraphEdgeKind::Rpc)
        .filter(|edge| {
            graph.files[edge.from.file as usize]
                .channels
                .iter()
                .any(|fact| {
                    fact.role == ChannelRole::Request
                        && fact.line == edge.line
                        && keys.contains(fact.channel.as_str())
                })
        })
        .map(|edge| (edge.from, edge.to))
        .collect();
    edges.sort();
    edges.dedup();
    edges
}

/// The handler of an RPC method, only when the graph names exactly one.
pub fn handler_node(graph: &Graph, method: &str) -> Option<GraphNodeRef> {
    let keys = channel_keys(graph, method);
    let registered = graph
        .files
        .iter()
        .flat_map(|file| &file.channels)
        .any(|fact| fact.role == ChannelRole::Handler && keys.contains(fact.channel.as_str()));
    if !registered {
        return None;
    }
    // The resolver already linked requests to the handler symbol.
    let mut targets: Vec<Node> = rpc_edges(graph, method)
        .into_iter()
        .map(|(_, to)| to)
        .collect();
    targets.sort();
    targets.dedup();
    let [node] = targets[..] else {
        return None;
    };
    let file = &graph.files[node.file as usize];
    let symbol = file.symbols.get(node.symbol? as usize)?;
    Some(GraphNodeRef {
        file: file.path.clone(),
        symbol_id: graph.node_ids.get(&node).cloned(),
        name: symbol.name.clone(),
        line: SafeU64::saturating(u64::from(symbol.start_line)),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use windagent_codegraph::extract::{extract, language_of};

    use super::*;

    fn graph(files: &[(&str, &str)]) -> Graph {
        let facts = files
            .iter()
            .map(|(path, text)| Arc::new(extract(path, language_of(path).expect("language"), text)))
            .collect();
        windagent_codegraph::resolve::build(facts, None)
    }

    const HOST: (&str, &str) = (
        "src/host.rs",
        r#"pub const PING: &str = "demo/ping";

pub fn register(router: &mut Router) {
    router.register(PING, "demo", |ctx, params| Box::pin(ping(ctx, params)));
}

async fn ping(_ctx: Ctx, _params: Value) {}
"#,
    );
    const ONE: (&str, &str) = (
        "ui/one.ts",
        "export function one(host: Host) {\n  return host.call(\"demo/ping\", {});\n}\n",
    );
    const TWO: (&str, &str) = (
        "ui/two.ts",
        "export function two(host: Host) {\n  return host.call(\"demo/ping\", {});\n}\n",
    );

    #[test]
    fn a_method_with_one_caller_is_observed_and_resolves_to_its_handler() {
        let graph = graph(&[HOST, ONE]);
        assert_eq!(observed_for(&graph, ["demo/ping"].into_iter()).len(), 1);
        assert!(observed_for(&graph, ["demo/other"].into_iter()).is_empty());
        let node = handler_node(&graph, "demo/ping").expect("handler");
        assert_eq!(
            (node.file.as_str(), node.name.as_str()),
            ("src/host.rs", "ping")
        );
        assert!(handler_node(&graph, "demo/other").is_none());
    }

    #[test]
    fn a_method_with_two_callers_marks_neither() {
        let graph = graph(&[HOST, ONE, TWO]);
        assert_eq!(rpc_edges(&graph, "demo/ping").len(), 2);
        assert!(observed_for(&graph, ["demo/ping"].into_iter()).is_empty());
        assert!(handler_node(&graph, "demo/ping").is_some());
    }
}
