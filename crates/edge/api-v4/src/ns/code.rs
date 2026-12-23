//! Code graph queries, runtime traces and language servers.

use windagent_api_macros::dto;

use crate::value::{Empty, JobAccepted, SafeU64, TraceId, WorkspaceId};

crate::methods! {
    group C;
    /// Reads the state and size of the workspace code graph without waiting for indexing.
    query "code.graph.status" GraphStatus(GraphWorkspaceParams) -> GraphStatusResult, v3 ["codegraph/status"];
    /// Lists the files of the graph, with edges folded per pair of files.
    query "code.graph.map" GraphMap(GraphMapParams) -> GraphMapResult, v3 ["codegraph/map"];
    /// Searches symbols and files by name and path words.
    query "code.graph.search" GraphSearch(GraphSearchParams) -> GraphSearchResult, v3 ["codegraph/search"];
    /// Reads one file or symbol with its incoming and outgoing edges.
    query "code.graph.inspect" GraphInspect(GraphInspectParams) -> GraphInspectResult, v3 ["codegraph/inspect"];
    /// Lists the edges around a file or symbol, up to a few hops away.
    query "code.graph.neighbors" GraphNeighbors(GraphNeighborsParams) -> GraphNeighborsResult, v3 ["codegraph/neighbors"];
    /// Shows the calls that run from an entry symbol, as a tree in source order.
    query "code.graph.flow" GraphFlow(GraphFlowParams) -> GraphFlowResult, v3 ["codegraph/flow"];
    /// Shows what is affected by changed files or symbols.
    query "code.graph.impact" GraphImpact(GraphImpactParams) -> GraphImpactResult, v3 ["codegraph/impact"];
    /// Resolves method calls with type information; `Job.result` is the `GraphRefreshResult`.
    job "code.graph.refresh" GraphRefresh(GraphWorkspaceParams) -> JobAccepted => GraphRefreshResult, v3 ["codegraph/semantic_refresh"];
    /// Switches runtime tracing on or off.
    command "code.trace.control" TraceControl(TraceControlParams) -> TraceControlResult, v3 ["codegraph/trace_control"];
    /// Lists the runtime traces kept in memory, newest first.
    query "code.trace.list" TraceList(Empty) -> TraceListResult, v3 ["codegraph/trace_list"];
    /// Reads one runtime trace with its spans.
    query "code.trace.get" TraceGet(TraceGetParams) -> TraceGetResult, v3 ["codegraph/trace_get"];
    /// Installs the language server of one language; `Job.result` is the `LspInstallResult`.
    job "code.lsp.install" LspInstall(LspInstallParams) -> JobAccepted => LspInstallResult, v3 ["lsp/install"];
}

#[dto]
pub enum GraphLanguage {
    Rust,
    Typescript,
    Tsx,
    Javascript,
    Python,
}

/// Execution boundary of a file; `Shared` is used by both sides.
#[dto]
pub enum GraphBoundary {
    Ui,
    Ipc,
    Backend,
    Shared,
    Tooling,
    Test,
}

#[dto]
pub enum GraphSymbolKind {
    Function,
    Method,
    Component,
    Struct,
    Enum,
    Trait,
    Class,
    Interface,
    TypeAlias,
    Constant,
    Macro,
}

#[dto]
pub enum GraphEdgeKind {
    Call,
    Render,
    /// Joins a UI `call(...)` to the Rust handler that serves it.
    Rpc,
    Import,
    Emit,
    Subscribe,
}

/// Unresolved and external calls are counted, never drawn as edges.
#[dto]
pub enum GraphEdgeStatus {
    Resolved,
    Ambiguous,
}

/// Evidence that produced an edge.
#[dto]
pub enum GraphEdgeBasis {
    SameFile,
    Import,
    Path,
    SelfType,
    TypeHint,
    RpcName,
    Semantic,
    NameOnly,
}

#[dto]
pub enum GraphState {
    Idle,
    Indexing,
    Ready,
    Failed,
}

