//! EVT-G3-001..003 · Host-to-UI notification streams.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::changeset::ChangeSetFileChange;
use crate::v3::checkpoint::{CheckpointKind, RewindScope};
use crate::v3::codegraph::{GraphSemanticState, GraphState};
use crate::v3::common::*;
use crate::v3::hooks::HookOutcome;
use crate::v3::memory::{MemoryAction, MemoryScope};
use crate::v3::session::{ContentBlock, ModeSource, PlanExecutePlace, SessionMode, SpecTask};
use crate::v3::settings::SearchBackend;
use crate::v3::skills::SkillSource;

pub const SESSION_UPDATE: &str = "session/update";
pub const WORKSPACE_UPDATE: &str = "workspace/update";
pub const HOST_UPDATE: &str = "host/update";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionExpiry {
    TurnEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionResolvedBy {
    User,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelEffective {
    NextCall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoutingCause {
    Auto,
    Failover,
    BudgetDowngrade,
    Escalation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Light,
    Standard,
    Strong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoutingSource {
    DecisionModel,
    Deterministic,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TokenUsage {
    pub input_tokens: SafeU64,
    pub output_tokens: SafeU64,
    pub reasoning_tokens: SafeU64,
    pub cache_tokens: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoItem {
    pub text: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchCitation {
    pub n: SafeU64,
    pub title: String,
    pub url: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub date: Option<String>,
    pub backend: SearchBackend,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionUpdate {
    TurnStarted {
        turn_id: TurnId,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        parent_turn_id: Option<TurnId>,
        model_ref: ModelRef,
    },
    UserMessage {
        item_id: ItemId,
        content: Vec<ContentBlock>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        system: Option<bool>,
        /// Readable title when the host started the turn itself; API v4
        /// shows such a prompt as an activity rather than a user message.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        activity_title: Option<String>,
    },
    AgentMessageChunk {
        item_id: ItemId,
        text: String,
    },
    AgentReasoningChunk {
        item_id: ItemId,
        text: String,
    },
    ItemCompleted {
        item_id: ItemId,
        kind: String,
    },
    ToolCall {
        item_id: ItemId,
        tool_call_id: ToolCallId,
        tool: String,
        title: String,
        kind: ToolKind,
        args_preview: String,
    },
    ToolCallUpdate {
        tool_call_id: ToolCallId,
        status: ToolStatus,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        output_preview: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        content_ref: Option<ContentRef>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        citations: Option<Vec<SearchCitation>>,
    },
    PermissionRequested {
        request_id: RequestId,
        tool_call_id: ToolCallId,
        category: PermissionCategory,
        summary: String,
        paths: Vec<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        command: Option<String>,
        approval_token: String,
        expires: PermissionExpiry,
    },
    PermissionResolved {
        request_id: RequestId,
        decision: PermissionDecision,
        by: PermissionResolvedBy,
    },
    ChangesetApplied {
        changeset_id: ChangeSetId,
        source: ChangeSource,
        files: Vec<ChangeSetFileChange>,
    },
    ModelCallStarted {
        call_id: CallId,
        provider_id: ProviderId,
        model_id: ModelId,
        protocol: Protocol,
    },
    ModelCallRetrying {
        call_id: CallId,
        provider_id: ProviderId,
        model_id: ModelId,
        attempt: SafeU64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        max_attempts: Option<SafeU64>,
        delay_ms: SafeU64,
        reason: String,
    },
    ModelCallFinished {
        call_id: CallId,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        usage: Option<TokenUsage>,
        stop_reason: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        error: Option<String>,
    },
    ModelChanged {
        model_ref: ModelRef,
        effective: ModelEffective,
    },
    CompactionStarted {
        tokens_before: SafeU64,
    },
    CompactionCompleted {
        tokens_before: SafeU64,
        tokens_after: SafeU64,
        item_id: ItemId,
    },
    TodoUpdated {
        items: Vec<TodoItem>,
    },
    SafetyVerdict {
        turn_id: TurnId,
        tool_call_id: ToolCallId,
        tool: String,
        summary: String,
        verdict: VerdictKind,
        category: String,
        reason: String,
        backend: super::SafetyBackend,
        model: String,
        latency_ms: SafeU64,
        cached: bool,
        fail_closed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        p_block: Option<String>,
    },
    RoutingDecided {
        turn_id: TurnId,
        chosen: ModelRef,
        cause: RoutingCause,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        tier: Option<ModelTier>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        task_type: Option<String>,
        source: RoutingSource,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        classifier: Option<ModelRef>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        confidence: Option<String>,
        latency_ms: SafeU64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        note: Option<String>,
    },
    BrowserStep {
        tool_call_id: ToolCallId,
        run_id: String,
        step: SafeU64,
        action: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        target: Option<String>,
        url: String,
        ok: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        note: Option<String>,
    },
    SubagentStarted {
        child_session_id: SessionId,
        agent: String,
        task: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        version: Option<String>,
        /// Epoch ms when the child run started; replayed history keeps real
        /// durations for the sub-agent card.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        started_ms: Option<SafeU64>,
    },
    SubagentFinished {
        child_session_id: SessionId,
        status: String,
        summary_item_id: ItemId,
        /// Epoch ms when the child run finished.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        finished_ms: Option<SafeU64>,
    },
    TurnCompleted {
        turn_id: TurnId,
        state: TurnState,
        stop_reason: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        error: Option<String>,
    },
    ModeChanged {
        mode: SessionMode,
        previous_mode: SessionMode,
        source: ModeSource,
    },
    PlanProposed {
        plan_id: String,
        path: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        title: Option<String>,
        text: String,
    },
    PlanExecuted {
        plan_id: String,
        place: PlanExecutePlace,
        target_session_id: SessionId,
    },
    SpecUpdated {
        spec_id: String,
        requirements_path: String,
        design_path: String,
        tasks_path: String,
        tasks: Vec<SpecTask>,
    },
    SkillActivated {
        skill_name: String,
        source: SkillSource,
        path: String,
    },
    HookRan {
        event: String,
        hook_id: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        tool: Option<String>,
        outcome: HookOutcome,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        exit_code: Option<SafeU64>,
        duration_ms: SafeU64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        summary: Option<String>,
    },
    MemoryUpdated {
        memory_id: String,
        scope: MemoryScope,
        action: MemoryAction,
        is_new: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        batch_id: Option<String>,
    },
    CheckpointCreated {
        checkpoint_id: String,
        turn_id: TurnId,
        kind: CheckpointKind,
        files_changed: SafeU64,
    },
    Rewound {
        checkpoint_id: String,
        scope: RewindScope,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        cutoff_seq: Option<SafeU64>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        rescue_checkpoint_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionUpdateNotification {
    pub session_id: SessionId,
    pub seq: SafeU64,
    pub update: SessionUpdate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceUpdate {
    FilesChanged {
        paths: Vec<String>,
        source: ChangeSource,
    },
    LockChanged {
        locked: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        by_turn_id: Option<TurnId>,
    },
    ExternalChangeDetected {
        paths: Vec<String>,
    },
    ReviewChanged {
        changeset_id: ChangeSetId,
    },
    /// A new code graph snapshot was published, or its state changed.
    CodegraphChanged {
        snapshot: SafeU64,
        state: GraphState,
        semantic: GraphSemanticState,
        /// Files re-indexed by this snapshot; empty after a full scan.
        changed_files: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceUpdateNotification {
    pub workspace_id: WorkspaceId,
    pub seq: SafeU64,
    pub update: WorkspaceUpdate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostUpdate {
    RecoveryProgress {
        phase: String,
        done: SafeU64,
        total: SafeU64,
    },
    IndexRebuild {
        state: String,
        progress: SafeU64,
    },
    CatalogChanged,
    CredentialChanged {
        provider_id: ProviderId,
        has_key: bool,
    },
    UsageRecorded {
        call_id: CallId,
    },
    OllamaPull {
        model: String,
        completed: SafeU64,
        total: SafeU64,
        status: String,
    },
    /// PH21: a new Look around report was stored or dismissed.
    LookAroundChanged {
        report_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostUpdateNotification {
    pub seq: SafeU64,
    pub update: HostUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    Allow,
    Block,
}
