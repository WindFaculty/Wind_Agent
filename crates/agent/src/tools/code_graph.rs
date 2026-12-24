//! `code_graph`: compact, permission-filtered answers from the code graph.

use std::sync::OnceLock;
use std::time::Duration;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_code_api::{
    CodegraphFlowParams, CodegraphImpactParams, CodegraphInspectParams, CodegraphNeighborsParams,
    CodegraphSearchParams, GraphBoundary, GraphDirection, GraphEdge, GraphEdgeBasis, GraphEdgeKind,
    GraphEdgeStatus, GraphFlowStop, GraphImpactLevel, GraphNodeRef, GraphSearchHit, GraphSymbol,
};
use windagent_gateway::{DecisionAnswer, DecisionQuestion, DecisionRequest};
use windagent_session_api::ToolKind;
use windagent_types::SafeU64;

use crate::code_graph::{
    CodeGraphError, CodeGraphReply, CodeGraphRequest, CodeGraphService, EntryPoint, NamedCalls,
};
use crate::tool_api::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

const MAX_BYTES: usize = 6 * 1024;
const DEFAULT_LIMIT: usize = 20;
/// Rows of flow, neighbors and entry_points shown by default. A second page
/// costs a whole model call; flow returns the shallowest steps first.
const DEFAULT_GRAPH_LIMIT: usize = 40;
/// The service's flow depth when none is given.
const DEFAULT_FLOW_DEPTH: u64 = 5;
const MAX_FLOW_DEPTH: u32 = 8;
const MAX_DEPTH: u32 = 3;
const MAX_LIMIT: usize = 50;
const INSPECT_EDGES: usize = 8;
/// Starting points without an RPC method shown at most.
const OTHER_STARTS: usize = 8;
/// Calls that nobody could settle, named one by one.
const OPEN_CALLS: usize = 5;
/// Senders of an RPC method named per handler.
const SENDERS: usize = 3;
const FRESH_WAIT: Duration = Duration::from_secs(2);
const DECIDE_WAIT: Duration = Duration::from_secs(2);
const DECIDE_ABOVE: usize = 5;
const DECIDE_LINES: usize = 20;
const DECIDE_PICKS: usize = 5;
/// Keeps [`DECIDE_LINES`] ranked lines within [`MAX_BYTES`].
const HIT_BYTES: usize = 280;
/// `codegraph/search` returns at most this many raw hits.
const MAX_SEARCH_HITS: usize = 200;

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Action {
    Search,
    Inspect,
    Neighbors,
    Flow,
    Impact,
    EntryPoints,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Direction {
    In,
    Out,
    Both,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    action: Action,
    /// Words or a symbol name (search).
    query: Option<String>,
    /// `path`, `path#name`, `path#Owner.name` or `path:line`. Required except
    /// for search; impact without it uses uncommitted changes.
    id: Option<String>,
    /// flow: keep only the paths that reach this id.
    goal: Option<String>,
    /// neighbors; default both.
    direction: Option<Direction>,
    /// 1 to 3; flow 1 to 8, default 5.
    depth: Option<u32>,
    /// neighbors: also list edges from and to tests, default false.
    tests: Option<bool>,
    /// At most 50.
    limit: Option<u32>,
    /// From the previous answer; not supported for flow.
    cursor: Option<u32>,
}

const DESCRIPTION: &str = "Query the workspace code graph instead of grep: who calls a function and what it calls (neighbors), every RPC handler that leads to a function through any number of calls (entry_points), where a UI action goes (flow), what a change affects (impact). It has no text strings or function bodies. search takes query; the other actions take id. Rows start with path#Owner.name:line, ready to use as an answer. Proven edges come from the type checker: do not grep or read code to confirm them. maybe marks guesses.";

pub struct CodeGraph {
    decide: bool,
}

impl CodeGraph {
    #[must_use]
    pub fn new(decide: bool) -> Self {
        Self { decide }
    }
}

fn manifest(parameters: Value) -> ToolManifest {
    ToolManifest {
        name: "code_graph".into(),
        description: DESCRIPTION.into(),
        parameters,
        kind: ToolKind::Read,
        default_policy: DefaultPolicy::Auto,
    }
}

impl Tool for CodeGraph {
    fn manifest(&self) -> &ToolManifest {
        static PLAIN: OnceLock<ToolManifest> = OnceLock::new();
        static DECIDE: OnceLock<ToolManifest> = OnceLock::new();
        let plain = PLAIN.get_or_init(|| {
            manifest(crate::tool_api::inline_schema_refs(
                params_schema::<Params>(),
            ))
        });
        if !self.decide {
            return plain;
        }
        DECIDE.get_or_init(|| {
            let mut parameters = plain.parameters.clone();
            parameters["properties"]["intent"] = serde_json::json!({
                "type": ["string", "null"],
                "description": "What you are looking for, to rank a long search result."
            });
            manifest(parameters)
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let result = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => return ToolOutcome::cancelled(),
                result = run(ctx, args, self.decide) => result,
            };
            match result {
                // Workspace code data, like `lsp`: not wrapped in <untrusted>.
                Ok(text) => ToolOutcome::ok(text),
                Err(error) => ToolOutcome::error(error),
            }
        })
    }
}