#[dto]
pub enum GraphSemanticState {
    Unavailable,
    Idle,
    Running,
    Ready,
    Stale,
    Failed,
}

#[dto]
pub enum GraphDirection {
    In,
    Out,
    Both,
}

#[dto]
pub struct GraphWorkspaceParams {
    pub workspace_id: WorkspaceId,
}

/// Location shown for a node; `symbol_id` is absent for a whole file.
#[dto]
pub struct GraphNodeRef {
    pub file: String,
    /// Symbol id `path#Owner.name`, with `~2`, `~3`… appended to repeated names.
    pub symbol_id: Option<String>,
    /// Symbol name, or file name for a file node.
    pub name: String,
    /// Line counted from 1.
    pub line: SafeU64,
}

#[dto]
pub struct GraphEdge {
    pub from: GraphNodeRef,
    pub to: GraphNodeRef,
    pub kind: GraphEdgeKind,
    pub status: GraphEdgeStatus,
    pub basis: GraphEdgeBasis,
    /// Line of the call in `from.file`, counted from 1.
    pub line: SafeU64,
    /// Source text of the call site, at most 120 characters.
    pub snippet: String,
    /// Seen in a recorded runtime trace of this snapshot.
    pub observed: bool,
}

#[dto]
pub struct GraphSymbol {
    /// Symbol id `path#Owner.name`.
    pub id: String,
    pub name: String,
    pub owner: Option<String>,
    pub kind: GraphSymbolKind,
    /// First line, counted from 1.
    pub start_line: SafeU64,
    /// Last line, counted from 1.
    pub end_line: SafeU64,
    pub signature: String,
    pub exported: bool,
    pub is_test: bool,
}

#[dto]
pub struct GraphFile {
    pub path: String,
    pub language: GraphLanguage,
    pub boundary: GraphBoundary,
    /// Number of lines in the file.
    pub lines: SafeU64,
    /// Number of symbols found in the file.
    pub symbols: SafeU64,
    /// The parser recovered from a syntax error; facts may be incomplete.
    pub partial: bool,
}

#[dto]
pub struct GraphLanguageStats {
    pub language: GraphLanguage,
    pub files: SafeU64,
    pub symbols: SafeU64,
    pub calls: SafeU64,
    pub resolved: SafeU64,
    pub ambiguous: SafeU64,
    /// Calls whose name is not defined in the workspace, such as std or dependencies.
    pub external: SafeU64,
}

#[dto]
pub struct GraphSkippedFile {
    pub path: String,
    pub reason: String,
}

#[dto]
pub struct GraphStatusResult {
    pub state: GraphState,
    /// Increases by one for every published graph; 0 means none yet.
    pub snapshot: SafeU64,
    pub languages: Vec<GraphLanguageStats>,
    pub edges: SafeU64,
    /// At most 50 entries; `skipped_total` is exact.
    pub skipped: Vec<GraphSkippedFile>,
    pub skipped_total: SafeU64,
    /// Duration of the last index in milliseconds.
    pub last_index_ms: SafeU64,
    pub semantic: GraphSemanticState,
    /// Files whose method calls were resolved with type information.
    pub semantic_files: SafeU64,
    pub trace_enabled: bool,
    pub message: Option<String>,
}

#[dto]
pub struct GraphMapParams {
    pub workspace_id: WorkspaceId,
    /// Folder prefix; the whole workspace when absent.
    pub path: Option<String>,
    /// `false` when omitted.
    pub include_tests: Option<bool>,
}

/// All edges between two files, folded per kind; indexes point into `files`.
#[dto]
pub struct GraphFileLink {
    pub from: SafeU64,
    pub to: SafeU64,
    pub kind: GraphEdgeKind,
    pub resolved: SafeU64,
    pub ambiguous: SafeU64,
}

