//! `code_graph` against a fake index service.

use windagent_agent_testkit as common;

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent::session::Session;
use windagent_agent_api::code_graph::{
    CodeGraphAnswer, CodeGraphError, CodeGraphReply, CodeGraphRequest, CodeGraphService,
    CodeGraphToolMode, EntryPoint, NamedCalls,
};
use windagent_agent_api::tool::{ToolContext, ToolOutcome, ToolProfile};
use windagent_code_api::{
    CodegraphFlowResult, CodegraphImpactResult, CodegraphInspectResult, CodegraphNeighborsResult,
    CodegraphSearchResult, GraphBoundary, GraphEdge, GraphEdgeBasis, GraphEdgeKind,
    GraphEdgeStatus, GraphFile, GraphFlowStep, GraphFlowStop, GraphImpactItem, GraphImpactLevel,
    GraphLanguage, GraphNodeRef, GraphSearchHit, GraphSymbol, GraphSymbolKind,
};
use windagent_gateway::{
    DecisionAnswer, DecisionClient, DecisionError, DecisionRequest, DecisionResult,
};
use windagent_gateway_api::DecisionBackend;
use windagent_session_api::ContentBlock;
use windagent_types::{SafeU64, ToolCallId, TurnId};
use windagent_workspace_api::Workspace;