/// Same visibility as `grep`: nothing from a secret file, not even a name.
fn visible(ctx: &ToolContext, path: &str) -> bool {
    !windagent_workspace::is_secret_file(&ctx.workspace.root().join(path))
}

fn file_of(id: &str) -> &str {
    let path = id.split_once('#').map_or(id, |(path, _)| path);
    match path.rsplit_once(':') {
        Some((file, line)) if line.parse::<u32>().is_ok() => file,
        _ => path,
    }
}

fn error_text(ctx: &ToolContext, error: CodeGraphError) -> String {
    match error {
        CodeGraphError::Unavailable(why) => {
            format!("code graph unavailable: {why}. Use grep or search_symbol instead.")
        }
        CodeGraphError::Invalid(why) => why,
        CodeGraphError::UnknownTarget {
            target,
            suggestions,
        } => {
            let close: Vec<_> = suggestions
                .iter()
                .filter(|id| visible(ctx, file_of(id)))
                .take(5)
                .map(String::as_str)
                .collect();
            if close.is_empty() {
                format!("unknown id: {target}. Find one with action search.")
            } else {
                format!("unknown id: {target}. Did you mean: {}", close.join(", "))
            }
        }
    }
}

async fn ask(
    ctx: &ToolContext,
    service: &dyn CodeGraphService,
    request: CodeGraphRequest,
) -> Result<(CodeGraphReply, bool), String> {
    let answer = service
        .query(&ctx.workspace, request)
        .await
        .map_err(|error| error_text(ctx, error))?;
    Ok((answer.reply, answer.semantic_stale))
}

async fn ask_fresh(
    ctx: &ToolContext,
    service: &dyn CodeGraphService,
    request: CodeGraphRequest,
    paths: Vec<String>,
) -> Result<(CodeGraphReply, bool, Option<bool>), String> {
    let (answer, fresh) = service
        .query_fresh(&ctx.workspace, request, paths)
        .await
        .map_err(|error| error_text(ctx, error))?;
    Ok((answer.reply, answer.semantic_stale, fresh))
}

/// Turns `path:line` into the id of the innermost symbol around that line.
async fn resolve_id(
    ctx: &ToolContext,
    service: &dyn CodeGraphService,
    id: &str,
) -> Result<String, String> {
    let id = id.trim();
    if !visible(ctx, file_of(id)) {
        return Err(error_text(
            ctx,
            CodeGraphError::UnknownTarget {
                target: id.to_string(),
                suggestions: Vec::new(),
            },
        ));
    }
    // Rows start with `path#name:line`; the line is not part of the id.
    if let Some((symbol, line)) = id.rsplit_once(':')
        && symbol.contains('#')
        && line.starts_with(|c: char| c.is_ascii_digit())
    {
        return Ok(symbol.to_string());
    }
    let Some((path, line)) = id
        .rsplit_once(':')
        .and_then(|(path, line)| Some((path, line.parse::<u64>().ok()?)))
    else {
        return Ok(id.to_string());
    };
    let params = CodegraphInspectParams {
        workspace_id: ctx.workspace.id().clone(),
        target: path.to_string(),
    };
    let (CodeGraphReply::Inspect(file), _) =
        ask(ctx, service, CodeGraphRequest::Inspect(params)).await?
    else {
        return Err("code graph returned the wrong kind of result".to_string());
    };
    Ok(file
        .symbols
        .iter()
        .filter(|s| s.start_line.get() <= line && line <= s.end_line.get())
        .min_by_key(|s| s.end_line.get() - s.start_line.get())
        .map_or_else(|| path.to_string(), |symbol| symbol.id.clone()))
}