#[dto]
pub struct GraphMapResult {
    pub snapshot: SafeU64,
    pub files: Vec<GraphFile>,
    pub links: Vec<GraphFileLink>,
    pub truncated: bool,
    /// Files matching the filter; more than `files` when truncated.
    pub files_total: SafeU64,
}

#[dto]
pub struct GraphSearchParams {
    pub workspace_id: WorkspaceId,
    pub query: String,
    pub limit: Option<u32>,
}

#[dto]
pub struct GraphSearchHit {
    pub node: GraphNodeRef,
    pub kind: Option<GraphSymbolKind>,
    pub boundary: GraphBoundary,
    pub score: SafeU64,
    /// Why the hit ranked here, such as `exact name`, `path` or `words 2/3`.
    pub reason: String,
}

#[dto]
pub struct GraphSearchResult {
    pub snapshot: SafeU64,
    pub hits: Vec<GraphSearchHit>,
    pub total: SafeU64,
}

#[dto]
pub struct GraphInspectParams {
    pub workspace_id: WorkspaceId,
    /// File path or symbol id.
    pub target: String,
}

#[dto]
pub struct GraphInspectResult {
    pub snapshot: SafeU64,
    pub file: GraphFile,
    /// One symbol for a symbol target, all symbols for a file target.
    pub symbols: Vec<GraphSymbol>,
    pub incoming: Vec<GraphEdge>,
    pub outgoing: Vec<GraphEdge>,
    pub incoming_total: SafeU64,
    pub outgoing_total: SafeU64,
}

#[dto]
pub struct GraphNeighborsParams {
    pub workspace_id: WorkspaceId,
    /// File path or symbol id.
    pub target: String,
    pub direction: GraphDirection,
    /// All kinds when absent or empty.
    pub kinds: Option<Vec<GraphEdgeKind>>,
    /// 1 to 4; 1 when omitted.
    pub depth: Option<u32>,
    /// 1 to 500; 100 when omitted.
    pub limit: Option<u32>,
    /// Edges to skip; only valid for the snapshot that returned it.
    pub offset: Option<u32>,
}

#[dto]
pub struct GraphNeighborsResult {
    pub snapshot: SafeU64,
    pub edges: Vec<GraphEdge>,
    pub total: SafeU64,
    /// Edges to skip for the next page; absent at the end.
    pub next_offset: Option<u32>,
}

/// Control context that encloses a flow step.
#[dto]
pub enum GraphControlKind {
    If,
    Else,
    MatchArm,
    Loop,
    Closure,
    Try,
    Catch,
    Spawn,
}

#[dto]
pub struct GraphControlFrame {
    pub kind: GraphControlKind,
    /// Condition or pattern text, at most 80 characters.
    pub label: String,
    /// Line counted from 1.
    pub line: SafeU64,
}

/// Why a flow stops at a step.
#[dto]
pub enum GraphFlowStop {
    External,
    Ambiguous,
    Depth,
    Cycle,
    Limit,
}

#[dto]
pub struct GraphFlowParams {
    pub workspace_id: WorkspaceId,
    /// Symbol id where the flow starts.
    pub entry: String,
    /// Keep only paths that reach this symbol or file.
    pub goal: Option<String>,
    /// 1 to 12; 5 when omitted.
    pub depth: Option<u32>,
    /// 1 to 400; 120 when omitted.
    pub limit: Option<u32>,
    /// `false` when omitted.
    pub include_external: Option<bool>,
}

/// One call in source order; steps form a tree through `parent`.
#[dto]
pub struct GraphFlowStep {
    /// Position in `steps`.
    pub index: u32,
    pub parent: Option<u32>,
    pub depth: u32,
    /// Called symbol; for an external call only `name` and `line` are meaningful.
    pub node: GraphNodeRef,
    pub call_file: String,
    /// Line of the call in `call_file`, counted from 1.
    pub call_line: SafeU64,
    pub kind: GraphEdgeKind,
    pub status: GraphEdgeStatus,
    pub control: Vec<GraphControlFrame>,
    pub awaited: bool,
    /// Argument texts at the call site (data in).
    pub args: Vec<String>,
    /// Variable or field receiving the result (data out).
    pub bound_to: Option<String>,
    pub stop: Option<GraphFlowStop>,
    pub observed: bool,
}

