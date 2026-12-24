//! What a session writes down, and how to read it back.
//!
//! Every session has one append-only log. These records are its lines; the
//! crate `windagent-session-store` keeps them on disk.

use std::collections::BTreeMap;
use std::path::Path;
use std::pin::Pin;

use crate::{
    CheckpointKind, ContentBlock, ModeSource, PlanExecutePlace, RewindScope, SessionMode, SpecTask,
    TodoItem, ToolKind, ToolStatus, TurnState,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use windagent_extension_api::{HookOutcome, SkillSource};
use windagent_gateway_api::SearchCitation;
use windagent_gateway_api::{ModelTier, Protocol, RoutingCause, RoutingSource};
use windagent_memory_api::{MemoryAction, MemoryScope};
use windagent_policy_api::{
    PermissionCategory, PermissionDecision, PermissionExpiry, PermissionResolvedBy,
};
use windagent_types::{
    CallId, ChangeSetId, ContentRef, HunkId, ItemId, ModelId, ModelRef, ProviderId, RequestId,
    SessionId, ToolCallId, TurnId, WorkspaceId,
};
use windagent_workspace_api::{ChangeSource, ReviewNote};

pub const EVENT_SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Main,
    Subagent,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Subagent => "subagent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreated {
    pub workspace_id: WorkspaceId,
    pub kind: SessionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    pub title: String,
    pub model_ref: ModelRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRenamed {
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionDeleted {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnStarted {
    pub turn_id: TurnId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<TurnId>,
    pub model_ref: ModelRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnCompleted {
    pub turn_id: TurnId,
    pub state: TurnState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnStateChanged {
    pub turn_id: TurnId,
    pub state: TurnState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserMessage {
    pub item_id: ItemId,
    pub text_preview: String,
    /// Full prompt content so a loaded session rebuilds the model context.
    /// Empty in logs written before F4b.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ContentBlock>,
    /// True for loop-generated system user-role messages (e.g. continue-nudges)
    /// so replay and UI do not treat them as human-typed prompts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<bool>,
    /// Readable title when the host started the turn itself (e.g. an
    /// orchestration wake batch); the model still receives `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_title: Option<String>,
    /// Whether that host-written activity ended well; logs written before the
    /// field existed read as a successful activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_ok: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemCompleted {
    pub item_id: ItemId,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
    /// Full item JSON so a loaded session rebuilds the model context. Absent
    /// in logs written before F4b.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<Value>,
}

/// Coalesced streaming text of one item. `text` accumulates the deltas of a
/// batch; the record carries the sequence number of the last merged delta.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemDelta {
    pub item_id: ItemId,
    pub text: String,
    /// Item kind (`agent_message` or `agent_reasoning`); absent in F1 logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRecorded {
    pub item_id: ItemId,
    pub tool_call_id: ToolCallId,
    pub tool: String,
    pub title: String,
    pub kind: ToolKind,
    pub args_preview: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallUpdated {
    pub tool_call_id: ToolCallId,
    pub status: ToolStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_ref: Option<ContentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citations: Option<Vec<SearchCitation>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionRequested {
    pub request_id: RequestId,
    pub tool_call_id: ToolCallId,
    pub category: PermissionCategory,
    pub summary: String,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub approval_token: String,
    pub expires: PermissionExpiry,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionResolved {
    pub request_id: RequestId,
    pub decision: PermissionDecision,
    pub by: PermissionResolvedBy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCallStarted {
    pub call_id: CallId,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub protocol: Protocol,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelChanged {
    pub model_ref: ModelRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionStarted {
    pub tokens_before: u64,
}

/// One completed compaction. `summary` replaces every item with a sequence at
/// or below `covers_until_seq` in the model context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compaction {
    pub item_id: ItemId,
    pub summary: String,
    pub covers_until_seq: u64,
    pub tokens_before: u64,
    pub tokens_after: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TodoUpdated {
    pub items: Vec<TodoItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafetyVerdict {
    pub turn_id: TurnId,
    pub tool_call_id: ToolCallId,
    pub tool: String,
    pub summary: String,
    pub verdict: windagent_gateway_api::VerdictKind,
    pub category: String,
    pub reason: String,
    pub backend: windagent_gateway_api::SafetyBackend,
    pub model: String,
    pub latency_ms: u64,
    pub cached: bool,
    pub fail_closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p_block: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingDecided {
    pub turn_id: TurnId,
    pub chosen: ModelRef,
    pub cause: RoutingCause,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<ModelTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    pub source: RoutingSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserStep {
    pub tool_call_id: ToolCallId,
    pub run_id: String,
    pub step: u64,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub url: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeChanged {
    pub mode: SessionMode,
    pub previous_mode: SessionMode,
    pub source: ModeSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanProposed {
    pub plan_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanExecuted {
    pub plan_id: String,
    pub place: PlanExecutePlace,
    pub target_session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpecUpdated {
    pub spec_id: String,
    pub requirements_path: String,
    pub design_path: String,
    pub tasks_path: String,
    pub tasks: Vec<SpecTask>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillActivated {
    pub skill_name: String,
    pub source: SkillSource,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookRan {
    pub event: String,
    pub hook_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub outcome: HookOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<u64>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryUpdated {
    pub memory_id: String,
    pub scope: MemoryScope,
    pub action: MemoryAction,
    pub is_new: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointCreated {
    pub checkpoint_id: String,
    pub turn_id: TurnId,
    pub kind: CheckpointKind,
    pub files_changed: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rewound {
    pub checkpoint_id: String,
    pub scope: RewindScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cutoff_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rescue_checkpoint_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeSetFileEntry {
    /// New path for a rename, otherwise the changed path.
    pub path: String,
    /// Previous path of a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_hash: Option<String>,
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeSetRecorded {
    pub changeset_id: ChangeSetId,
    pub workspace_id: WorkspaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    pub source: ChangeSource,
    pub files: Vec<ChangeSetFileEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeSetReview {
    pub changeset_id: ChangeSetId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<HunkId>,
    pub review_state: String,
}

/// One review-note mutation (add/update/resolve/delete) with the full note
/// snapshot after the change plus the optional idempotency receipt for its
/// `request_id`. `deleted` removes the note from the index projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewNoteEvent {
    pub note: ReviewNote,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<ReviewNoteReceipt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewNoteReceipt {
    pub method: String,
    pub request_id: String,
    pub payload_hash: String,
    pub result_json: String,
}

/// Who made a model call, as recorded in the usage ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallCaller {
    /// `main`, `worker`, `assistant` or `system`.
    pub kind: String,
    /// Worker name, only for `worker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Why a call used its model, as recorded in the usage ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallRouting {
    /// `auto`, `failover`, `budget_downgrade` or `escalation`.
    pub cause: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One model tried during a call, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallAttempt {
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCallFinished {
    pub call_id: CallId,
    pub turn_id: TurnId,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub protocol: Protocol,
    pub started: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_byte_ms: Option<u64>,
    pub ended: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Stable error name kept next to the human message (`provider_auth`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<ModelCallCaller>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<ModelCallRouting>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<ModelCallAttempt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMeasure {
    pub bytes: u64,
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolMeasure {
    pub count: u64,
    pub bytes: u64,
    pub tokens: u64,
}

/// Cơ cấu request thực đã gửi tại một lần gọi model (CT0.1): chỉ số đếm và
/// tên thành phần/tool, tuyệt đối không chứa nội dung message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdown {
    pub call_id: CallId,
    pub turn_id: TurnId,
    pub total_bytes: u64,
    pub total_tokens: u64,
    /// Tên thành phần cố định -> byte/token ước lượng.
    pub components: BTreeMap<String, ContextMeasure>,
    /// Tên tool -> tổng byte/token/số lần của `arguments_json` tool call.
    pub tool_arguments: BTreeMap<String, ToolMeasure>,
    /// Tên tool -> tổng byte/token/số kết quả tool trong request.
    pub tool_results: BTreeMap<String, ToolMeasure>,
    /// Số tool result đang bị projection che tại call này.
    pub masked_results: u64,
}

/// Any event type not understood by this build is preserved verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawEvent {
    #[serde(rename = "type")]
    pub type_name: String,
    pub payload: Value,
}

/// Typed event payloads plus a raw fallback. Serialised with the adjacently
/// tagged shape `{"type": "...", "payload": { ... }}` when used directly.
#[derive(Debug, Clone, PartialEq)]
pub enum StoredEvent {
    SessionCreated(SessionCreated),
    SessionRenamed(SessionRenamed),
    SessionDeleted(SessionDeleted),
    TurnStarted(TurnStarted),
    TurnCompleted(TurnCompleted),
    TurnState(TurnStateChanged),
    UserMessage(UserMessage),
    ItemCompleted(ItemCompleted),
    ItemDelta(ItemDelta),
    ToolCall(ToolCallRecorded),
    ToolCallUpdate(ToolCallUpdated),
    PermissionRequested(PermissionRequested),
    PermissionResolved(PermissionResolved),
    ChangeSetRecorded(ChangeSetRecorded),
    ChangeSetReview(ChangeSetReview),
    ReviewNote(ReviewNoteEvent),
    ModelCallStarted(ModelCallStarted),
    ModelCallFinished(ModelCallFinished),
    ContextBreakdown(ContextBreakdown),
    ModelChanged(ModelChanged),
    CompactionStarted(CompactionStarted),
    Compaction(Compaction),
    TodoUpdated(TodoUpdated),
    SafetyVerdict(SafetyVerdict),
    RoutingDecided(RoutingDecided),
    BrowserStep(BrowserStep),
    ModeChanged(ModeChanged),
    PlanProposed(PlanProposed),
    PlanExecuted(PlanExecuted),
    SpecUpdated(SpecUpdated),
    SkillActivated(SkillActivated),
    HookRan(HookRan),
    MemoryUpdated(MemoryUpdated),
    CheckpointCreated(CheckpointCreated),
    Rewound(Rewound),
    Raw(RawEvent),
}

impl StoredEvent {
    pub fn type_name(&self) -> &str {
        match self {
            Self::SessionCreated(_) => "session_created",
            Self::SessionRenamed(_) => "session_renamed",
            Self::SessionDeleted(_) => "session_deleted",
            Self::TurnStarted(_) => "turn_started",
            Self::TurnCompleted(_) => "turn_completed",
            Self::TurnState(_) => "turn_state",
            Self::UserMessage(_) => "user_message",
            Self::ItemCompleted(_) => "item_completed",
            Self::ItemDelta(_) => "item_delta",
            Self::ToolCall(_) => "tool_call",
            Self::ToolCallUpdate(_) => "tool_call_update",
            Self::PermissionRequested(_) => "permission_requested",
            Self::PermissionResolved(_) => "permission_resolved",
            Self::ChangeSetRecorded(_) => "changeset_recorded",
            Self::ChangeSetReview(_) => "changeset_review",
            Self::ReviewNote(_) => "review_note",
            Self::ModelCallStarted(_) => "model_call_started",
            Self::ModelCallFinished(_) => "model_call_finished",
            Self::ContextBreakdown(_) => "context_breakdown",
            Self::ModelChanged(_) => "model_changed",
            Self::CompactionStarted(_) => "compaction_started",
            Self::Compaction(_) => "compaction",
            Self::TodoUpdated(_) => "todo_updated",
            Self::SafetyVerdict(_) => "safety_verdict",
            Self::RoutingDecided(_) => "routing_decided",
            Self::BrowserStep(_) => "browser_step",
            Self::ModeChanged(_) => "mode_changed",
            Self::PlanProposed(_) => "plan_proposed",
            Self::PlanExecuted(_) => "plan_executed",
            Self::SpecUpdated(_) => "spec_updated",
            Self::SkillActivated(_) => "skill_activated",
            Self::HookRan(_) => "hook_ran",
            Self::MemoryUpdated(_) => "memory_updated",
            Self::CheckpointCreated(_) => "checkpoint_created",
            Self::Rewound(_) => "rewound",
            Self::Raw(raw) => &raw.type_name,
        }
    }

    /// Parses a known payload, falling back to [`StoredEvent::Raw`] when the
    /// type is unknown or its payload is malformed.
    pub fn from_parts(type_name: &str, payload: Value) -> Self {
        let parsed = match type_name {
            "session_created" => {
                parse_payload::<SessionCreated>(&payload).map(Self::SessionCreated)
            }
            "session_renamed" => {
                parse_payload::<SessionRenamed>(&payload).map(Self::SessionRenamed)
            }
            "session_deleted" => {
                parse_payload::<SessionDeleted>(&payload).map(Self::SessionDeleted)
            }
            "turn_started" => parse_payload::<TurnStarted>(&payload).map(Self::TurnStarted),
            "turn_completed" => parse_payload::<TurnCompleted>(&payload).map(Self::TurnCompleted),
            "turn_state" => parse_payload::<TurnStateChanged>(&payload).map(Self::TurnState),
            "user_message" => parse_payload::<UserMessage>(&payload).map(Self::UserMessage),
            "item_completed" => parse_payload::<ItemCompleted>(&payload).map(Self::ItemCompleted),
            "item_delta" => parse_payload::<ItemDelta>(&payload).map(Self::ItemDelta),
            "tool_call" => parse_payload::<ToolCallRecorded>(&payload).map(Self::ToolCall),
            "tool_call_update" => {
                parse_payload::<ToolCallUpdated>(&payload).map(Self::ToolCallUpdate)
            }
            "permission_requested" => {
                parse_payload::<PermissionRequested>(&payload).map(Self::PermissionRequested)
            }
            "permission_resolved" => {
                parse_payload::<PermissionResolved>(&payload).map(Self::PermissionResolved)
            }
            "changeset_recorded" => {
                parse_payload::<ChangeSetRecorded>(&payload).map(Self::ChangeSetRecorded)
            }
            "changeset_review" => {
                parse_payload::<ChangeSetReview>(&payload).map(Self::ChangeSetReview)
            }
            "review_note" => parse_payload::<ReviewNoteEvent>(&payload).map(Self::ReviewNote),
            "model_call_started" => {
                parse_payload::<ModelCallStarted>(&payload).map(Self::ModelCallStarted)
            }
            "model_call_finished" => {
                parse_payload::<ModelCallFinished>(&payload).map(Self::ModelCallFinished)
            }
            "context_breakdown" => {
                parse_payload::<ContextBreakdown>(&payload).map(Self::ContextBreakdown)
            }
            "model_changed" => parse_payload::<ModelChanged>(&payload).map(Self::ModelChanged),
            "compaction_started" => {
                parse_payload::<CompactionStarted>(&payload).map(Self::CompactionStarted)
            }
            "compaction" => parse_payload::<Compaction>(&payload).map(Self::Compaction),
            "todo_updated" => parse_payload::<TodoUpdated>(&payload).map(Self::TodoUpdated),
            "safety_verdict" => parse_payload::<SafetyVerdict>(&payload).map(Self::SafetyVerdict),
            "routing_decided" => {
                parse_payload::<RoutingDecided>(&payload).map(Self::RoutingDecided)
            }
            "browser_step" => parse_payload::<BrowserStep>(&payload).map(Self::BrowserStep),
            "mode_changed" => parse_payload::<ModeChanged>(&payload).map(Self::ModeChanged),
            "plan_proposed" => parse_payload::<PlanProposed>(&payload).map(Self::PlanProposed),
            "plan_executed" => parse_payload::<PlanExecuted>(&payload).map(Self::PlanExecuted),
            "spec_updated" => parse_payload::<SpecUpdated>(&payload).map(Self::SpecUpdated),
            "skill_activated" => {
                parse_payload::<SkillActivated>(&payload).map(Self::SkillActivated)
            }
            "hook_ran" => parse_payload::<HookRan>(&payload).map(Self::HookRan),
            "memory_updated" => parse_payload::<MemoryUpdated>(&payload).map(Self::MemoryUpdated),
            "checkpoint_created" => {
                parse_payload::<CheckpointCreated>(&payload).map(Self::CheckpointCreated)
            }
            "rewound" => parse_payload::<Rewound>(&payload).map(Self::Rewound),
            _ => None,
        };
        parsed.unwrap_or_else(|| {
            Self::Raw(RawEvent {
                type_name: type_name.to_string(),
                payload,
            })
        })
    }

    pub fn payload(&self) -> Result<Value, serde_json::Error> {
        Ok(match self {
            Self::SessionCreated(payload) => serde_json::to_value(payload)?,
            Self::SessionRenamed(payload) => serde_json::to_value(payload)?,
            Self::SessionDeleted(payload) => serde_json::to_value(payload)?,
            Self::TurnStarted(payload) => serde_json::to_value(payload)?,
            Self::TurnCompleted(payload) => serde_json::to_value(payload)?,
            Self::TurnState(payload) => serde_json::to_value(payload)?,
            Self::UserMessage(payload) => serde_json::to_value(payload)?,
            Self::ItemCompleted(payload) => serde_json::to_value(payload)?,
            Self::ItemDelta(payload) => serde_json::to_value(payload)?,
            Self::ToolCall(payload) => serde_json::to_value(payload)?,
            Self::ToolCallUpdate(payload) => serde_json::to_value(payload)?,
            Self::PermissionRequested(payload) => serde_json::to_value(payload)?,
            Self::PermissionResolved(payload) => serde_json::to_value(payload)?,
            Self::ChangeSetRecorded(payload) => serde_json::to_value(payload)?,
            Self::ChangeSetReview(payload) => serde_json::to_value(payload)?,
            Self::ReviewNote(payload) => serde_json::to_value(payload)?,
            Self::ModelCallStarted(payload) => serde_json::to_value(payload)?,
            Self::ModelCallFinished(payload) => serde_json::to_value(payload)?,
            Self::ContextBreakdown(payload) => serde_json::to_value(payload)?,
            Self::ModelChanged(payload) => serde_json::to_value(payload)?,
            Self::CompactionStarted(payload) => serde_json::to_value(payload)?,
            Self::Compaction(payload) => serde_json::to_value(payload)?,
            Self::TodoUpdated(payload) => serde_json::to_value(payload)?,
            Self::SafetyVerdict(payload) => serde_json::to_value(payload)?,
            Self::RoutingDecided(payload) => serde_json::to_value(payload)?,
            Self::BrowserStep(payload) => serde_json::to_value(payload)?,
            Self::ModeChanged(payload) => serde_json::to_value(payload)?,
            Self::PlanProposed(payload) => serde_json::to_value(payload)?,
            Self::PlanExecuted(payload) => serde_json::to_value(payload)?,
            Self::SpecUpdated(payload) => serde_json::to_value(payload)?,
            Self::SkillActivated(payload) => serde_json::to_value(payload)?,
            Self::HookRan(payload) => serde_json::to_value(payload)?,
            Self::MemoryUpdated(payload) => serde_json::to_value(payload)?,
            Self::CheckpointCreated(payload) => serde_json::to_value(payload)?,
            Self::Rewound(payload) => serde_json::to_value(payload)?,
            Self::Raw(raw) => raw.payload.clone(),
        })
    }

    pub fn turn_id(&self) -> Option<&TurnId> {
        match self {
            Self::TurnStarted(payload) => Some(&payload.turn_id),
            Self::TurnCompleted(payload) => Some(&payload.turn_id),
            Self::TurnState(payload) => Some(&payload.turn_id),
            Self::ChangeSetRecorded(payload) => payload.turn_id.as_ref(),
            Self::ModelCallFinished(payload) => Some(&payload.turn_id),
            Self::ContextBreakdown(payload) => Some(&payload.turn_id),
            Self::SafetyVerdict(payload) => Some(&payload.turn_id),
            Self::RoutingDecided(payload) => Some(&payload.turn_id),
            Self::CheckpointCreated(payload) => Some(&payload.turn_id),
            _ => None,
        }
    }

    pub fn item_id(&self) -> Option<&ItemId> {
        match self {
            Self::UserMessage(payload) => Some(&payload.item_id),
            Self::ItemCompleted(payload) => Some(&payload.item_id),
            Self::ItemDelta(payload) => Some(&payload.item_id),
            Self::ToolCall(payload) => Some(&payload.item_id),
            Self::Compaction(payload) => Some(&payload.item_id),
            _ => None,
        }
    }
}

fn parse_payload<T: DeserializeOwned>(payload: &Value) -> Option<T> {
    serde_json::from_value(payload.clone()).ok()
}

#[derive(Serialize)]
struct TaggedEventRef<'a> {
    #[serde(rename = "type")]
    type_name: &'a str,
    payload: Value,
}

impl Serialize for StoredEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        TaggedEventRef {
            type_name: self.type_name(),
            payload: self.payload().map_err(serde::ser::Error::custom)?,
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
struct TaggedEventOwned {
    #[serde(rename = "type")]
    type_name: String,
    #[serde(default)]
    payload: Value,
}

impl<'de> Deserialize<'de> for StoredEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let tagged = TaggedEventOwned::deserialize(deserializer)?;
        Ok(Self::from_parts(&tagged.type_name, tagged.payload))
    }
}

/// One event line. The typed event is stored in `event` and flattened into the
/// top-level `type` and `payload` fields of the JSONL line.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRecord {
    pub v: u8,
    pub seq: u64,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub item_id: Option<ItemId>,
    pub event: StoredEvent,
    pub ts: i64,
}

impl EventRecord {
    pub fn new(session_id: impl Into<SessionId>, seq: u64, event: StoredEvent) -> Self {
        Self::at(session_id, seq, event, windagent_clock::now_ms())
    }

    pub fn at(session_id: impl Into<SessionId>, seq: u64, event: StoredEvent, ts: i64) -> Self {
        let turn_id = event.turn_id().cloned();
        let item_id = event.item_id().cloned();
        Self {
            v: EVENT_SCHEMA_VERSION,
            seq,
            session_id: session_id.into(),
            turn_id,
            item_id,
            event,
            ts,
        }
    }

    /// Convenience constructor for coalesced streaming text.
    pub fn item_delta(
        session_id: impl Into<SessionId>,
        seq: u64,
        item_id: impl Into<ItemId>,
        text: impl Into<String>,
    ) -> Self {
        Self::new(
            session_id,
            seq,
            StoredEvent::ItemDelta(ItemDelta {
                item_id: item_id.into(),
                text: text.into(),
                kind: None,
            }),
        )
    }
}

#[derive(Serialize)]
struct EventLineRef<'a> {
    v: u8,
    seq: u64,
    session_id: &'a SessionId,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_id: Option<&'a TurnId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    item_id: Option<&'a ItemId>,
    #[serde(rename = "type")]
    event_type: &'a str,
    ts: i64,
    payload: Value,
}

impl Serialize for EventRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let payload = self.event.payload().map_err(serde::ser::Error::custom)?;
        EventLineRef {
            v: self.v,
            seq: self.seq,
            session_id: &self.session_id,
            turn_id: self.turn_id.as_ref(),
            item_id: self.item_id.as_ref(),
            event_type: self.event.type_name(),
            ts: self.ts,
            payload,
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
struct EventLineOwned {
    v: u8,
    seq: u64,
    session_id: SessionId,
    #[serde(default)]
    turn_id: Option<TurnId>,
    #[serde(default)]
    item_id: Option<ItemId>,
    #[serde(rename = "type")]
    event_type: String,
    ts: i64,
    #[serde(default)]
    payload: Value,
}

impl<'de> Deserialize<'de> for EventRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let line = EventLineOwned::deserialize(deserializer)?;
        Ok(Self {
            v: line.v,
            seq: line.seq,
            session_id: line.session_id,
            turn_id: line.turn_id,
            item_id: line.item_id,
            event: StoredEvent::from_parts(&line.event_type, line.payload),
            ts: line.ts,
        })
    }
}

/// Result of reading a log. Anything after the last valid sync line is
/// discarded; `warning` is set when a batch failed validation (a torn tail
/// after a crash is expected and does not warn).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LogRead {
    pub events: Vec<EventRecord>,
    pub discarded_lines: usize,
    pub warning: Option<String>,
    /// Byte length of the valid prefix (end of the last accepted sync line).
    /// Anything after it must be truncated before appending; the store does that when it opens a log.
    pub valid_len: u64,
}

/// Why a log could not be written or read. The text never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogError(pub Box<str>);

impl LogError {
    pub fn new(reason: impl std::fmt::Display) -> Self {
        Self(reason.to_string().into_boxed_str())
    }
}

impl std::fmt::Display for LogError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for LogError {}

pub type LogFuture<'a> = Pin<Box<dyn Future<Output = Result<(), LogError>> + Send + 'a>>;

/// Opens and reads the logs of sessions.
pub trait EventLogs: Send + Sync {
    /// Opens a log for appending; what a crash left behind is cut off first.
    fn open(&self, path: &Path) -> Result<Box<dyn EventLog>, LogError>;
    fn read(&self, path: &Path) -> Result<LogRead, LogError>;
}

/// One open log. After a failed write every later call reports the failure.
pub trait EventLog: Send + Sync {
    /// Queues one record; it reaches the disk with its batch.
    fn push(&self, event: EventRecord) -> Result<(), LogError>;
    /// Returns when everything queued so far is on the disk.
    fn flush(&self) -> LogFuture<'_>;
    fn close(self: Box<Self>) -> LogFuture<'static>;
}