/// One output line and how many service items it consumes.
struct Row {
    text: String,
    items: usize,
}

impl Row {
    fn one(text: String) -> Self {
        Self { text, items: 1 }
    }
}

struct Answer {
    /// Lines that are always shown.
    head: Vec<String>,
    rows: Vec<Row>,
    /// Items available in total; `rows` start at item `start`.
    total: usize,
    start: usize,
    /// Items passed over because none of them may be shown.
    hidden: usize,
    unit: &'static str,
    /// More exists than the service returned.
    truncated: bool,
}

fn render(answer: Answer, limit: usize, up_to_date: bool, semantic_stale: bool) -> String {
    let mut state = if up_to_date { "ready" } else { "updating" }.to_string();
    if semantic_stale {
        state.push_str(", stale semantic");
    }
    let mut body = String::new();
    for line in &answer.head {
        body.push_str(line);
        body.push('\n');
    }
    // Room for the header (with the flow legend) and the trailing hint.
    let budget = MAX_BYTES - 240;
    let (mut shown, mut consumed) = (0, 0);
    for row in &answer.rows {
        if shown == limit || body.len() + row.text.len() + 1 > budget {
            break;
        }
        body.push_str(&row.text);
        body.push('\n');
        shown += 1;
        consumed += row.items;
    }
    let next = answer.start + answer.hidden + consumed;
    let flow = answer.unit == "steps";
    let legend = if flow {
        "; steps marked maybe are guesses"
    } else if !semantic_stale && body.contains("[proven]") {
        "; proven = checked by the type checker, no need to confirm"
    } else {
        ""
    };
    let mut out = format!(
        "{} {}, showing {shown}, index {state}{legend}\n{body}",
        answer.total, answer.unit
    );
    if flow {
        if next < answer.total || answer.truncated {
            out.push_str(
                "deeper steps left out; call flow from a step id to continue, or set goal\n",
            );
        }
    } else if next < answer.total && next > answer.start {
        out.push_str(&format!("more: repeat with cursor={next}\n"));
    } else if answer.truncated {
        out.push_str("more exists: narrow the query or lower depth\n");
    }
    if out.len() > MAX_BYTES {
        let end = out.floor_char_boundary(MAX_BYTES);
        out.truncate(end);
    }
    out
}

fn tag(status: GraphEdgeStatus, basis: GraphEdgeBasis) -> &'static str {
    match (status, basis) {
        (GraphEdgeStatus::Ambiguous, _) => "maybe",
        (_, GraphEdgeBasis::Semantic) => "proven",
        _ => "syntax",
    }
}

fn label(node: &GraphNodeRef) -> &str {
    node.symbol_id
        .as_deref()
        .and_then(|id| id.split_once('#'))
        .map_or(node.name.as_str(), |(_, name)| name)
}

fn verb(kind: GraphEdgeKind) -> &'static str {
    match kind {
        GraphEdgeKind::Call => "",
        GraphEdgeKind::Render => " (renders)",
        GraphEdgeKind::Rpc => " (rpc)",
        GraphEdgeKind::Import => " (import)",
        GraphEdgeKind::Emit => " (emits)",
        GraphEdgeKind::Subscribe => " (subscribes)",
    }
}

/// The id to use in the next call and in an answer, with a line.
fn place(node: &GraphNodeRef, line: u64) -> String {
    format!("{}:{line}", node_id(node))
}

fn node_id(node: &GraphNodeRef) -> &str {
    node.symbol_id.as_deref().unwrap_or(&node.file)
}

/// The callee's name, or its full id when it lives in another file.
fn callee(node: &GraphNodeRef, from_file: &str) -> String {
    if node.file == from_file {
        label(node).to_string()
    } else {
        place(node, node.line.get())
    }
}

fn is_test_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let python = name.ends_with(".py") || name.ends_with(".pyi");
    path.split('/')
        .any(|part| part == "tests" || part == "__tests__")
        || name.contains(".test.")
        || name.contains(".spec.")
        || (python
            && (name.starts_with("test_")
                || name.ends_with("_test.py")
                || name.ends_with("_test.pyi")))
}

