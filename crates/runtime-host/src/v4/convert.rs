//! Values that several namespaces translate.

use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use windagent_api_v4::ns::browser as browser_ns;
use windagent_api_v4::ns::change;
use windagent_api_v4::ns::code as code_ns;
use windagent_api_v4::ns::extension as extension_ns;
use windagent_api_v4::ns::git as git_ns;
use windagent_api_v4::ns::memory as memory_ns;
use windagent_api_v4::ns::session as v4;
use windagent_api_v4::ns::turn::{ContentBlock, TurnState};
use windagent_api_v4::ns::workspace as workspace_ns;
use windagent_api_v4::value::{FileVersion, LineRange, ModelRef, SafeU64, TextQuote};

use super::{Result, error};

pub fn num(value: windagent_types::SafeU64) -> SafeU64 {
    SafeU64::new(value.get())
}

pub fn domain_num(value: SafeU64) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::saturating(value.get())
}

pub fn time(epoch_ms: i64) -> SafeU64 {
    SafeU64::new(u64::try_from(epoch_ms).unwrap_or(0))
}

pub fn now_ms() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

pub fn file_version(token: windagent_types::VersionToken) -> FileVersion {
    FileVersion {
        sha256: token.sha256,
        size: num(token.size),
        mtime_ms: num(token.mtime_ms),
    }
}

pub fn domain_file_version(version: FileVersion) -> windagent_types::VersionToken {
    windagent_types::VersionToken {
        sha256: version.sha256,
        size: domain_num(version.size),
        mtime_ms: domain_num(version.mtime_ms),
    }
}

pub fn model_ref(model: windagent_types::ModelRef) -> ModelRef {
    ModelRef {
        provider_id: model.provider_id.0.into(),
        model_id: model.model_id.0.into(),
    }
}

pub fn domain_model_ref(model: ModelRef) -> windagent_types::ModelRef {
    windagent_types::ModelRef {
        provider_id: model.provider_id.0.into(),
        model_id: model.model_id.0.into(),
    }
}

/// The types of the domains that the tables below translate.
mod domain {
    pub use windagent_code_api::LspLanguage;
    pub use windagent_code_api::graph::{
        GraphBoundary, GraphControlKind, GraphDirection, GraphEdgeBasis, GraphEdgeKind,
        GraphEdgeStatus, GraphFlowStop, GraphImpactLevel, GraphLanguage, GraphSemanticState,
        GraphState, GraphSymbolKind,
    };
    pub use windagent_desktop_api::BrowserRunState;
    pub use windagent_extension_api::{
        AcpAgentSource, AcpInstallMethod, HookOnFailure, HookSource, McpServerState, SkillSource,
    };
    pub use windagent_gateway_api::RoutingCause;
    pub use windagent_memory_api::{
        MemoryScope, MemorySource, MemoryUpkeepDiffKind, MemoryUpkeepStatus,
    };
    pub use windagent_scm_api::{GitConflictKind, GitOperationKind, GitPushMode, WorktreeState};
    pub use windagent_session_api::{
        CheckpointKind, PlanExecutePlace, RewindScope, SessionMode, SpecTaskStatus, ToolKind,
    };
    pub use windagent_vm_api::SessionExecution;
    pub use windagent_workspace_api::{ChangeSource, ReviewState, StorageMode, WriteGrant};
}

/// Two enums with the same variants. Both directions fail to compile when one
/// side gains a variant.
macro_rules! same_variants {
    ($(
        $to_v4:ident / $to_domain:ident: $old:ident = $module:ident :: $new:ident { $($variant:ident),+ $(,)? }
    )+) => {$(
        #[allow(dead_code)] // Some values are only ever written.
        pub fn $to_v4(value: domain::$old) -> $module::$new {
            match value { $(domain::$old::$variant => $module::$new::$variant),+ }
        }

        #[allow(dead_code)] // Some values are only ever read.
        pub fn $to_domain(value: $module::$new) -> domain::$old {
            match value { $($module::$new::$variant => domain::$old::$variant),+ }
        }
    )+};
    ($(
        $to_v4:ident / $to_domain:ident: $old:ident = $new:ident { $($variant:ident),+ $(,)? }
    )+) => {$(
        #[allow(dead_code)] // Some values are only ever written.
        pub fn $to_v4(value: domain::$old) -> v4::$new {
            match value { $(domain::$old::$variant => v4::$new::$variant),+ }
        }

        #[allow(dead_code)] // Some values are only ever read.
        pub fn $to_domain(value: v4::$new) -> domain::$old {
            match value { $(v4::$new::$variant => domain::$old::$variant),+ }
        }
    )+};
}