fn n(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

fn node(file: &str, name: &str, line: u64) -> GraphNodeRef {
    GraphNodeRef {
        file: file.into(),
        symbol_id: Some(format!("{file}#{name}")),
        name: name.into(),
        line: n(line),
    }
}

fn edge(from: GraphNodeRef, to: GraphNodeRef, line: u64, status: GraphEdgeStatus) -> GraphEdge {
    GraphEdge {
        from,
        to,
        kind: GraphEdgeKind::Call,
        status,
        basis: GraphEdgeBasis::Import,
        line: n(line),
        snippet: String::new(),
        observed: false,
    }
}

fn symbol(file: &str, name: &str, start: u64, end: u64) -> GraphSymbol {
    GraphSymbol {
        id: format!("{file}#{name}"),
        name: name.into(),
        owner: None,
        kind: GraphSymbolKind::Function,
        start_line: n(start),
        end_line: n(end),
        signature: format!("fn {name}()"),
        exported: true,
        is_test: false,
    }
}

fn neighbors_reply(result: CodegraphNeighborsResult) -> CodeGraphReply {
    CodeGraphReply::Neighbors {
        result,
        hidden_tests: 0,
        test_nodes: HashSet::new(),
        calls: None,
    }
}

#[derive(Default)]
struct Fake {
    /// Answers `neighbors` with two callers and this account of the calls.
    callers: Option<NamedCalls>,
    /// Symbol names per search; `.env` entries must never reach the model.
    hits: Vec<(&'static str, &'static str)>,
    down: bool,
    seen: Mutex<Vec<String>>,
    fresh: Mutex<Vec<Vec<String>>>,
    hang_fresh: bool,
    fresh_ok: Option<bool>,
    fresh_query: Option<bool>,
    flow_ambiguous: bool,
    flow_limits: Mutex<Vec<Option<u64>>>,
    neighbor_test: bool,
    hidden_tests: u64,
    entries: Vec<EntryPoint>,
    inspect_test_symbol: bool,
}

impl CodeGraphService for Fake {
    fn query<'a>(
        &'a self,
        _workspace: &'a dyn Workspace,
        request: CodeGraphRequest,
    ) -> BoxFuture<'a, Result<CodeGraphAnswer, CodeGraphError>> {
        Box::pin(async move {
            if self.down {
                return Err(CodeGraphError::Unavailable("still indexing".into()));
            }
            let a = || node("src/a.rs", "alpha", 3);
            let secret = || node(".env", "SECRET_NAME", 1);
            let reply = match request {
                CodeGraphRequest::Search(p) => {
                    self.seen
                        .lock()
                        .unwrap()
                        .push(format!("search {}", p.query));
                    let limit = p.limit.map_or(20, |l| l.get() as usize);
                    CodeGraphReply::Search(CodegraphSearchResult {
                        snapshot: n(1),
                        hits: self
                            .hits
                            .iter()
                            .take(limit)
                            .map(|(file, name)| GraphSearchHit {
                                node: node(file, name, 1),
                                kind: Some(GraphSymbolKind::Function),
                                boundary: GraphBoundary::Backend,
                                score: n(1),
                                reason: "name".into(),
                            })
                            .collect(),
                        total: n(self.hits.len() as u64),
                    })
                }
                CodeGraphRequest::Inspect(p) => {
                    self.seen
                        .lock()
                        .unwrap()
                        .push(format!("inspect {}", p.target));
                    if p.target.contains("nope") {
                        return Err(CodeGraphError::UnknownTarget {
                            target: p.target,
                            suggestions: vec!["src/a.rs#alpha".into(), ".env#SECRET_NAME".into()],
                        });
                    }
                    let mut symbols = vec![
                        symbol("src/a.rs", "outer", 1, 40),
                        symbol("src/a.rs", "alpha", 3, 9),
                    ];
                    if self.inspect_test_symbol {
                        let mut checked = symbol("src/a.rs", "checked", 11, 12);
                        checked.is_test = true;
                        symbols.push(checked);
                    }
                    symbols.retain(|s| !p.target.contains('#') || s.id == p.target);
                    let mut incoming: Vec<GraphEdge> = (0..12)
                        .map(|i| {
                            edge(
                                node("src/b.rs", "beta", i),
                                a(),
                                i + 1,
                                GraphEdgeStatus::Resolved,
                            )
                        })
                        .collect();
                    if self.inspect_test_symbol {
                        incoming.insert(
                            0,
                            edge(
                                node("tests/t.rs", "check", 1),
                                a(),
                                20,
                                GraphEdgeStatus::Resolved,
                            ),
                        );
                    }
                    let incoming_total = if self.inspect_test_symbol { 13 } else { 12 };
                    CodeGraphReply::Inspect(Box::new(CodegraphInspectResult {
                        snapshot: n(1),
                        file: GraphFile {
                            path: "src/a.rs".into(),
                            language: GraphLanguage::Rust,
                            boundary: GraphBoundary::Backend,
                            lines: n(40),
                            symbols: n(symbols.len() as u64),
                            partial: false,
                        },
                        symbols,
                        incoming,
                        outgoing: vec![edge(a(), secret(), 4, GraphEdgeStatus::Resolved)],
                        incoming_total: n(incoming_total),
                        outgoing_total: n(1),
                    }))
                }
                CodeGraphRequest::Neighbors { params: p, tests } => {
                    let hidden_tests = if tests { 0 } else { self.hidden_tests };
                    let offset = p.offset.map_or(0, |o| o.get());
                    self.seen
                        .lock()
                        .unwrap()
                        .push(format!("neighbors {} offset {offset}", p.target));
                    if let Some(calls) = &self.callers {
                        let to = node("src/b.rs", "Beta.run", 9);
                        return Ok(CodeGraphAnswer {
                            reply: CodeGraphReply::Neighbors {
                                result: CodegraphNeighborsResult {
                                    snapshot: n(1),
                                    edges: vec![
                                        edge(a(), to.clone(), 5, GraphEdgeStatus::Resolved),
                                        edge(
                                            node("src/c.rs", "checks", 1),
                                            to,
                                            7,
                                            GraphEdgeStatus::Resolved,
                                        ),
                                    ],
                                    total: n(2),
                                    next_offset: None,
                                },
                                hidden_tests,
                                test_nodes: HashSet::from(["src/c.rs#checks".to_string()]),
                                calls: Some(calls.clone()),
                            },
                            semantic_stale: false,
                        });
                    }
                    if p.target.contains("hidden") {
                        return Ok(CodeGraphAnswer {
                            reply: neighbors_reply(CodegraphNeighborsResult {
                                snapshot: n(1),
                                edges: vec![
                                    edge(a(), secret(), 5, GraphEdgeStatus::Resolved),
                                    edge(a(), secret(), 6, GraphEdgeStatus::Resolved),
                                ],
                                total: n(9),
                                next_offset: Some(n(2)),
                            }),
                            semantic_stale: false,
                        });
                    }
                    let maybe = GraphEdgeStatus::Ambiguous;
                    let mut edges = vec![
                        edge(a(), node("src/b.rs", "run", 1), 5, maybe),
                        edge(a(), node("src/c.rs", "run", 1), 5, maybe),
                        edge(a(), secret(), 6, GraphEdgeStatus::Resolved),
                    ];
                    if self.neighbor_test {
                        edges.push(edge(
                            a(),
                            node("tests/t.rs", "check", 1),
                            7,
                            GraphEdgeStatus::Resolved,
                        ));
                    }
                    CodeGraphReply::Neighbors {
                        result: CodegraphNeighborsResult {
                            snapshot: n(1),
                            edges,
                            total: n(9),
                            next_offset: Some(n(3)),
                        },
                        hidden_tests,
                        test_nodes: HashSet::new(),
                        calls: None,
                    }
                }
                CodeGraphRequest::Flow(p) => {
                    let goal = p.goal.as_deref();
                    self.seen.lock().unwrap().push(format!(
                        "flow {} depth {}{}",
                        p.entry,
                        p.depth.map_or(0, |d| d.get()),
                        goal.map(|g| format!(" to {g}")).unwrap_or_default()
                    ));
                    self.flow_limits
                        .lock()
                        .unwrap()
                        .push(p.limit.map(|l| l.get()));
                    let ambiguous = self.flow_ambiguous;
                    let step = |index, parent: Option<u64>, depth, to| GraphFlowStep {
                        index: n(index),
                        parent: parent.map(n),
                        depth: n(depth),
                        node: to,
                        call_file: "src/a.rs".into(),
                        call_line: n(5 + index),
                        kind: GraphEdgeKind::Call,
                        status: if ambiguous && index == 0 {
                            GraphEdgeStatus::Ambiguous
                        } else {
                            GraphEdgeStatus::Resolved
                        },
                        control: Vec::new(),
                        awaited: false,
                        args: Vec::new(),
                        bound_to: None,
                        stop: (depth == 2).then_some(GraphFlowStop::Depth),
                        observed: false,
                    };
                    CodeGraphReply::Flow(CodegraphFlowResult {
                        snapshot: n(1),
                        entry: a(),
                        entry_params: Vec::new(),
                        steps: if goal == Some("src/z.rs") {
                            Vec::new()
                        } else {
                            vec![
                                step(0, None, 1, node("src/b.rs", "beta", 1)),
                                step(1, Some(0), 2, node("src/c.rs", "gamma", 1)),
                            ]
                        },
                        truncated: true,
                    })
                }
                CodeGraphRequest::EntryPoints(target) => {
                    self.seen
                        .lock()
                        .unwrap()
                        .push(format!("entry_points {target}"));
                    CodeGraphReply::EntryPoints(self.entries.clone())
                }
                CodeGraphRequest::Impact(p) => {
                    self.seen
                        .lock()
                        .unwrap()
                        .push(format!("impact {:?}", p.targets));
                    CodeGraphReply::Impact(CodegraphImpactResult {
                        snapshot: n(1),
                        changed: vec![a()],
                        items: vec![GraphImpactItem {
                            node: node("src/b.rs", "beta", 7),
                            level: GraphImpactLevel::Direct,
                            is_test: true,
                            certain: false,
                            path: vec![node("src/b.rs", "beta", 7), a()],
                        }],
                        total: n(1),
                        truncated: false,
                    })
                }
            };
            Ok(CodeGraphAnswer {
                reply,
                semantic_stale: false,
            })
        })
    }

    fn ensure_fresh<'a>(
        &'a self,
        _workspace: &'a dyn Workspace,
        paths: Vec<String>,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            self.fresh.lock().unwrap().push(paths);
            if self.hang_fresh {
                std::future::pending::<()>().await;
            }
            self.fresh_ok.unwrap_or(true)
        })
    }

    fn query_fresh<'a>(
        &'a self,
        workspace: &'a dyn Workspace,
        request: CodeGraphRequest,
        _paths: Vec<String>,
    ) -> BoxFuture<'a, Result<(CodeGraphAnswer, Option<bool>), CodeGraphError>> {
        Box::pin(async move {
            let answer = self.query(workspace, request).await?;
            Ok((answer, self.fresh_query))
        })
    }
}