/// Whether the list of callers is complete, so that nobody searches again.
fn calls_line(ctx: &ToolContext, calls: &NamedCalls, semantic_stale: bool) -> String {
    let NamedCalls {
        name,
        typed,
        syntax,
        open,
        ..
    } = calls;
    let total = typed + syntax + open.len() as u64;
    let mut line = format!("{total} Rust calls are written {name}(..), tests included: ");
    if open.is_empty() && *typed > 0 && !semantic_stale {
        if *syntax == 0 {
            line.push_str("all type-checked, so no caller is missing here");
        } else {
            line.push_str(&format!(
                "{typed} type-checked, {syntax} clear from syntax, so no caller is missing here"
            ));
        }
        return line;
    }
    line.push_str(&format!(
        "{typed} type-checked, {syntax} clear from syntax, {} not settled",
        open.len()
    ));
    let sites: Vec<_> = open
        .iter()
        .filter(|(path, _)| visible(ctx, path))
        .take(OPEN_CALLS)
        .map(|(path, at)| format!("{path}:{at}"))
        .collect();
    if !sites.is_empty() {
        line.push_str(&format!(": {}", sites.join(", ")));
        if open.len() > sites.len() {
            line.push_str(" and more; grep the name for the rest");
        } else {
            line.push_str("; no other caller can be missing");
        }
    }
    line
}

/// Candidates of one ambiguous call share a line. Rows leave out the callee
/// when it is `known`.
fn edge_rows(
    ctx: &ToolContext,
    edges: &[GraphEdge],
    known: Option<&GraphNodeRef>,
    test_of: &dyn Fn(&GraphNodeRef) -> bool,
) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    // Hidden edges still move the cursor.
    let mut hidden = 0;
    let mut i = 0;
    while i < edges.len() {
        let edge = &edges[i];
        let same = |other: &GraphEdge| {
            edge.status == GraphEdgeStatus::Ambiguous
                && other.status == GraphEdgeStatus::Ambiguous
                && other.from == edge.from
                && other.line == edge.line
                && other.kind == edge.kind
        };
        let end = i + 1 + edges[i + 1..].iter().take_while(|e| same(e)).count();
        let targets: Vec<_> = edges[i..end]
            .iter()
            .filter(|e| visible(ctx, &e.to.file))
            .map(|e| callee(&e.to, &edge.from.file))
            .collect();
        if visible(ctx, &edge.from.file) && !targets.is_empty() {
            let test = test_of(&edge.from)
                || edges[i..end]
                    .iter()
                    .filter(|other| visible(ctx, &other.to.file))
                    .any(|other| test_of(&other.to));
            let to = if end == i + 1 && known == Some(&edge.to) {
                String::new()
            } else {
                format!(" -> {}", targets.join(" | "))
            };
            rows.push(Row {
                text: format!(
                    "{}{to}{}  [{}]{}",
                    place(&edge.from, edge.line.get()),
                    verb(edge.kind),
                    tag(edge.status, edge.basis),
                    if test { " test" } else { "" },
                ),
                items: std::mem::take(&mut hidden) + end - i,
            });
        } else if let Some(last) = rows.last_mut() {
            last.items += end - i;
        } else {
            hidden += end - i;
        }
        i = end;
    }
    rows
}

fn kind_name<T: serde::Serialize>(kind: T) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn hit_line(hit: &GraphSearchHit) -> String {
    let kind = hit.kind.map_or_else(|| "file".to_string(), kind_name);
    let mut line = format!(
        "{}  {kind}  ({})",
        place(&hit.node, hit.node.line.get()),
        hit.reason
    );
    line.truncate(line.floor_char_boundary(HIT_BYTES));
    line
}

fn symbol_line(symbol: &GraphSymbol, file_test: bool) -> String {
    format!(
        "{}:{}-{}  {}  {}{}",
        symbol.id,
        symbol.start_line.get(),
        symbol.end_line.get(),
        kind_name(symbol.kind),
        symbol
            .signature
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        if file_test || symbol.is_test {
            " test"
        } else {
            ""
        },
    )
}

/// RPC handlers first, then a few of the other starting points.
fn entry_answer(ctx: &ToolContext, entries: &[EntryPoint], start: usize) -> Answer {
    let shown: Vec<&EntryPoint> = entries
        .iter()
        .filter(|entry| {
            visible(ctx, &entry.node.file) && entry.via.iter().all(|n| visible(ctx, &n.file))
        })
        .collect();
    let handlers = shown.iter().filter(|e| !e.channels.is_empty()).count();
    let others = shown.len() - handlers;
    let mut head = vec![format!("{handlers} RPC handlers lead here")];
    if others > 0 {
        head[0].push_str(&format!(
            "; {others} other starting points (startup, tasks, UI, unused code)"
        ));
    }
    let rows: Vec<Row> = shown
        .iter()
        .filter(|entry| !entry.channels.is_empty())
        .chain(
            shown
                .iter()
                .filter(|entry| entry.channels.is_empty())
                .take(OTHER_STARTS),
        )
        .map(|entry| Row::one(entry_line(ctx, entry)))
        .collect();
    Answer {
        head,
        total: rows.len(),
        rows: rows.into_iter().skip(start).collect(),
        start,
        hidden: 0,
        unit: "entry points",
        truncated: false,
    }
}