same_variants! {
    mode / domain_mode: SessionMode = SessionMode { Normal, Plan, Spec, Autonomous, Orchestrate }
    execution / domain_execution: SessionExecution = Execution { Host, Vm }
    tool_kind / domain_tool_kind: ToolKind = ToolKind {
        Read, Edit, Exec, Net, Agent, Search, Browser, Other
    }
    task_status / domain_task_status: SpecTaskStatus = SpecTaskStatus {
        Pending, Running, Done, Failed, Blocked
    }
    rewind_scope / domain_rewind_scope: RewindScope = RewindScope { Files, Conversation, Both }
    routing_cause / domain_routing_cause: RoutingCause = RoutingCause {
        Auto, Failover, BudgetDowngrade, Escalation
    }
    place / domain_place: PlanExecutePlace = PlanPlace { Here, NewSession }
}

same_variants! {
    storage_mode / domain_storage_mode: StorageMode = workspace_ns::StorageMode { AppData, Workspace }
    write_grant / domain_write_grant: WriteGrant = workspace_ns::WriteGrant { Granted, Revoked, NotApplicable }
    change_source / domain_change_source: ChangeSource = change::ChangeSource {
        Agent, Subagent, ExternalAgent, User, Revert
    }
    review_state / domain_review_state: ReviewState = change::ReviewState {
        Unreviewed, Kept, Reverted, Partial, Conflict
    }
    checkpoint_kind / domain_checkpoint_kind: CheckpointKind = change::CheckpointKind {
        TurnStart, TurnEnd, Rescue
    }
    push_mode / domain_push_mode: GitPushMode = git_ns::GitPushMode {
        Normal, ForceWithLease
    }
    conflict_kind / domain_conflict_kind: GitConflictKind = git_ns::GitConflictKind {
        BothModified, BothAdded, DeletedByUs, DeletedByThem, AddedByUs, AddedByThem,
        BothDeleted, Other
    }
    operation_kind / domain_operation_kind: GitOperationKind = git_ns::GitOperationKind {
        Merge, Rebase, CherryPick, Revert, Am
    }
    worktree_state / domain_worktree_state: WorktreeState = git_ns::WorktreeState {
        Creating, Ready, Merging, Discarded, Leftover
    }
    browser_run_state / domain_browser_run_state: BrowserRunState = browser_ns::BrowserRunState {
        Running, WaitingOwner, Paused, Closed
    }
}

same_variants! {
    graph_language / domain_graph_language: GraphLanguage = code_ns::GraphLanguage {
        Rust, Typescript, Tsx, Javascript, Python
    }
    graph_boundary / domain_graph_boundary: GraphBoundary = code_ns::GraphBoundary {
        Ui, Ipc, Backend, Shared, Tooling, Test
    }
    graph_symbol_kind / domain_graph_symbol_kind: GraphSymbolKind = code_ns::GraphSymbolKind {
        Function, Method, Component, Struct, Enum, Trait, Class, Interface, TypeAlias,
        Constant, Macro
    }
    graph_edge_kind / domain_graph_edge_kind: GraphEdgeKind = code_ns::GraphEdgeKind {
        Call, Render, Rpc, Import, Emit, Subscribe
    }
    graph_edge_status / domain_graph_edge_status: GraphEdgeStatus = code_ns::GraphEdgeStatus {
        Resolved, Ambiguous
    }
    graph_edge_basis / domain_graph_edge_basis: GraphEdgeBasis = code_ns::GraphEdgeBasis {
        SameFile, Import, Path, SelfType, TypeHint, RpcName, Semantic, NameOnly
    }
    graph_state / domain_graph_state: GraphState = code_ns::GraphState {
        Idle, Indexing, Ready, Failed
    }
    graph_semantic_state / domain_graph_semantic_state: GraphSemanticState =
        code_ns::GraphSemanticState {
            Unavailable, Idle, Running, Ready, Stale, Failed
        }
    graph_direction / domain_graph_direction: GraphDirection = code_ns::GraphDirection {
        In, Out, Both
    }
    graph_control_kind / domain_graph_control_kind: GraphControlKind = code_ns::GraphControlKind {
        If, Else, MatchArm, Loop, Closure, Try, Catch, Spawn
    }
    graph_flow_stop / domain_graph_flow_stop: GraphFlowStop = code_ns::GraphFlowStop {
        External, Ambiguous, Depth, Cycle, Limit
    }
    graph_impact_level / domain_graph_impact_level: GraphImpactLevel = code_ns::GraphImpactLevel {
        Changed, Direct, Indirect
    }
    lsp_language / domain_lsp_language: LspLanguage = code_ns::LspLanguage {
        Rust, Typescript, Python
    }
}