async fn setup(fake: Arc<Fake>, mode: CodeGraphToolMode) -> (Fixture, Arc<Session>) {
    let fixture = fixture(&[("src/a.rs", "fn alpha() {}\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_code_graph_service(fake, mode);
    (fixture, session)
}

async fn call(session: &Arc<Session>, args: Value) -> ToolOutcome {
    let tool = session.tool("code_graph").unwrap().expect("registered");
    let ctx = ToolContext {
        session: session.clone(),
        workspace: session.workspace().clone(),
        turn_id: TurnId::from("turn"),
        tool_call_id: ToolCallId::from("call"),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: None,
    };
    tool.execute(&ctx, args).await
}

async fn text(session: &Arc<Session>, args: Value) -> String {
    let outcome = call(session, args).await;
    assert!(!outcome.is_error, "{}", outcome.text);
    outcome.text
}

#[tokio::test]
async fn disabled_leaves_the_advertised_tools_byte_identical() {
    let fixture = fixture(&[]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let dump = |s: &Session| format!("{:?}", s.tool_specs().unwrap());
    let before = dump(&session);
    session.set_code_graph_service(Arc::new(Fake::default()), CodeGraphToolMode::Off);
    assert_eq!(dump(&session), before);
    assert!(session.code_graph_service().is_none());
    assert!(!before.contains("code_graph"));

    session.set_code_graph_service(Arc::new(Fake::default()), CodeGraphToolMode::Tool);
    let specs = session.tool_specs().unwrap();
    let spec = specs.iter().find(|s| s.name == "code_graph").expect("spec");
    assert!(spec.description.split_whitespace().count() <= 90);
    assert!(!spec.parameters.to_string().contains("intent"));
    let schema = spec.parameters.to_string();
    println!("description: {}", spec.description);
    println!("schema: {schema}");
    println!("bytes: {}", spec.description.len() + schema.len());
    let registry = session.tool_registry().unwrap();
    for profile in [ToolProfile::Autonomous, ToolProfile::Review] {
        assert!(
            registry
                .specs_for(profile)
                .iter()
                .any(|s| s.name == "code_graph"),
            "{profile:?}"
        );
    }
}

#[test]
fn environment_overrides_the_setting() {
    use CodeGraphToolMode::{Decide, Off, Tool};
    assert_eq!(CodeGraphToolMode::resolve(None, false), Off);
    assert_eq!(CodeGraphToolMode::resolve(None, true), Tool);
    assert_eq!(CodeGraphToolMode::resolve(Some("off"), true), Off);
    assert_eq!(CodeGraphToolMode::resolve(Some("decide"), false), Decide);
    assert_eq!(CodeGraphToolMode::resolve(Some("junk"), false), Off);
}

#[tokio::test]
async fn each_action_answers_in_one_line_per_item() {
    let fake = Arc::new(Fake {
        hits: vec![("src/a.rs", "alpha"), (".env", "SECRET_NAME")],
        ..Fake::default()
    });
    let (_fixture, session) = setup(fake.clone(), CodeGraphToolMode::Tool).await;

    let search = text(&session, json!({"action": "search", "query": "alpha"})).await;
    assert_eq!(
        search,
        "1 matches, showing 1, index ready\nsrc/a.rs#alpha:1  function  (name)\n"
    );

    let inspect = text(
        &session,
        json!({"action": "inspect", "id": "src/a.rs#alpha"}),
    )
    .await;
    assert!(
        inspect.contains("src/a.rs#alpha:3-9  function  fn alpha()"),
        "{inspect}"
    );
    assert!(inspect.contains("incoming 12, outgoing 1"), "{inspect}");
    assert_eq!(
        inspect.matches(" -> src/a.rs#alpha:3").count(),
        8,
        "{inspect}"
    );
    assert!(!inspect.contains("SECRET_NAME"), "{inspect}");

    let near = text(
        &session,
        json!({"action": "neighbors", "id": "src/a.rs#alpha"}),
    )
    .await;
    assert!(
        near.starts_with("9 edges, showing 1, index ready\n"),
        "{near}"
    );
    assert!(
        near.contains("src/a.rs#alpha:5 -> src/b.rs#run:1 | src/c.rs#run:1  [maybe]"),
        "{near}"
    );
    assert!(near.ends_with("more: repeat with cursor=3\n"), "{near}");
    assert!(!near.contains("SECRET_NAME"), "{near}");
    text(
        &session,
        json!({"action": "neighbors", "id": "src/a.rs#alpha", "cursor": 3}),
    )
    .await;
    assert_eq!(
        fake.seen.lock().unwrap().last().unwrap(),
        "neighbors src/a.rs#alpha offset 3"
    );

    let flow = text(&session, json!({"action": "flow", "id": "src/a.rs#alpha"})).await;
    assert!(
        flow.contains("\nsrc/a.rs#alpha:5 -> src/b.rs#beta:1\n"),
        "{flow}"
    );
    assert!(
        flow.contains("\n  src/a.rs:6  beta -> src/c.rs#gamma:1 (depth limit)\n"),
        "{flow}"
    );
    assert!(flow.contains("deeper steps left out"), "{flow}");
    assert!(!flow.contains("cursor="), "{flow}");

    let impact = text(&session, json!({"action": "impact"})).await;
    assert!(impact.contains("changed: src/a.rs#alpha:3"), "{impact}");
    assert!(
        impact.contains("src/b.rs#beta:7  direct test [maybe]  via beta -> src/a.rs#alpha:3"),
        "{impact}"
    );
    assert_eq!(fake.seen.lock().unwrap().last().unwrap(), "impact []");
}

#[tokio::test]
async fn flow_can_aim_at_a_goal_and_says_when_it_is_out_of_reach() {
    let fake = Arc::new(Fake::default());
    let (_fixture, session) = setup(fake.clone(), CodeGraphToolMode::Tool).await;
    let args =
        |goal: &str| json!({"action": "flow", "id": "src/a.rs#alpha", "goal": goal, "depth": 2});
    let found = text(&session, args("src/c.rs#gamma")).await;
    assert!(found.contains("beta -> src/c.rs#gamma"), "{found}");
    assert_eq!(
        fake.seen.lock().unwrap().last().unwrap(),
        "flow src/a.rs#alpha depth 2 to src/c.rs#gamma"
    );
    let missed = text(&session, args("src/z.rs")).await;
    assert!(
        missed.contains("src/z.rs is not reached from src/a.rs#alpha within depth 2"),
        "{missed}"
    );
}

#[tokio::test]
async fn flow_may_go_deeper_than_its_default() {
    let fake = Arc::new(Fake::default());
    let (_fixture, session) = setup(fake.clone(), CodeGraphToolMode::Tool).await;
    for (asked, used) in [(7, 7), (99, 8)] {
        text(
            &session,
            json!({"action": "flow", "id": "src/a.rs#alpha", "depth": asked}),
        )
        .await;
        assert_eq!(
            *fake.seen.lock().unwrap().last().unwrap(),
            format!("flow src/a.rs#alpha depth {used}")
        );
    }
}

#[tokio::test]
async fn flow_marks_maybe_steps_with_a_legend_and_omits_it_on_certain_steps() {
    let fake = Arc::new(Fake {
        flow_ambiguous: true,
        ..Fake::default()
    });
    let (_fixture, session) = setup(fake, CodeGraphToolMode::Tool).await;
    let flow = text(&session, json!({"action": "flow", "id": "src/a.rs#alpha"})).await;
    let first = flow.lines().next().expect("first line");
    assert!(
        first.contains("steps marked maybe are guesses"),
        "legend on first line: {flow}"
    );
    assert!(
        flow.lines()
            .any(|line| line.contains("#alpha:5 -> src/b.rs#beta") && line.ends_with("[maybe]")),
        "{flow}"
    );
    assert!(
        flow.lines()
            .any(|line| line.contains("beta -> src/c.rs#gamma") && !line.contains("[maybe]")),
        "{flow}"
    );
}

#[tokio::test]
async fn flow_requests_only_what_it_shows_and_rejects_cursor() {
    let fake = Arc::new(Fake::default());
    let (_fixture, session) = setup(fake.clone(), CodeGraphToolMode::Tool).await;
    text(&session, json!({"action": "flow", "id": "src/a.rs#alpha"})).await;
    text(
        &session,
        json!({"action": "flow", "id": "src/a.rs#alpha", "limit": 7}),
    )
    .await;
    assert_eq!(*fake.flow_limits.lock().unwrap(), vec![Some(40), Some(7)]);
    let outcome = call(
        &session,
        json!({"action": "flow", "id": "src/a.rs#alpha", "cursor": 0}),
    )
    .await;
    assert!(outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("cursor is not supported for flow"),
        "{}",
        outcome.text
    );
}

#[tokio::test]
async fn neighbors_and_inspect_mark_test_lines() {
    let fake = Arc::new(Fake {
        neighbor_test: true,
        inspect_test_symbol: true,
        ..Fake::default()
    });
    let (_fixture, session) = setup(fake, CodeGraphToolMode::Tool).await;
    let near = text(
        &session,
        json!({"action": "neighbors", "id": "src/a.rs#alpha"}),
    )
    .await;
    assert!(
        near.lines()
            .any(|line| line.contains("tests/t.rs") && line.ends_with(" test")),
        "{near}"
    );
    assert!(
        near.lines()
            .any(|line| line.contains("src/b.rs") && !line.ends_with(" test")),
        "{near}"
    );
    let inspect = text(&session, json!({"action": "inspect", "id": "src/a.rs"})).await;
    assert!(
        inspect
            .lines()
            .any(|line| line.contains("#checked:") && line.ends_with(" test")),
        "{inspect}"
    );
    assert!(
        inspect
            .lines()
            .any(|line| line.contains("tests/t.rs") && line.ends_with(" test")),
        "{inspect}"
    );
}

#[tokio::test]
async fn neighbors_says_how_many_test_edges_it_left_out() {
    let fake = Arc::new(Fake {
        hidden_tests: 4,
        ..Fake::default()
    });
    let (_fixture, session) = setup(fake, CodeGraphToolMode::Tool).await;
    let ask = |extra: Value| {
        let mut args = json!({"action": "neighbors", "id": "src/a.rs#alpha"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        args
    };
    let plain = text(&session, ask(json!({}))).await;
    assert!(
        plain.contains("4 edges of test code (tests/, #[cfg(test)]) left out; tests=true"),
        "{plain}"
    );
    let with_tests = text(&session, ask(json!({"tests": true}))).await;
    assert!(!with_tests.contains("left out"), "{with_tests}");
}

#[tokio::test]
async fn callers_come_with_full_names_test_marks_and_whether_any_is_missing() {
    let ask = |calls: NamedCalls| async move {
        let fake = Arc::new(Fake {
            callers: Some(calls),
            ..Fake::default()
        });
        let (_fixture, session) = setup(fake, CodeGraphToolMode::Tool).await;
        text(
            &session,
            json!({"action": "neighbors", "id": "src/b.rs#Beta.run:9", "tests": true}),
        )
        .await
    };
    let complete = NamedCalls {
        name: "run".into(),
        typed: 7,
        related: vec![node("src/t.rs", "Runner.run", 2)],
        ..NamedCalls::default()
    };
    let out = ask(complete.clone()).await;
    assert_eq!(
        out,
        "2 edges, showing 2, index ready\n\
         callers of src/b.rs#Beta.run\n\
         7 Rust calls are written run(..), tests included: all type-checked, so no caller is missing here\n\
         same trait method, with callers of its own: src/t.rs#Runner.run\n\
         src/a.rs#alpha:5  [syntax]\n\
         src/c.rs#checks:7  [syntax] test\n"
    );

    let few = ask(NamedCalls {
        syntax: 2,
        open: vec![("src/x.rs".into(), 4), (".env".into(), 1)],
        ..complete.clone()
    })
    .await;
    assert!(
        few.contains("7 type-checked, 2 clear from syntax, 2 not settled: src/x.rs:4 and more"),
        "{few}"
    );
    assert!(!few.contains(".env") && !few.contains("missing"), "{few}");

    let one = ask(NamedCalls {
        open: vec![("src/x.rs".into(), 4)],
        ..complete.clone()
    })
    .await;
    assert!(
        one.contains("1 not settled: src/x.rs:4; no other caller can be missing"),
        "{one}"
    );

    // Without type information syntax alone promises nothing.
    let syntax_only = ask(NamedCalls {
        typed: 0,
        syntax: 7,
        ..complete
    })
    .await;
    assert!(!syntax_only.contains("missing"), "{syntax_only}");
}

#[tokio::test]
async fn entry_points_name_the_method_the_way_and_the_senders() {
    let point = |name: &str, file: &str, channels: &[&str], basis| EntryPoint {
        node: node(file, name, 4),
        channels: channels.iter().map(ToString::to_string).collect(),
        via: vec![node("src/b.rs", "beta", 1), node("src/a.rs", "alpha", 3)],
        status: GraphEdgeStatus::Resolved,
        basis,
        senders: (0..channels.len() * 5)
            .map(|i| node("ui/x.ts", &format!("send{i}"), 1))
            .collect(),
    };
    let mut entries = vec![
        point(
            "start",
            "src/rpc.rs",
            &["x/start"],
            GraphEdgeBasis::Semantic,
        ),
        point(
            "SECRET_NAME",
            ".env",
            &["x/secret"],
            GraphEdgeBasis::Semantic,
        ),
    ];
    entries.extend((0..20).map(|i| {
        point(
            &format!("task{i}"),
            "src/t.rs",
            &[],
            GraphEdgeBasis::SameFile,
        )
    }));
    let fake = Arc::new(Fake {
        entries,
        ..Fake::default()
    });
    let (_fixture, session) = setup(fake.clone(), CodeGraphToolMode::Tool).await;
    let out = text(
        &session,
        json!({"action": "entry_points", "id": "src/a.rs#alpha"}),
    )
    .await;
    assert_eq!(*fake.seen.lock().unwrap(), ["entry_points src/a.rs#alpha"]);
    assert!(
        out.contains("1 RPC handlers lead here; 20 other starting points"),
        "{out}"
    );
    assert!(
        out.contains(
            "src/rpc.rs#start:4  handles x/start  via beta -> alpha  [proven]  sent by ui/x.ts#send0, ui/x.ts#send1, ui/x.ts#send2 and 2 more"
        ),
        "{out}"
    );
    assert!(out.contains("no need to confirm"), "{out}");
    assert_eq!(out.matches("[syntax]").count(), 8, "{out}");
    assert!(!out.contains("SECRET_NAME"), "{out}");
    let missing = call(&session, json!({"action": "entry_points"})).await;
    assert!(missing.is_error, "{}", missing.text);
}

#[tokio::test]
async fn the_freshness_label_describes_the_graph_used_for_the_answer() {
    let recovering = Arc::new(Fake {
        fresh_ok: Some(false),
        fresh_query: Some(true),
        ..Fake::default()
    });
    let (_fixture, session) = setup(recovering, CodeGraphToolMode::Tool).await;
    let ready = text(&session, json!({"action": "search", "query": "a"})).await;
    assert!(ready.contains("index ready"), "{ready}");

    let stale = Arc::new(Fake {
        fresh_ok: Some(true),
        fresh_query: Some(false),
        ..Fake::default()
    });
    let (_fixture, session) = setup(stale, CodeGraphToolMode::Tool).await;
    let updating = text(&session, json!({"action": "search", "query": "a"})).await;
    assert!(updating.contains("index updating"), "{updating}");
}

#[tokio::test]
async fn a_page_with_only_hidden_edges_still_leads_to_the_next_one() {
    let (_fixture, session) = setup(Arc::new(Fake::default()), CodeGraphToolMode::Tool).await;
    let page = text(
        &session,
        json!({"action": "neighbors", "id": "src/hidden.rs"}),
    )
    .await;
    assert!(!page.contains("SECRET_NAME"), "{page}");
    assert!(page.contains("cursor=2"), "{page}");
}

#[tokio::test]
async fn a_line_id_means_the_innermost_symbol() {
    let fake = Arc::new(Fake::default());
    let (_fixture, session) = setup(fake.clone(), CodeGraphToolMode::Tool).await;
    text(&session, json!({"action": "neighbors", "id": "src/a.rs:5"})).await;
    assert_eq!(
        *fake.seen.lock().unwrap(),
        ["inspect src/a.rs", "neighbors src/a.rs#alpha offset 0"]
    );
}

#[tokio::test]
async fn bad_requests_and_a_missing_index_are_explained() {
    let (_fixture, session) = setup(Arc::new(Fake::default()), CodeGraphToolMode::Tool).await;
    let unknown = call(&session, json!({"action": "inspect", "id": "src/nope.rs"})).await;
    assert!(unknown.is_error);
    assert!(
        unknown.text.contains("Did you mean: src/a.rs#alpha"),
        "{}",
        unknown.text
    );
    assert!(!unknown.text.contains("SECRET_NAME"), "{}", unknown.text);
    let secret = call(
        &session,
        json!({"action": "inspect", "id": ".env#SECRET_NAME"}),
    )
    .await;
    assert!(secret.is_error && secret.text.starts_with("unknown id"));
    for args in [
        json!({"action": "search"}),
        json!({"action": "flow"}),
        json!({"action": "search", "query": "a", "nonsense": 1}),
        json!({"action": "search", "query": "a", "intent": "not in this mode"}),
    ] {
        assert!(call(&session, args.clone()).await.is_error, "{args}");
    }

    let down = Arc::new(Fake {
        down: true,
        ..Fake::default()
    });
    let (_fixture, session) = setup(down, CodeGraphToolMode::Tool).await;
    let outcome = call(&session, json!({"action": "search", "query": "a"})).await;
    assert!(outcome.is_error && outcome.text.contains("still indexing"));
}

#[tokio::test]
async fn a_slow_index_answers_as_updating() {
    let fake = Arc::new(Fake {
        hang_fresh: true,
        ..Fake::default()
    });
    let (_fixture, session) = setup(fake, CodeGraphToolMode::Tool).await;
    let out = text(&session, json!({"action": "search", "query": "a"})).await;
    assert!(out.contains("index updating"), "{out}");
}

#[tokio::test]
async fn long_results_stay_under_the_cap_and_page() {
    let names: Vec<&'static str> = (0..50)
        .map(|i| &*Box::leak(format!("{}{i}", "long_name_".repeat(20)).into_boxed_str()))
        .collect();
    let fake = Arc::new(Fake {
        hits: names.iter().map(|name| ("src/a.rs", *name)).collect(),
        ..Fake::default()
    });
    let (_fixture, session) = setup(fake, CodeGraphToolMode::Tool).await;
    let first = text(
        &session,
        json!({"action": "search", "query": "l", "limit": 50}),
    )
    .await;
    assert!(first.len() <= 6 * 1024, "{}", first.len());
    let cursor: u64 = first
        .rsplit_once("cursor=")
        .expect("cursor")
        .1
        .trim()
        .parse()
        .unwrap();
    let next = text(
        &session,
        json!({"action": "search", "query": "l", "limit": 2, "cursor": cursor}),
    )
    .await;
    assert!(next.contains(&format!("long_name_{cursor}:")), "{next}");
}

#[tokio::test]
async fn search_pages_past_hidden_hits() {
    let secret =
        |i: usize| -> &'static str { Box::leak(format!("secret_hit_{i}").into_boxed_str()) };
    let visible =
        |i: usize| -> &'static str { Box::leak(format!("visible_hit_{i}").into_boxed_str()) };
    let mut hits: Vec<(&'static str, &'static str)> = (0..5).map(|i| (".env", secret(i))).collect();
    hits.extend((0..30).map(|i| ("src/a.rs", visible(i))));
    let fake = Arc::new(Fake {
        hits,
        ..Fake::default()
    });
    let (_fixture, session) = setup(fake, CodeGraphToolMode::Tool).await;

    let first = text(
        &session,
        json!({"action": "search", "query": "hit", "limit": 20}),
    )
    .await;
    assert!(
        first.starts_with("30 matches, showing 20, index ready\n"),
        "{first}"
    );
    assert!(first.contains("visible_hit_0:"), "{first}");
    assert!(first.contains("visible_hit_19:"), "{first}");
    assert!(first.ends_with("more: repeat with cursor=20\n"), "{first}");
    assert!(!first.contains("secret_hit_"), "{first}");

    let second = text(
        &session,
        json!({"action": "search", "query": "hit", "limit": 20, "cursor": 20}),
    )
    .await;
    assert!(
        second.starts_with("30 matches, showing 10, index ready\n"),
        "{second}"
    );
    assert!(second.contains("visible_hit_20:"), "{second}");
    assert!(second.contains("visible_hit_29:"), "{second}");
    assert!(!second.contains("secret_hit_"), "{second}");
}

#[tokio::test]
async fn files_the_agent_just_wrote_are_awaited() {
    let fake = Arc::new(Fake::default());
    let (_fixture, session) = setup(fake.clone(), CodeGraphToolMode::Tool).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "write_file",
        json!({"path": "src/new.rs", "content": "fn fresh() {}\n"}),
    )]));
    gateway.push(tool_calls(&[(
        "code_graph",
        json!({"action": "search", "query": "fresh"}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(vec![ContentBlock::Text { text: "go".into() }], None)
        .await
        .expect("prompt");
    session
        .run_turn(&turn, Arc::new(gateway))
        .await
        .expect("turn");
    assert_eq!(
        *fake.fresh.lock().unwrap(),
        [vec!["src/new.rs".to_string()]]
    );
}

struct Decider(Result<&'static str, ()>, Duration);

impl DecisionClient for Decider {
    fn backend(&self) -> DecisionBackend {
        DecisionBackend::Ollama
    }

    fn model(&self) -> &str {
        "fake"
    }

    fn decide<'a>(
        &'a self,
        _request: &'a DecisionRequest,
    ) -> BoxFuture<'a, Result<DecisionResult, DecisionError>> {
        Box::pin(async move {
            tokio::time::sleep(self.1).await;
            let choice = self.0.map_err(|()| DecisionError::DeadlineExceeded)?;
            Ok(DecisionResult {
                answers: BTreeMap::from([(
                    "best".to_string(),
                    DecisionAnswer::Choice {
                        choice: choice.into(),
                        confidence: None,
                        probabilities: Some(BTreeMap::from([
                            ("r4".to_string(), 0.3),
                            ("r99".to_string(), 0.9),
                        ])),
                    },
                )]),
                latency_ms: 0,
            })
        })
    }
}

#[tokio::test]
async fn the_decision_model_only_reorders_and_fails_quietly() {
    let hits: Vec<_> = ["h0", "h1", "h2", "h3", "h4", "h5", "h6"]
        .into_iter()
        .map(|name| ("src/a.rs", name))
        .collect();
    // A limit below the ranked window must not make pages overlap.
    let args = json!({"action": "search", "query": "h", "intent": "the last one", "limit": 2});
    let order = |out: &str| -> Vec<String> {
        out.lines()
            .filter(|l| l.starts_with("src/"))
            .map(|l| {
                let id = l.split_whitespace().next().unwrap();
                let name = id.split(['#', ':']).nth(1).unwrap();
                name.to_string()
            })
            .collect()
    };
    let cases = [
        (Decider(Ok("r6"), Duration::ZERO), ["h6", "h4", "h0"]),
        (Decider(Ok("r42"), Duration::ZERO), ["h4", "h0", "h1"]),
        (Decider(Err(()), Duration::ZERO), ["h0", "h1", "h2"]),
        (
            Decider(Ok("r6"), Duration::from_secs(30)),
            ["h0", "h1", "h2"],
        ),
    ];
    for (client, expected) in cases {
        let fake = Arc::new(Fake {
            hits: hits.clone(),
            ..Fake::default()
        });
        let (_fixture, session) = setup(fake, CodeGraphToolMode::Decide).await;
        session.set_browser_decision_client(Arc::new(client));
        let out = text(&session, args.clone()).await;
        assert_eq!(order(&out)[..3], expected, "{out}");
        assert_eq!(order(&out).len(), 7, "{out}");
        let later = text(
            &session,
            json!({"action": "search", "query": "h", "intent": "the last one", "limit": 2, "cursor": 2}),
        )
        .await;
        assert_eq!(order(&later), ["h2", "h3"], "{later}");
    }
}