fn entry_line(ctx: &ToolContext, entry: &EntryPoint) -> String {
    let mut line = place(&entry.node, entry.node.line.get());
    if !entry.channels.is_empty() {
        line.push_str(&format!("  handles {}", entry.channels.join(", ")));
    }
    if !entry.via.is_empty() {
        let via: Vec<_> = entry.via.iter().map(label).collect();
        line.push_str(&format!("  via {}", via.join(" -> ")));
    }
    line.push_str(&format!("  [{}]", tag(entry.status, entry.basis)));
    let senders: Vec<_> = entry
        .senders
        .iter()
        .filter(|node| visible(ctx, &node.file))
        .collect();
    if !senders.is_empty() {
        let named: Vec<_> = senders
            .iter()
            .take(SENDERS)
            .map(|node| node_id(node).to_string())
            .collect();
        line.push_str(&format!("  sent by {}", named.join(", ")));
        if senders.len() > SENDERS {
            line.push_str(&format!(" and {} more", senders.len() - SENDERS));
        }
    }
    line
}

/// Asks the decision model which hits fit `intent`; any failure keeps the order.
async fn rank(ctx: &ToolContext, intent: &str, lines: &mut Vec<String>) {
    let criteria = lines
        .iter()
        .take(DECIDE_LINES)
        .enumerate()
        .map(|(i, line)| (format!("r{i}"), line.clone()))
        .collect();
    let request = DecisionRequest {
        state: format!("Looking for: {intent}"),
        questions: [(
            "best".to_string(),
            DecisionQuestion::Choice {
                instructions: "Pick the code location that best matches what is being looked for."
                    .to_string(),
                criteria,
            },
        )]
        .into(),
        images: Vec::new(),
        deadline: DECIDE_WAIT,
    };
    let decided = tokio::time::timeout(DECIDE_WAIT, async {
        let client = match ctx.session.browser_decision_client() {
            Some(client) => client,
            None => {
                let settings = ctx.session.browser_settings();
                let driver = settings
                    .as_ref()
                    .and_then(|browser| browser.driver_decision.as_ref());
                ctx.session
                    .gateway()?
                    .resolve_browser_decision(driver)
                    .await
                    .ok()?
            }
        };
        client.decide(&request).await.ok()
    })
    .await;
    let Ok(Some(mut result)) = decided else {
        return;
    };
    let Some(DecisionAnswer::Choice {
        choice,
        probabilities,
        ..
    }) = result.answers.remove("best")
    else {
        return;
    };
    let mut scored: Vec<(String, f64)> = probabilities.unwrap_or_default().into_iter().collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut picks = Vec::new();
    for key in std::iter::once(choice).chain(scored.into_iter().map(|(key, _)| key)) {
        let index = key.strip_prefix('r').and_then(|i| i.parse::<usize>().ok());
        if let Some(index) = index.filter(|i| *i < lines.len().min(DECIDE_LINES))
            && !picks.contains(&index)
            && picks.len() < DECIDE_PICKS
        {
            picks.push(index);
        }
    }
    let mut ranked: Vec<String> = picks.iter().map(|&i| lines[i].clone()).collect();
    ranked.extend(
        lines
            .iter()
            .enumerate()
            .filter(|(i, _)| !picks.contains(i))
            .map(|(_, line)| line.clone()),
    );
    *lines = ranked;
}