same_variants! {
    skill_source / domain_skill_source: SkillSource = extension_ns::SkillSource {
        WorkspaceAgents, WorkspaceClaude, Profile, Bundled
    }
    mcp_server_state / domain_mcp_server_state: McpServerState = extension_ns::McpServerState {
        Stopped, Starting, Ready, Failed, NeedsAuth, Disabled
    }
    hook_source / domain_hook_source: HookSource = extension_ns::HookSource { Workspace, Profile }
    hook_on_failure / domain_hook_on_failure: HookOnFailure = extension_ns::HookOnFailure { Ignore, Block }
    agent_install_method / domain_agent_install_method: AcpInstallMethod =
        extension_ns::AgentInstallMethod { Binary, Npx, Uvx }
    agent_source / domain_agent_source: AcpAgentSource = extension_ns::AgentSource {
        Preset, Registry, User
    }
    memory_scope / domain_memory_scope: MemoryScope = memory_ns::MemoryScope { User, Workspace }
    memory_source / domain_memory_source: MemorySource = memory_ns::MemorySource {
        Tool, Extraction, User
    }
    upkeep_status / domain_upkeep_status: MemoryUpkeepStatus = memory_ns::MemoryUpkeepStatus {
        Applied, NoChanges, Skipped, InvalidOutput, Failed
    }
    upkeep_diff_kind / domain_upkeep_diff_kind: MemoryUpkeepDiffKind = memory_ns::MemoryDiffKind {
        Retired, Merged
    }
}

/// Revision of a value the page shows: 53 bits of the SHA-256 of its JSON with
/// sorted keys. Equal views give equal revisions, also after a restart.
pub fn revision(value: &impl serde::Serialize) -> SafeU64 {
    let value = canonical_json(serde_json::to_value(value).unwrap_or_default());
    let digest = Sha256::digest(serde_json::to_vec(&value).unwrap_or_default());
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest[..8]);
    SafeU64::new(u64::from_be_bytes(head) & SafeU64::MAX)
}

fn canonical_json(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(String, serde_json::Value)> = map
                .into_iter()
                .map(|(key, value)| (key, canonical_json(value)))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut sorted = serde_json::Map::new();
            for (key, value) in entries {
                sorted.insert(key, value);
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(canonical_json).collect())
        }
        other => other,
    }
}

pub fn protocol(value: windagent_gateway_api::Protocol) -> windagent_api_v4::ns::model::Protocol {
    use windagent_api_v4::ns::model::Protocol as V4;
    match value {
        windagent_gateway_api::Protocol::OpenaiChat => V4::OpenaiChat,
        windagent_gateway_api::Protocol::OpenaiResponses => V4::OpenaiResponses,
        windagent_gateway_api::Protocol::AnthropicMessages => V4::AnthropicMessages,
        windagent_gateway_api::Protocol::GeminiGenerateContent => V4::GeminiGenerateContent,
        windagent_gateway_api::Protocol::GeminiLive => V4::GeminiLive,
        windagent_gateway_api::Protocol::GeminiDecisions => V4::GeminiDecisions,
        windagent_gateway_api::Protocol::Ollama => V4::Ollama,
    }
}

pub fn domain_protocol(
    value: windagent_api_v4::ns::model::Protocol,
) -> windagent_gateway_api::Protocol {
    use windagent_api_v4::ns::model::Protocol as V4;
    match value {
        V4::OpenaiChat => windagent_gateway_api::Protocol::OpenaiChat,
        V4::OpenaiResponses => windagent_gateway_api::Protocol::OpenaiResponses,
        V4::AnthropicMessages => windagent_gateway_api::Protocol::AnthropicMessages,
        V4::GeminiGenerateContent => windagent_gateway_api::Protocol::GeminiGenerateContent,
        V4::GeminiLive => windagent_gateway_api::Protocol::GeminiLive,
        V4::GeminiDecisions => windagent_gateway_api::Protocol::GeminiDecisions,
        V4::Ollama => windagent_gateway_api::Protocol::Ollama,
    }
}

pub fn turn_state(state: windagent_session_api::TurnState) -> TurnState {
    match state {
        windagent_session_api::TurnState::Queued => TurnState::Queued,
        windagent_session_api::TurnState::Running => TurnState::Running,
        windagent_session_api::TurnState::CancelRequested
        | windagent_session_api::TurnState::CancelAcknowledged => TurnState::Cancelling,
        windagent_session_api::TurnState::Cancelled => TurnState::Cancelled,
        windagent_session_api::TurnState::Completed => TurnState::Completed,
        windagent_session_api::TurnState::Failed
        | windagent_session_api::TurnState::FailedCleanup => TurnState::Failed,
        windagent_session_api::TurnState::Interrupted => TurnState::Interrupted,
    }
}

