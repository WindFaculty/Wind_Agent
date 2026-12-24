//! Read-only code graph of a workspace (DOC-AUTO-006 · Code Intelligence).
//!
//! Ids are readable paths, never opaque numbers: a file id is its
//! workspace-relative path (`/` separators) and a symbol id is
//! `path#Owner.name` (`path#name` without an owner, `~2`, `~3`… appended to
//! repeated names in file order). Lines are 1-based and inclusive.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use windagent_types::{SafeU64, WorkspaceId, optional};

pub const CODEGRAPH_STATUS: &str = "codegraph/status";
pub const CODEGRAPH_MAP: &str = "codegraph/map";
pub const CODEGRAPH_SEARCH: &str = "codegraph/search";
pub const CODEGRAPH_INSPECT: &str = "codegraph/inspect";
pub const CODEGRAPH_NEIGHBORS: &str = "codegraph/neighbors";
pub const CODEGRAPH_FLOW: &str = "codegraph/flow";
pub const CODEGRAPH_IMPACT: &str = "codegraph/impact";
pub const CODEGRAPH_SEMANTIC_REFRESH: &str = "codegraph/semantic_refresh";
pub const CODEGRAPH_TRACE_CONTROL: &str = "codegraph/trace_control";
pub const CODEGRAPH_TRACE_LIST: &str = "codegraph/trace_list";
pub const CODEGRAPH_TRACE_GET: &str = "codegraph/trace_get";