async fn run(ctx: &ToolContext, mut args: Value, decide: bool) -> Result<String, String> {
    let intent = if decide {
        args.as_object_mut()
            .and_then(|map| map.remove("intent"))
            .and_then(|v| v.as_str().map(str::to_string))
            .filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let p: Params =
        serde_json::from_value(args).map_err(|error| format!("Invalid arguments: {error}"))?;
    if matches!(p.action, Action::Flow) && p.cursor.is_some() {
        return Err(
            "cursor is not supported for flow; start flow from the id of a step or set goal"
                .to_string(),
        );
    }
    let service = ctx
        .session
        .code_graph_service()
        .ok_or("code graph is unavailable on this host")?;
    let edited = ctx.session.take_code_graph_edits();
    let pre_fresh = tokio::time::timeout(
        FRESH_WAIT,
        service.ensure_fresh(&ctx.workspace, edited.clone()),
    )
    .await
    .unwrap_or(false);
    if !pre_fresh {
        ctx.session.add_code_graph_edits(edited.clone());
    }
    let default_limit = match p.action {
        Action::Flow | Action::Neighbors | Action::EntryPoints => DEFAULT_GRAPH_LIMIT,
        Action::Search | Action::Inspect | Action::Impact => DEFAULT_LIMIT,
    };
    let mut limit = p
        .limit
        .map_or(default_limit, |v| (v as usize).clamp(1, MAX_LIMIT));
    let start = p.cursor.unwrap_or(0) as usize;
    // Ranking reorders the first lines, so the first page must hold all of them
    // and later pages must not be reordered.
    let intent = intent.filter(|_| start == 0 && matches!(p.action, Action::Search));
    if intent.is_some() {
        limit = limit.max(DECIDE_LINES);
    }
    let max_depth = match p.action {
        Action::Flow => MAX_FLOW_DEPTH,
        _ => MAX_DEPTH,
    };
    let depth = p
        .depth
        .map(|d| SafeU64::saturating(u64::from(d.clamp(1, max_depth))));
    let workspace_id = ctx.workspace.id().clone();
    let service = service.as_ref();
    let id = match (&p.id, p.action) {
        (_, Action::Search) => None,
        (Some(id), _) => Some(resolve_id(ctx, service, id).await?),
        (None, Action::Impact) => None,
        (None, _) => return Err("id is required for this action".to_string()),
    };
    let target = id.clone().unwrap_or_default();
    let goal = match (&p.goal, p.action) {
        (Some(goal), Action::Flow) => Some(resolve_id(ctx, service, goal).await?),
        _ => None,
    };
    let unreached = goal.as_ref().map(|goal| {
        let depth = depth.map_or(DEFAULT_FLOW_DEPTH, |d| d.get());
        format!("{goal} is not reached from {target} within depth {depth}")
    });

    let search_query = p.query.clone().filter(|q| !q.trim().is_empty());
    let request = match p.action {
        Action::Search => CodeGraphRequest::Search(CodegraphSearchParams {
            workspace_id: workspace_id.clone(),
            query: search_query.clone().ok_or("query is required for search")?,
            limit: Some(SafeU64::saturating((start + limit).max(DECIDE_LINES) as u64)),
        }),
        Action::Inspect => CodeGraphRequest::Inspect(CodegraphInspectParams {
            workspace_id: workspace_id.clone(),
            target,
        }),
        Action::Neighbors => CodeGraphRequest::Neighbors {
            params: CodegraphNeighborsParams {
                workspace_id: workspace_id.clone(),
                target,
                direction: match p.direction {
                    Some(Direction::In) => GraphDirection::In,
                    Some(Direction::Out) => GraphDirection::Out,
                    Some(Direction::Both) | None => GraphDirection::Both,
                },
                kinds: Vec::new(),
                depth,
                limit: Some(SafeU64::saturating(limit as u64)),
                offset: Some(SafeU64::saturating(start as u64)),
            },
            tests: p.tests.unwrap_or(false),
        },
        Action::EntryPoints => CodeGraphRequest::EntryPoints(target),
        Action::Flow => CodeGraphRequest::Flow(CodegraphFlowParams {
            workspace_id: workspace_id.clone(),
            entry: target,
            goal,
            depth,
            limit: Some(SafeU64::saturating(limit as u64)),
            include_external: false,
        }),
        Action::Impact => CodeGraphRequest::Impact(CodegraphImpactParams {
            workspace_id: workspace_id.clone(),
            targets: id.into_iter().collect(),
            depth,
            limit: Some(SafeU64::saturating(500)),
        }),
    };
    let (reply, mut semantic_stale, query_fresh) = ask_fresh(ctx, service, request, edited).await?;
    let up_to_date = query_fresh.unwrap_or(pre_fresh);
    let answer = match reply {
        CodeGraphReply::Search(mut result) => {
            let query = search_query.expect("search query");
            let need = start + limit;
            let mut requested = need.max(DECIDE_LINES);
            loop {
                let shown = result
                    .hits
                    .iter()
                    .filter(|hit| visible(ctx, &hit.node.file))
                    .count();
                if shown >= need
                    || result.hits.len() as u64 >= result.total.get()
                    || result.hits.len() < requested
                    || requested >= MAX_SEARCH_HITS
                {
                    break;
                }
                let next = requested
                    .saturating_add(need - shown)
                    .max(requested + 1)
                    .min(MAX_SEARCH_HITS);
                if next <= requested {
                    break;
                }
                requested = next;
                let (CodeGraphReply::Search(more), stale) = ask(
                    ctx,
                    service,
                    CodeGraphRequest::Search(CodegraphSearchParams {
                        workspace_id: workspace_id.clone(),
                        query: query.clone(),
                        limit: Some(SafeU64::saturating(requested as u64)),
                    }),
                )
                .await?
                else {
                    return Err("code graph returned the wrong kind of result".to_string());
                };
                result = more;
                semantic_stale |= stale;
            }
            let hits: Vec<_> = result
                .hits
                .iter()
                .filter(|hit| visible(ctx, &hit.node.file))
                .collect();
            let hidden = result.hits.len() - hits.len();
            let mut lines: Vec<String> = hits.iter().map(|hit| hit_line(hit)).collect();
            if let Some(intent) = &intent
                && lines.len() > DECIDE_ABOVE
            {
                rank(ctx, intent, &mut lines).await;
            }
            Answer {
                head: Vec::new(),
                total: (result.total.get() as usize).saturating_sub(hidden),
                rows: lines.into_iter().skip(start).map(Row::one).collect(),
                start,
                hidden: 0,
                unit: "matches",
                truncated: start >= result.hits.len()
                    && result.hits.len() < result.total.get() as usize,
            }
        }
        CodeGraphReply::Inspect(result) => {
            let file = &result.file.path;
            if !visible(ctx, file) {
                return Err("unknown id".to_string());
            }
            let mut head = Vec::new();
            let file_test = result.file.boundary == GraphBoundary::Test || is_test_path(file);
            // A file target lists its symbols; a symbol target returns just that one.
            let single = result.symbols.len() == 1 && p.id.as_deref().map(str::trim) != Some(file);
            if single {
                head.extend(result.symbols.iter().map(|s| symbol_line(s, file_test)));
            } else {
                head.push(format!("{file}  file, {} lines", result.file.lines.get()));
            }
            head.push(format!(
                "incoming {}, outgoing {}",
                result.incoming_total.get(),
                result.outgoing_total.get()
            ));
            let test_of = |node: &GraphNodeRef| {
                if file_test || is_test_path(&node.file) {
                    return true;
                }
                node.file == *file
                    && result.symbols.iter().any(|symbol| {
                        symbol.is_test
                            && (node.symbol_id.as_deref() == Some(symbol.id.as_str())
                                || (symbol.start_line.get() <= node.line.get()
                                    && node.line.get() <= symbol.end_line.get()))
                    })
            };
            for (title, edges) in [("in", &result.incoming), ("out", &result.outgoing)] {
                let rows = edge_rows(ctx, edges, None, &test_of);
                if !rows.is_empty() {
                    head.push(format!("{title}:"));
                    head.extend(rows.into_iter().take(INSPECT_EDGES).map(|row| row.text));
                }
            }
            let rows: Vec<Row> = if single {
                Vec::new()
            } else {
                result
                    .symbols
                    .iter()
                    .skip(start)
                    .map(|s| Row::one(symbol_line(s, file_test)))
                    .collect()
            };
            Answer {
                head,
                total: if single { 0 } else { result.symbols.len() },
                rows,
                start,
                hidden: 0,
                unit: "symbols",
                truncated: false,
            }
        }
        CodeGraphReply::Neighbors {
            result,
            hidden_tests,
            test_nodes,
            calls,
        } => {
            // The callers of one function: name it once, not in every row.
            let known = result
                .edges
                .first()
                .map(|edge| &edge.to)
                .filter(|to| to.symbol_id.is_some() && calls.is_some())
                .filter(|to| {
                    let same = |edge: &&GraphEdge| edge.to == **to;
                    result.edges.iter().filter(same).count() > 1
                        && result.edges.iter().all(|edge| same(&edge))
                });
            let rows = edge_rows(ctx, &result.edges, known, &|node| {
                test_nodes.contains(node_id(node)) || is_test_path(&node.file)
            });
            let mut head = Vec::new();
            if let Some(to) = known {
                head.push(format!("callers of {}", node_id(to)));
            }
            if let Some(calls) = calls.as_ref().filter(|_| start == 0) {
                head.push(calls_line(ctx, calls, semantic_stale));
                let related: Vec<_> = calls
                    .related
                    .iter()
                    .filter(|node| visible(ctx, &node.file))
                    .take(OPEN_CALLS)
                    .map(node_id)
                    .collect();
                if !related.is_empty() {
                    head.push(format!(
                        "same trait method, with callers of its own: {}",
                        related.join(", ")
                    ));
                }
            }
            if hidden_tests > 0 {
                head.push(format!(
                    "{hidden_tests} edges of test code (tests/, #[cfg(test)]) left out; tests=true lists them"
                ));
            }
            Answer {
                head,
                hidden: if rows.is_empty() {
                    result.edges.len()
                } else {
                    0
                },
                rows,
                total: result.total.get() as usize,
                start,
                unit: "edges",
                truncated: false,
            }
        }
        CodeGraphReply::Flow(result) => {
            let mut rows = Vec::new();
            for step in &result.steps {
                if !visible(ctx, &step.call_file) || !visible(ctx, &step.node.file) {
                    continue;
                }
                let caller = step
                    .parent
                    .and_then(|i| result.steps.get(i.get() as usize))
                    .map_or(&result.entry, |parent| &parent.node);
                let stop = match step.stop {
                    Some(GraphFlowStop::External) => " (external)",
                    Some(GraphFlowStop::Depth) => " (depth limit)",
                    Some(GraphFlowStop::Cycle) => " (cycle)",
                    Some(GraphFlowStop::Limit) => " (step limit)",
                    Some(GraphFlowStop::Ambiguous) | None => "",
                };
                let tag = match step.status {
                    GraphEdgeStatus::Ambiguous => "  [maybe]",
                    GraphEdgeStatus::Resolved => "",
                };
                rows.push(Row::one(format!(
                    "{}{} -> {}{}{stop}{tag}",
                    "  ".repeat(step.depth.get().saturating_sub(1) as usize),
                    if caller.file == step.call_file {
                        place(caller, step.call_line.get())
                    } else {
                        let (file, line) = (&step.call_file, step.call_line.get());
                        format!("{file}:{line}  {}", label(caller))
                    },
                    // An external callee has no location of its own.
                    if step.stop == Some(GraphFlowStop::External) {
                        label(&step.node).to_string()
                    } else {
                        callee(&step.node, &step.call_file)
                    },
                    verb(step.kind),
                )));
            }
            Answer {
                head: unreached.filter(|_| rows.is_empty()).into_iter().collect(),
                total: rows.len(),
                rows,
                start: 0,
                hidden: 0,
                unit: "steps",
                truncated: result.truncated,
            }
        }
        CodeGraphReply::EntryPoints(entries) => entry_answer(ctx, &entries, start),
        CodeGraphReply::Impact(result) => {
            let head = result
                .changed
                .iter()
                .filter(|node| visible(ctx, &node.file))
                .take(INSPECT_EDGES)
                .map(|n| format!("changed: {}", place(n, n.line.get())))
                .collect();
            let rows: Vec<Row> = result
                .items
                .iter()
                .filter(|item| item.level != GraphImpactLevel::Changed)
                .filter(|item| {
                    visible(ctx, &item.node.file) && item.path.iter().all(|n| visible(ctx, &n.file))
                })
                .map(|item| {
                    let mut previous = item.node.file.as_str();
                    let via: Vec<_> = item
                        .path
                        .iter()
                        .map(|node| {
                            let text = callee(node, previous);
                            previous = &node.file;
                            text
                        })
                        .collect();
                    Row::one(format!(
                        "{}  {}{}{}  via {}",
                        place(&item.node, item.node.line.get()),
                        kind_name(item.level),
                        if item.is_test { " test" } else { "" },
                        if item.certain { "" } else { " [maybe]" },
                        via.join(" -> "),
                    ))
                })
                .collect();
            Answer {
                head,
                total: rows.len(),
                rows: rows.into_iter().skip(start).collect(),
                start,
                hidden: 0,
                unit: "affected",
                truncated: result.truncated,
            }
        }
    };
    Ok(render(answer, limit, up_to_date, semantic_stale))
}