pub fn spec_tasks(tasks: Vec<windagent_session_api::SpecTask>) -> Vec<v4::SpecTask> {
    tasks
        .into_iter()
        .map(|task| v4::SpecTask {
            task_id: task.id,
            title: task.title,
            status: task_status(task.status),
            blocked: task.blocked,
            depends_on: task.depends_on,
            parent_id: task.parent_id,
        })
        .collect()
}

const QUOTE_START: &str = "<selected-text ";
const QUOTE_END: &str = "\n</selected-text>";

/// Position of a quote, on the first line of the text the model reads.
#[derive(serde::Serialize, serde::Deserialize)]
struct QuoteSource {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    lines: Option<[u64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suffix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selector: Option<String>,
}

pub fn domain_content(
    content: Vec<ContentBlock>,
) -> Result<Vec<windagent_session_api::ContentBlock>> {
    if content.is_empty() {
        return Err(error::invalid("content", "Tin nhắn đang trống."));
    }
    let range = |range: LineRange| windagent_workspace_api::LineRange {
        start_line: domain_num(range.start_line),
        end_line: domain_num(range.end_line),
    };
    content
        .into_iter()
        .enumerate()
        .map(|(index, block)| match block {
            ContentBlock::Text { text } => Ok(windagent_session_api::ContentBlock::Text { text }),
            ContentBlock::File { path, range: lines } => {
                Ok(windagent_session_api::ContentBlock::File {
                    path,
                    range: lines.map(range),
                })
            }
            ContentBlock::Quote {
                path,
                quote,
                range: lines,
            } => {
                let source = serde_json::to_string(&QuoteSource {
                    path,
                    lines: lines.map(|lines| [lines.start_line.get(), lines.end_line.get()]),
                    prefix: quote.prefix,
                    suffix: quote.suffix,
                    selector: quote.selector,
                })
                .map_err(error::internal)?;
                Ok(windagent_session_api::ContentBlock::Text {
                    text: format!("{QUOTE_START}{source}>\n{}{QUOTE_END}", quote.exact),
                })
            }
            ContentBlock::Image { .. } => Err(error::unsupported(
                &format!("content[{index}]"),
                "Host này chưa gửi được ảnh cho model.",
            )),
        })
        .collect()
}

pub fn content(content: Vec<windagent_session_api::ContentBlock>) -> Vec<ContentBlock> {
    content
        .into_iter()
        .map(|block| match block {
            windagent_session_api::ContentBlock::Text { text } => {
                quote(&text).unwrap_or(ContentBlock::Text { text })
            }
            windagent_session_api::ContentBlock::File { path, range } => ContentBlock::File {
                path,
                range: range.map(|range| LineRange {
                    start_line: num(range.start_line),
                    end_line: num(range.end_line),
                }),
            },
        })
        .collect()
}

/// Reads back what [`domain_content`] wrote for a quote.
fn quote(text: &str) -> Option<ContentBlock> {
    let (source, exact) = text
        .strip_prefix(QUOTE_START)?
        .strip_suffix(QUOTE_END)?
        .split_once(">\n")?;
    let source: QuoteSource = serde_json::from_str(source).ok()?;
    Some(ContentBlock::Quote {
        path: source.path,
        quote: TextQuote {
            exact: exact.to_owned(),
            prefix: source.prefix,
            suffix: source.suffix,
            selector: source.selector,
        },
        range: source.lines.map(|[start, end]| LineRange {
            start_line: SafeU64::new(start),
            end_line: SafeU64::new(end),
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_survives_the_trip_through_the_v3_log() {
        let sent = vec![
            ContentBlock::Quote {
                path: "docs/a>b.html".into(),
                quote: TextQuote {
                    exact: "dòng một\n> dòng hai".into(),
                    prefix: Some("trước >\n".into()),
                    suffix: None,
                    selector: Some("main > p".into()),
                },
                range: Some(LineRange {
                    start_line: SafeU64::new(3),
                    end_line: SafeU64::new(4),
                }),
            },
            ContentBlock::Text {
                text: "Sửa chỗ này".into(),
            },
        ];
        assert_eq!(content(domain_content(sent.clone()).unwrap()), sent);
    }

    #[test]
    fn revision_follows_content_and_not_key_order() {
        let of = |text: &str| revision(&serde_json::from_str::<serde_json::Value>(text).unwrap());
        let first = of(r#"{ "b": [1, { "d": 2, "c": 3 }], "a": 1 }"#);
        assert_eq!(first, of(r#"{ "a": 1, "b": [1, { "c": 3, "d": 2 }] }"#));
        assert_ne!(first, of(r#"{ "a": 2, "b": [1, { "c": 3, "d": 2 }] }"#));
        assert!(first.get() <= SafeU64::MAX);
    }
}