macro_rules! dto {
    ($(#[$m:meta])* $name:ident { $($body:tt)* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $($body)* }
    };
}
macro_rules! tags {
    ($(#[$m:meta])* $name:ident { $($body:tt)* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($body)* }
    };
}

tags!(GraphLanguage {
    Rust,
    Typescript,
    Tsx,
    Javascript,
    Python,
});
tags!(
    /// Execution boundary of a file. `Shared` is used by both sides.
    GraphBoundary {
        Ui,
        Ipc,
        Backend,
        Shared,
        Tooling,
        Test,
    }
);
tags!(GraphSymbolKind {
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
});
tags!(
    /// `Rpc` joins a UI `call("x/y")` to the Rust handler registered for it.
    GraphEdgeKind {
        Call,
        Render,
        Rpc,
        Import,
        Emit,
        Subscribe,
    }
);
tags!(
    /// Unresolved and external calls are counted, never drawn as edges.
    GraphEdgeStatus {
        Resolved,
        Ambiguous,
    }
);
tags!(
    /// Evidence that produced an edge.
    GraphEdgeBasis {
        SameFile,
        Import,
        Path,
        SelfType,
        TypeHint,
        RpcName,
        Semantic,
        NameOnly,
    }
);
tags!(GraphState {
    Idle,
    Indexing,
    Ready,
    Failed,
});
tags!(GraphSemanticState {
    Unavailable,
    Idle,
    Running,
    Ready,
    Stale,
    Failed,
});
tags!(GraphDirection { In, Out, Both });

dto!(
    /// Location shown for a node; `symbol_id` is absent for a whole file.
    GraphNodeRef {
        pub file: String,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
        pub symbol_id: Option<String>,
        /// Display name: symbol name, or file name for a file node.
        pub name: String,
        pub line: SafeU64,
    }
);
dto!(GraphEdge {
    pub from: GraphNodeRef,
    pub to: GraphNodeRef,
    pub kind: GraphEdgeKind,
    pub status: GraphEdgeStatus,
    pub basis: GraphEdgeBasis,
    /// Line of the call site in `from.file`.
    pub line: SafeU64,
    /// Source text of the call site, clipped to 120 chars.
    pub snippet: String,
    /// Observed in a recorded runtime trace of this snapshot.
    #[serde(default)]
    pub observed: bool,
});
dto!(GraphSymbol {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub owner: Option<String>,
    pub kind: GraphSymbolKind,
    pub start_line: SafeU64,
    pub end_line: SafeU64,
    pub signature: String,
    pub exported: bool,
    pub is_test: bool,
});
dto!(GraphFile {
    pub path: String,
    pub language: GraphLanguage,
    pub boundary: GraphBoundary,
    pub lines: SafeU64,
    pub symbols: SafeU64,
    /// The parser recovered from a syntax error: facts may be incomplete.
    pub partial: bool,
});
dto!(GraphLanguageStats {
    pub language: GraphLanguage,
    pub files: SafeU64,
    pub symbols: SafeU64,
    pub calls: SafeU64,
    pub resolved: SafeU64,
    pub ambiguous: SafeU64,
    /// Calls whose name is not defined in the workspace (std, dependencies).
    pub external: SafeU64,
});
dto!(GraphSkippedFile {
    pub path: String,
    pub reason: String,
});

dto!(CodegraphStatusParams { pub workspace_id: WorkspaceId, });
dto!(CodegraphStatusResult {
    pub state: GraphState,
    /// Increases by one for every published graph; 0 means none yet.
    pub snapshot: SafeU64,
    pub languages: Vec<GraphLanguageStats>,
    pub edges: SafeU64,
    /// At most 50 entries; `skipped_total` is exact.
    pub skipped: Vec<GraphSkippedFile>,
    pub skipped_total: SafeU64,
    pub last_index_ms: SafeU64,
    pub semantic: GraphSemanticState,
    /// Files whose method calls were resolved with type information.
    pub semantic_files: SafeU64,
    pub trace_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub message: Option<String>,
});

dto!(CodegraphMapParams {
    pub workspace_id: WorkspaceId,
    /// Folder prefix; the whole workspace when absent.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub path: Option<String>,
    #[serde(default)]
    pub include_tests: bool,
});
dto!(
    /// All edges between two files, folded per kind. Indexes point into
    /// [`CodegraphMapResult::files`].
    GraphFileLink {
        pub from: SafeU64,
        pub to: SafeU64,
        pub kind: GraphEdgeKind,
        pub resolved: SafeU64,
        pub ambiguous: SafeU64,
    }
);
dto!(CodegraphMapResult {
    pub snapshot: SafeU64,
    pub files: Vec<GraphFile>,
    pub links: Vec<GraphFileLink>,
    pub truncated: bool,
    /// Files matching the filter; more than `files` when truncated.
    pub files_total: SafeU64,
});

dto!(CodegraphSearchParams {
    pub workspace_id: WorkspaceId,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub limit: Option<SafeU64>,
});
dto!(GraphSearchHit {
    pub node: GraphNodeRef,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub kind: Option<GraphSymbolKind>,
    pub boundary: GraphBoundary,
    pub score: SafeU64,
    /// Why this hit ranked here, e.g. `exact name`, `path`, `words 2/3`.
    pub reason: String,
});
dto!(CodegraphSearchResult {
    pub snapshot: SafeU64,
    pub hits: Vec<GraphSearchHit>,
    pub total: SafeU64,
});

dto!(CodegraphInspectParams {
    pub workspace_id: WorkspaceId,
    /// File path or symbol id.
    pub target: String,
});
dto!(CodegraphInspectResult {
    pub snapshot: SafeU64,
    pub file: GraphFile,
    /// One symbol for a symbol target, all symbols for a file target.
    pub symbols: Vec<GraphSymbol>,
    pub incoming: Vec<GraphEdge>,
    pub outgoing: Vec<GraphEdge>,
    pub incoming_total: SafeU64,
    pub outgoing_total: SafeU64,
});

dto!(CodegraphNeighborsParams {
    pub workspace_id: WorkspaceId,
    pub target: String,
    pub direction: GraphDirection,
    /// All kinds when empty.
    #[serde(default)]
    pub kinds: Vec<GraphEdgeKind>,
    /// 1 to 4, default 1.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub depth: Option<SafeU64>,
    /// 1 to 500, default 100.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub limit: Option<SafeU64>,
    /// Edges to skip; only valid for the snapshot that returned it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub offset: Option<SafeU64>,
});
dto!(CodegraphNeighborsResult {
    pub snapshot: SafeU64,
    pub edges: Vec<GraphEdge>,
    pub total: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub next_offset: Option<SafeU64>,
});

tags!(
    /// Control context that encloses a flow step.
    GraphControlKind {
        If,
        Else,
        MatchArm,
        Loop,
        Closure,
        Try,
        Catch,
        Spawn,
    }
);
dto!(GraphControlFrame {
    pub kind: GraphControlKind,
    /// Condition or pattern text, clipped to 80 chars.
    pub label: String,
    pub line: SafeU64,
});
tags!(
    /// Why a flow stops at a step.
    GraphFlowStop {
        External,
        Ambiguous,
        Depth,
        Cycle,
        Limit,
    }
);
dto!(CodegraphFlowParams {
    pub workspace_id: WorkspaceId,
    /// Symbol id where the flow starts.
    pub entry: String,
    /// Keep only paths that reach this symbol or file.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub goal: Option<String>,
    /// 1 to 12, default 5.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub depth: Option<SafeU64>,
    /// 1 to 400, default 120.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub limit: Option<SafeU64>,
    #[serde(default)]
    pub include_external: bool,
});
dto!(
    /// One call in source order. Steps form a tree through `parent`.
    GraphFlowStep {
        /// Position in [`CodegraphFlowResult::steps`].
        pub index: SafeU64,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
        pub parent: Option<SafeU64>,
        pub depth: SafeU64,
        /// Called symbol; for `External` only `name` and `line` are meaningful.
        pub node: GraphNodeRef,
        pub call_file: String,
        pub call_line: SafeU64,
        pub kind: GraphEdgeKind,
        pub status: GraphEdgeStatus,
        pub control: Vec<GraphControlFrame>,
        pub awaited: bool,
        /// Argument texts passed at the call site (data in).
        pub args: Vec<String>,
        /// Variable or field that receives the result (data out).
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
        pub bound_to: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
        pub stop: Option<GraphFlowStop>,
        #[serde(default)]
        pub observed: bool,
    }
);
dto!(CodegraphFlowResult {
    pub snapshot: SafeU64,
    pub entry: GraphNodeRef,
    /// Parameter list of the entry symbol.
    pub entry_params: Vec<String>,
    pub steps: Vec<GraphFlowStep>,
    pub truncated: bool,
});

tags!(GraphImpactLevel {
    Changed,
    Direct,
    Indirect,
});
dto!(CodegraphImpactParams {
    pub workspace_id: WorkspaceId,
    /// Files or symbol ids. Uncommitted Git changes when empty.
    #[serde(default)]
    pub targets: Vec<String>,
    /// 1 to 6, default 3.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub depth: Option<SafeU64>,
    /// 1 to 500, default 200.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub limit: Option<SafeU64>,
});
dto!(GraphImpactItem {
    pub node: GraphNodeRef,
    pub level: GraphImpactLevel,
    pub is_test: bool,
    /// True when every edge on `path` is resolved.
    pub certain: bool,
    /// Chain from this node down to the changed symbol that proves the impact.
    pub path: Vec<GraphNodeRef>,
});
dto!(CodegraphImpactResult {
    pub snapshot: SafeU64,
    pub changed: Vec<GraphNodeRef>,
    pub items: Vec<GraphImpactItem>,
    pub total: SafeU64,
    pub truncated: bool,
});

dto!(CodegraphSemanticRefreshParams { pub workspace_id: WorkspaceId, });
dto!(CodegraphSemanticRefreshResult { pub semantic: GraphSemanticState, });

dto!(CodegraphTraceControlParams { pub enabled: bool, });
dto!(CodegraphTraceControlResult { pub enabled: bool, });
dto!(CodegraphTraceListParams {});
dto!(GraphTraceSummary {
    pub trace_id: String,
    /// Root span name, normally the RPC method or `turn`.
    pub name: String,
    pub started_ms: SafeU64,
    pub duration_us: SafeU64,
    pub spans: SafeU64,
    pub dropped_spans: SafeU64,
    pub error: bool,
});
dto!(CodegraphTraceListResult { pub traces: Vec<GraphTraceSummary>, });
dto!(CodegraphTraceGetParams {
    pub trace_id: String,
    /// Workspace whose graph resolves span names to symbols.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub workspace_id: Option<WorkspaceId>,
});
dto!(GraphTraceSpan {
    pub span_id: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub parent_id: Option<SafeU64>,
    pub name: String,
    /// `rpc`, `turn`, `model`, `tool`, `index`.
    pub category: String,
    pub start_us: SafeU64,
    /// Absent while the span is still open.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub duration_us: Option<SafeU64>,
    pub error: bool,
    /// Graph node this span ran in, when it is known exactly.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional::deserialize")]
    pub node: Option<GraphNodeRef>,
});
dto!(CodegraphTraceGetResult {
    pub summary: GraphTraceSummary,
    /// Version of the host binary that recorded the trace.
    pub build: String,
    pub spans: Vec<GraphTraceSpan>,
});