#[dto]
pub struct GraphFlowResult {
    pub snapshot: SafeU64,
    pub entry: GraphNodeRef,
    /// Parameter list of the entry symbol.
    pub entry_params: Vec<String>,
    pub steps: Vec<GraphFlowStep>,
    pub truncated: bool,
}

#[dto]
pub enum GraphImpactLevel {
    Changed,
    Direct,
    Indirect,
}

#[dto]
pub struct GraphImpactParams {
    pub workspace_id: WorkspaceId,
    /// Files or symbol ids; uncommitted Git changes when absent or empty.
    pub targets: Option<Vec<String>>,
    /// 1 to 6; 3 when omitted.
    pub depth: Option<u32>,
    /// 1 to 500; 200 when omitted.
    pub limit: Option<u32>,
}

#[dto]
pub struct GraphImpactItem {
    pub node: GraphNodeRef,
    pub level: GraphImpactLevel,
    pub is_test: bool,
    /// Every edge on `path` is resolved.
    pub certain: bool,
    /// Chain from this node to the changed symbol that proves the impact.
    pub path: Vec<GraphNodeRef>,
}

#[dto]
pub struct GraphImpactResult {
    pub snapshot: SafeU64,
    pub changed: Vec<GraphNodeRef>,
    pub items: Vec<GraphImpactItem>,
    pub total: SafeU64,
    pub truncated: bool,
}

#[dto]
pub struct GraphRefreshResult {
    pub semantic: GraphSemanticState,
}

#[dto]
pub struct TraceControlParams {
    pub enabled: bool,
}

#[dto]
pub struct TraceControlResult {
    pub enabled: bool,
}

#[dto]
pub struct TraceSummary {
    pub trace_id: TraceId,
    /// Root span name, normally the RPC method or `turn`.
    pub name: String,
    pub started_ms: SafeU64,
    /// Duration in microseconds.
    pub duration_us: SafeU64,
    pub spans: u32,
    pub dropped_spans: u32,
    pub error: bool,
}

#[dto]
pub struct TraceListResult {
    pub items: Vec<TraceSummary>,
}

#[dto]
pub struct TraceGetParams {
    pub trace_id: TraceId,
    /// Workspace whose graph resolves span names to symbols.
    pub workspace_id: Option<WorkspaceId>,
}

#[dto]
pub struct TraceSpan {
    pub span_id: u32,
    pub parent_id: Option<u32>,
    pub name: String,
    /// Category, such as `rpc`, `turn`, `model`, `tool` or `index`.
    pub category: String,
    /// Microseconds since the trace started.
    pub start_us: SafeU64,
    /// Duration in microseconds; absent while the span is open.
    pub duration_us: Option<SafeU64>,
    pub error: bool,
    /// Graph node this span ran in, when it is known exactly.
    pub node: Option<GraphNodeRef>,
}

#[dto]
pub struct TraceGetResult {
    pub summary: TraceSummary,
    /// Version of the host binary that recorded the trace.
    pub build: String,
    pub spans: Vec<TraceSpan>,
}

#[dto]
pub enum LspLanguage {
    Rust,
    Typescript,
    Python,
}

#[dto]
pub struct LspArtifact {
    pub name: String,
    pub version: String,
    pub sha256: String,
}

#[dto]
pub struct LspInstallParams {
    pub language: LspLanguage,
}

#[dto]
pub struct LspInstallResult {
    pub language: LspLanguage,
    /// Folder where the server is installed.
    pub path: String,
    pub version: String,
    /// Files were downloaded; `false` when an installed copy was reused.
    pub downloaded: bool,
    pub artifacts: Vec<LspArtifact>,
}
